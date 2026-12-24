//! Searchable source rows preserve object identities and the original record data.
use super::{invalid, ApiError, ApiResult, App};
use crate::sources::{self, SourceDefinition, SourceObservation};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, QueryBuilder, Row, Transaction};
use std::collections::{BTreeMap, BTreeSet};

async fn admin(app: &App, headers: &HeaderMap) -> ApiResult<super::User> {
    crate::permissions::require(app, headers, "collection.read").await
}
pub async fn legacy_page(uri: Uri) -> Redirect {
    Redirect::temporary(&format!(
        "/insights/explorer{}",
        uri.query().map(|q| format!("?{q}")).unwrap_or_default()
    ))
}
pub async fn page(State(app): State<App>, headers: HeaderMap) -> ApiResult<Html<&'static str>> {
    admin(&app, &headers).await?;
    Ok(Html(include_str!("../web/sources.html")))
}
fn identifier(row: &Value, keys: &[&str]) -> String {
    opaque_identifier(row, keys).to_lowercase()
}
fn opaque_identifier(row: &Value, keys: &[&str]) -> String {
    keys.iter()
        .find_map(|k| row[*k].as_str().filter(|s| !s.trim().is_empty()))
        .unwrap_or("")
        .trim()
        .to_owned()
}
fn primary_id(kind: &str, row: &Value) -> String {
    match kind {
        "assignments" => opaque_identifier(row, &["AppRoleAssignmentId", "Id"]),
        "enterprise" | "provisioning" | "access" => {
            identifier(row, &["ServicePrincipalId", "ResourceId", "Id"])
        }
        "groups" | "governance" => identifier(row, &["ResourceId", "GroupId", "Id"]),
        "svr" => identifier(row, &["SvrRequestKey", "IssueId"]),
        _ => identifier(
            row,
            &[
                "Id",
                "id",
                "ServicePrincipalId",
                "SoftwareAssetId",
                "ResourceId",
            ],
        ),
    }
}
fn nested<'a>(kind: &str, row: &'a Value) -> Vec<(&'static str, &'a Vec<Value>)> {
    let paths: &[(&str, &str)] = match kind {
        "groups" | "governance" => &[("Members", "/Members")],
        "packages" => &[
            ("ResourceRoles", "/ResourceRoles"),
            ("AssignmentPolicies", "/AssignmentPolicies"),
        ],
        "provisioning" => &[("Jobs", "/Provisioning/Jobs")],
        _ => &[],
    };
    paths
        .iter()
        .filter_map(|(name, path)| {
            row.pointer(path)
                .and_then(Value::as_array)
                .map(|values| (*name, values))
        })
        .collect()
}
type Collections = BTreeMap<String, (i64, BTreeSet<String>)>;
async fn insert_rows(
    tx: &mut Transaction<'_, Postgres>,
    definition: &SourceDefinition,
    collection: &str,
    tenant: &str,
    parent: &str,
    rows: &[Value],
    state: &mut Collections,
) -> anyhow::Result<()> {
    let entry = state.entry(collection.to_owned()).or_default();
    for chunk in rows.chunks(100) {
        let start = entry.0;
        for row in chunk {
            let declared_tenant = identifier(row, &["TenantCode", "TenantId", "tenant_id"]);
            anyhow::ensure!(
                tenant.is_empty() || declared_tenant.is_empty() || declared_tenant == tenant,
                "Record tenant differs from its source tenant in collection {collection}."
            );
            if let Some(object) = row.as_object() {
                entry.1.extend(object.keys().cloned());
            } else {
                entry.1.insert("Value".into());
            }
        }
        let mut query=QueryBuilder::<Postgres>::new(crate::tenants::sql("INSERT INTO source_current_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) ").into_owned());
        query.push_values(chunk.iter().enumerate(), |mut b, (i, row)| {
            let object = match collection {
                "Members" => identifier(row, &["Id", "MemberId", "UserId"]),
                "ResourceRoles" => identifier(row, &["ResourceOriginId"]),
                "Jobs" => identifier(row, &["JobId", "Id", "id"]),
                "DailyActivity" => identifier(row, &["LastAccessedUserId"]),
                _ => primary_id(&definition.kind, row),
            };
            let parent = if collection == "DailyActivity" {
                identifier(row, &["AppId"])
            } else if definition.kind == "assignments" {
                identifier(row, &["ServicePrincipalId"])
            } else {
                parent.to_owned()
            };
            let data = if row.is_object() {
                row.clone()
            } else {
                json!({"Value":row})
            };
            b.push_bind(&definition.id)
                .push_bind(collection)
                .push_bind(start + i as i64)
                .push_bind(tenant)
                .push_bind(object)
                .push_bind(parent)
                .push_bind(data);
        });
        query.build().execute(&mut **tx).await?;
        entry.0 += chunk.len() as i64;
    }
    Ok(())
}

/// Called by source ingestion. Transaction replacement keeps failed reads from
/// removing the last searchable source generation.
pub async fn ingest(
    pool: &PgPool,
    root: &std::path::Path,
    definition: &SourceDefinition,
) -> anyhow::Result<SourceObservation> {
    let selected = definition.clone();
    let root = root.to_owned();
    let (document, observation) = tokio::task::spawn_blocking(move || {
        if selected.kind == "workbook" {
            let observation = sources::observe(&root, &selected)?;
            let bytes = sources::read_verified_bytes(&root, &selected)?;
            use sha2::{Digest, Sha256};
            anyhow::ensure!(
                format!("{:x}", Sha256::digest(&bytes)) == observation.sha256,
                "Workbook changed during ingestion; restage and retry."
            );
            let mut document = crate::workbook_rows::read(bytes)?;
            document["File"] = json!(selected.file);
            document["SHA256"] = json!(observation.sha256);
            document["FileModifiedUtc"] = json!(observation.file_modified_at);
            Ok::<_, anyhow::Error>((document, observation))
        } else {
            sources::read_document(&root, &selected)
        }
    })
    .await??;
    let existing: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sha256 FROM source_documents WHERE id=$1",
    ))
    .bind(&definition.id)
    .fetch_optional(pool)
    .await?;
    if existing.as_deref() == Some(&observation.sha256) {
        return Ok(observation);
    }
    let tenant = identifier(&document, &["TenantCode", "TenantId", "tenant_id"]);
    let mut metadata: serde_json::Map<String, Value> = document
        .as_object()
        .into_iter()
        .flatten()
        .filter(|(key, value)| !value.is_array() && key.as_str() != "DailyActivityByAppId")
        .map(|(key, value)| (key.clone(), value.clone()))
        .collect();
    metadata.insert("tenant_id".into(), json!(tenant));
    metadata.insert("source_file".into(), json!(definition.file));
    metadata.insert(
        "collection_status".into(),
        json!(observation.collection_status),
    );
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,source_completed_at,metadata) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(id) DO UPDATE SET label=EXCLUDED.label,kind=EXCLUDED.kind,sha256=EXCLUDED.sha256,source_completed_at=EXCLUDED.source_completed_at,metadata=EXCLUDED.metadata,imported_at=clock_timestamp()"))
        .bind(&definition.id).bind(&definition.label).bind(&definition.kind).bind(&observation.sha256).bind(&observation.source_completed_at).bind(json!(metadata)).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql(
        "DELETE FROM source_current_records WHERE source_id=$1",
    ))
    .bind(&definition.id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql(
        "DELETE FROM source_collections WHERE source_id=$1",
    ))
    .bind(&definition.id)
    .execute(&mut *tx)
    .await?;
    let mut collections = Collections::new();
    insert_rows(
        &mut tx,
        definition,
        "Metadata",
        &tenant,
        "",
        &[json!(metadata)],
        &mut collections,
    )
    .await?;
    for (name, value) in document.as_object().into_iter().flatten() {
        if let Some(rows) = value.as_array() {
            collections.entry(name.clone()).or_default();
            insert_rows(
                &mut tx,
                definition,
                name,
                &tenant,
                "",
                rows,
                &mut collections,
            )
            .await?;
            for row in rows {
                let parent = primary_id(&definition.kind, row);
                for (collection, children) in nested(&definition.kind, row) {
                    insert_rows(
                        &mut tx,
                        definition,
                        collection,
                        &tenant,
                        &parent,
                        children,
                        &mut collections,
                    )
                    .await?;
                }
            }
        }
    }
    if let Some(apps) = document["DailyActivityByAppId"].as_object() {
        let mut daily = Vec::new();
        for (app, dates) in apps {
            for (day, row) in dates.as_object().into_iter().flatten() {
                let mut value = row.as_object().cloned().unwrap_or_default();
                value.insert("AppId".into(), json!(app));
                value.insert("Date".into(), json!(day));
                daily.push(json!(value));
            }
            if daily.len() >= 500 {
                insert_rows(
                    &mut tx,
                    definition,
                    "DailyActivity",
                    &tenant,
                    "",
                    &daily,
                    &mut collections,
                )
                .await?;
                daily.clear();
            }
        }
        insert_rows(
            &mut tx,
            definition,
            "DailyActivity",
            &tenant,
            "",
            &daily,
            &mut collections,
        )
        .await?;
    }
    for (name, (count, columns)) in collections {
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO source_collections(source_id,name,count,columns) VALUES($1,$2,$3,$4) ON CONFLICT(source_id,name) DO UPDATE SET count=EXCLUDED.count,columns=EXCLUDED.columns",
        ))
        .bind(&definition.id)
        .bind(name)
        .bind(count)
        .bind(json!(columns))
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(observation)
}

fn document_json(row: &sqlx::postgres::PgRow) -> Value {
    let metadata: Value = row.get("metadata");
    json!({"id":row.get::<String,_>("id"),"label":row.get::<String,_>("label"),"kind":row.get::<String,_>("kind"),"sha256":row.get::<String,_>("sha256"),"source_completed_at":row.get::<Option<String>,_>("source_completed_at"),"imported_at":row.get::<DateTime<Utc>,_>("imported_at"),"tenant_id":metadata["tenant_id"],"metadata":metadata,"seed_metadata":row.try_get::<Option<Value>,_>("seed_metadata").ok().flatten(),"collections":[]})
}
pub async fn catalog(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = admin(&app, &headers).await?;
    let rows = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM source_documents ORDER BY label",
    ))
    .fetch_all(&app.pool)
    .await?;
    let mut sources: Vec<Value> = rows.iter().map(document_json).collect();
    let collections=sqlx::query(&crate::tenants::sql("SELECT * FROM source_collections ORDER BY CASE WHEN name='Metadata' THEN 1 ELSE 0 END,name")).fetch_all(&app.pool).await?;
    for row in collections {
        let id: String = row.get("source_id");
        if let Some(source) = sources.iter_mut().find(|s| s["id"] == id) {
            source["collections"].as_array_mut().unwrap().push(json!({"name":row.get::<String,_>("name"),"count":row.get::<i64,_>("count"),"columns":row.get::<Value,_>("columns")}));
        }
    }
    if let Some(root) = &app.source_root {
        if let Ok(manifest) = sources::registry(&app.pool, root).await {
            for definition in manifest.sources {
                if !sources.iter().any(|s| s["id"] == definition.id) {
                    sources.push(json!({"id":definition.id,"kind":definition.kind,"label":definition.label,"sha256":definition.sha256,"source_completed_at":null,"imported_at":null,"collections":[],"metadata":{},"status":"Not indexed"}));
                }
            }
        }
    }
    let retained = crate::collection_contract::retained_status(&app.pool).await?;
    for source in &mut sources {
        let id = source["id"].as_str().unwrap_or_default();
        if id == "m365" || crate::authority::is_source(id) {
            source["record_count"] = retained
                .iter()
                .find(|row| row["id"] == id)
                .map(|row| row["record_count"].clone())
                .unwrap_or(Value::Null);
        }
    }
    let dependencies = dependency_map(&sources);
    Ok(Json(
        json!({"user":user,"sources":sources,"dependencies":dependencies}),
    ))
}
fn dependency_map(sources: &[Value]) -> Value {
    let mut nodes = vec![
        json!({"id":"graph","label":"Microsoft Entra / Graph","kind":"upstream","url":"https://entra.microsoft.com/"}),
        json!({"id":"jira","label":"Jira","kind":"upstream","url":"https://datasite.atlassian.net/"}),
        json!({"id":"defender","label":"Microsoft Defender","kind":"upstream","url":"https://security.microsoft.com/"}),
        json!({"id":"intune","label":"Microsoft Intune","kind":"upstream","url":"https://intune.microsoft.com/"}),
        json!({"id":"exchange","label":"Exchange Online","kind":"upstream","url":"https://admin.exchange.microsoft.com/"}),
        json!({"id":"endpoints","label":"Endpoints","kind":"output","url":"/endpoints"}),
        json!({"id":"shadow","label":"Shadow AI","kind":"output","url":"/shadow-ai"}),
        json!({"id":"files","label":"Workbook inputs","kind":"upstream"}),
        json!({"id":"it","label":"IT / Entra workspace","kind":"output","url":"/it"}),
        json!({"id":"portfolio","label":"Managed software portfolio","kind":"output","url":"/"}),
    ];
    let mut edges = Vec::new();
    for s in sources {
        let id = s["id"].as_str().unwrap_or("");
        let upstream = match id {
            "svr" | "sdhc_guests" => "jira",
            "intune_devices" => "intune",
            "defender_devices"
            | "defender_endpoint"
            | "defender_cloud_apps"
            | "defender_peripherals"
            | "defender_software_evidence" => "defender",
            "exchange_soa" => "exchange",
            "workbook" | "it_landscape" => "files",
            "sam" | "dashboard" | "governance" => "",
            _ => "graph",
        };
        let count = s.get("record_count").cloned().unwrap_or_else(|| {
            s["collections"]
                .as_array()
                .and_then(|a| {
                    a.iter().find(|v| {
                        [
                            "Resources",
                            "Users",
                            "Records",
                            "Packages",
                            "SoftwareAssets",
                            "Rows",
                            "catalog_rows",
                        ]
                        .contains(&v["name"].as_str().unwrap_or(""))
                    })
                })
                .map(|v| v["count"].clone())
                .unwrap_or(Value::Null)
        });
        nodes.push(json!({"id":id,"source_id":id,"label":if id=="svr" { json!("Software Vendor Requests") } else { s["label"].clone() },"kind":"source","count":count,"status":if s["imported_at"].is_null(){"Not indexed"}else{"Indexed"},"url":format!("/service/sources?source={id}")}));
        for dependency in crate::collection_contract::dependencies(id) {
            edges.push(
                json!({"from":dependency,"to":id,"label":"Validated prerequisite generation"}),
            );
        }
        if !upstream.is_empty() {
            edges.push(json!({"from":upstream,"to":id,"label":if upstream=="graph"{if s["metadata"]["collection_contract_version"]==crate::collection_contract::VERSION{"Live Graph collection"}else{"Initial evidence; reconciliation required"}}else if upstream=="files"{"Workbook import"}else{"API collection"}}));
        }
        if [
            "enterprise",
            "users",
            "groups",
            "assignments",
            "access",
            "packages",
            "governance",
            "provisioning",
            "svr",
            "it_landscape",
        ]
        .contains(&id)
        {
            edges.push(json!({"from":id,"to":"it","label":"Object ID relationships"}));
        }
    }
    for (from, to, label) in [
        ("workbook", "sam", "Normalize assets"),
        ("sam", "dashboard", "Build dashboard"),
        ("enterprise", "dashboard", "Candidate application evidence"),
        ("access", "dashboard", "Activity evidence"),
        ("svr", "dashboard", "Request candidates"),
        ("sam", "portfolio", "Import assets"),
        ("dashboard", "portfolio", "Enrich portfolio"),
    ] {
        if sources.iter().any(|s| s["id"] == from)
            && (to == "portfolio" || sources.iter().any(|s| s["id"] == to))
        {
            edges.push(json!({"from":from,"to":to,"label":label}));
        }
    }
    // These are report correlations, not collection admission prerequisites.
    for (from, to, label) in [
        (
            "users",
            "svr",
            "Requester and owner matching (report relationship)",
        ),
        (
            "enterprise",
            "svr",
            "Application matching (report relationship)",
        ),
        (
            "svr",
            "portfolio",
            "Security approval references and reviewed asset links",
        ),
        (
            "sdhc_guests",
            "it",
            "Guest request and directory identity links",
        ),
        ("entra_devices", "endpoints", "Base device identity"),
        (
            "intune_devices",
            "endpoints",
            "Hardware and software inventory",
        ),
        (
            "defender_devices",
            "endpoints",
            "Device and software inventory",
        ),
        ("defender_peripherals", "endpoints", "Observed peripherals"),
        (
            "defender_software_evidence",
            "endpoints",
            "Binary execution observations",
        ),
        (
            "defender_cloud_apps",
            "shadow",
            "Discovered application catalog and users",
        ),
        ("defender_endpoint", "shadow", "Device network observations"),
    ] {
        if nodes.iter().any(|n| n["id"] == from) && nodes.iter().any(|n| n["id"] == to) {
            edges.push(json!({"from":from,"to":to,"label":label}));
        }
    }
    edges.retain(|edge| {
        nodes.iter().any(|n| n["id"] == edge["from"]) && nodes.iter().any(|n| n["id"] == edge["to"])
    });
    json!({"nodes":nodes,"edges":edges})
}

#[derive(Clone, Deserialize, Default)]
pub struct Filter {
    pub columns: Option<String>,
    pub filters: Option<String>,
    pub collection: Option<String>,
    pub q: Option<String>,
    pub field: Option<String>,
    pub value: Option<String>,
    pub parent_id: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub sort: Option<String>,
    pub direction: Option<String>,
}
const FILTER_SQL: &str = "source_id=$1 AND collection=$2
    AND ($3='' OR strpos(lower(data::text),lower($3))>0
         OR strpos(lower(object_id),lower($3))>0 OR strpos(parent_id,lower($3))>0)
    AND ($5='' OR ($4='' AND strpos(lower(data::text),lower($5))>0)
         OR ($4<>'' AND strpos(lower(coalesce(data->>$4,'')),lower($5))>0))
    AND ($6='' OR parent_id=lower($6))";
fn parameters(filter: &Filter) -> ApiResult<(i64, i64)> {
    if [
        &filter.collection,
        &filter.q,
        &filter.field,
        &filter.value,
        &filter.sort,
        &filter.parent_id,
    ]
    .iter()
    .any(|v| v.as_ref().is_some_and(|s| s.len() > 1000))
    {
        return Err(invalid("Filter values must be at most 1000 characters."));
    }
    crate::table_query::parse(filter.filters.as_deref())?;
    Ok((
        filter.page.unwrap_or(1).clamp(1, 1_000_000),
        filter.page_size.unwrap_or(50).clamp(1, 200),
    ))
}
async fn selected(
    pool: &PgPool,
    id: &str,
    filter: &Filter,
) -> ApiResult<(Value, String, Vec<String>)> {
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM source_documents WHERE id=$1",
    ))
    .bind(id)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "This source has not been indexed. Ingest it in Administration.".into(),
        )
    })?;
    let collection = if let Some(name) = &filter.collection {
        name.clone()
    } else {
        sqlx::query_scalar(&crate::tenants::sql("SELECT name FROM source_collections WHERE source_id=$1 ORDER BY CASE WHEN name='Metadata' THEN 1 ELSE 0 END,count DESC,name LIMIT 1")).bind(id).fetch_one(pool).await?
    };
    let columns: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT columns FROM source_collections WHERE source_id=$1 AND name=$2",
    ))
    .bind(id)
    .bind(&collection)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| invalid("Unknown source collection."))?;
    let columns = columns
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let columns: Vec<String> = columns;
    crate::table_query::columns(
        &crate::table_query::parse(filter.filters.as_deref())?,
        filter.sort.as_deref(),
        &columns.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    Ok((document_json(&row), collection, columns))
}
fn preview(value: &Value) -> Value {
    let mut data = value.clone();
    if let Some(object) = data.as_object_mut() {
        for cell in object.values_mut() {
            if let Some(items) = cell.as_array() {
                *cell = json!({"_preview":"array","count":items.len()});
            } else if let Some(fields) = cell.as_object() {
                *cell = json!({"_preview":"object","fields":fields.len()});
            } else if cell.as_str().is_some_and(|s| s.len() > 2000) {
                *cell = json!(format!(
                    "{}…",
                    cell.as_str()
                        .unwrap()
                        .chars()
                        .take(1500)
                        .collect::<String>()
                ));
            }
        }
    }
    data
}
fn indexed_filter(filter: &Filter) -> ApiResult<bool> {
    Ok(filter.q.as_deref().is_some_and(|v| !v.is_empty())
        || filter.value.as_deref().is_some_and(|v| !v.is_empty())
        || filter.sort.as_deref().is_some_and(|v| !v.is_empty())
        || !crate::table_query::parse(filter.filters.as_deref())?
            .as_array()
            .unwrap()
            .is_empty())
}
async fn matching<'e, E: sqlx::Executor<'e, Database = Postgres>>(
    executor: E,
    id: &str,
    collection: &str,
    filter: &Filter,
    limit: i64,
    offset: i64,
) -> ApiResult<Vec<sqlx::postgres::PgRow>> {
    let filtered = indexed_filter(filter)?;
    crate::catalog_index::require_index(id, collection, filtered)?;
    if !filtered {
        // The source ordinal index selects the page before any payload is loaded.
        return Ok(sqlx::query(&crate::tenants::sql("WITH page AS MATERIALIZED (SELECT row_id,ordinal FROM source_current_records WHERE source_id=$1 AND collection=$2 AND ($3='' OR parent_id=$3) ORDER BY ordinal,row_id LIMIT $4 OFFSET $5) SELECT r.row_id,r.data,r.object_id,r.parent_id FROM page p JOIN source_current_records r ON r.row_id=p.row_id ORDER BY p.ordinal,p.row_id"))
            .bind(id).bind(collection).bind(filter.parent_id.as_deref().unwrap_or("")).bind(limit).bind(offset).fetch_all(executor).await?);
    }
    let relation = crate::catalog_index::relation(id, collection);
    let predicate = crate::table_query::predicate("data", "$7");
    let order = crate::table_query::order("data", "$8", filter.direction.as_deref());
    Ok(sqlx::query(&crate::tenants::sql(&format!("WITH page AS MATERIALIZED (SELECT row_id,row_number() OVER(ORDER BY {order},ordinal,row_id) AS position FROM {relation} WHERE {FILTER_SQL} AND {predicate} ORDER BY {order},ordinal,row_id LIMIT $9 OFFSET $10) SELECT r.row_id,r.data,r.object_id,r.parent_id FROM page p JOIN source_current_records r ON r.row_id=p.row_id ORDER BY p.position")))
        .bind(id).bind(collection).bind(filter.q.as_deref().unwrap_or("")).bind(filter.field.as_deref().unwrap_or("")).bind(filter.value.as_deref().unwrap_or("")).bind(filter.parent_id.as_deref().unwrap_or(""))
        .bind(crate::table_query::parse(filter.filters.as_deref())?).bind(filter.sort.as_deref().unwrap_or("")).bind(limit).bind(offset).fetch_all(executor).await?)
}
pub async fn rows(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(filter): Query<Filter>,
) -> ApiResult<Json<Value>> {
    admin(&app, &headers).await?;
    let (page, page_size) = parameters(&filter)?;
    let (source, collection, columns) = selected(&app.pool, &id, &filter).await?;
    let filtered = indexed_filter(&filter)?;
    crate::catalog_index::require_index(&id, &collection, filtered)?;
    let parsed = crate::table_query::parse(filter.filters.as_deref())?;
    let mut fields: Vec<&str> = parsed
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v["column"].as_str())
        .collect();
    fields.extend([
        filter.sort.as_deref().unwrap_or(""),
        filter.field.as_deref().unwrap_or(""),
    ]);
    crate::catalog_index::fields(&id, &collection, &fields)?;
    let total: i64 = if !filtered && filter.parent_id.as_deref().is_none_or(str::is_empty) {
        sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count FROM source_collections WHERE source_id=$1 AND name=$2",
        ))
        .bind(&id)
        .bind(&collection)
        .fetch_one(&app.pool)
        .await?
    } else {
        let relation = crate::catalog_index::relation(&id, &collection);
        let predicate = crate::table_query::predicate("data", "$7");
        sqlx::query_scalar(&crate::tenants::sql(&format!(
            "SELECT count(*) FROM {relation} WHERE {FILTER_SQL} AND {predicate}"
        )))
        .bind(&id)
        .bind(&collection)
        .bind(filter.q.as_deref().unwrap_or(""))
        .bind(filter.field.as_deref().unwrap_or(""))
        .bind(filter.value.as_deref().unwrap_or(""))
        .bind(filter.parent_id.as_deref().unwrap_or(""))
        .bind(crate::table_query::parse(filter.filters.as_deref())?)
        .fetch_one(&app.pool)
        .await?
    };
    let rows=matching(&app.pool,&id,&collection,&filter,page_size,(page-1)*page_size).await?.iter().map(|r|json!({"row_id":r.get::<i64,_>("row_id"),"data":preview(&r.get::<Value,_>("data")),"object_id":r.get::<String,_>("object_id"),"parent_id":r.get::<String,_>("parent_id")})).collect::<Vec<_>>();
    Ok(Json(
        json!({"source":source,"collection":collection,"searchable_columns":crate::catalog_index::searchable_columns(&id,&collection,&json!(columns)),"columns":columns,"rows":rows,"total":total,"page":page,"page_size":page_size}),
    ))
}
pub async fn row(
    State(app): State<App>,
    Path((id, row_id)): Path<(String, i64)>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    admin(&app, &headers).await?;
    let row=sqlx::query(&crate::tenants::sql("SELECT row_id,collection,data,object_id,parent_id FROM source_current_records WHERE source_id=$1 AND row_id=$2")).bind(&id).bind(row_id).fetch_optional(&app.pool).await?.ok_or_else(||ApiError(StatusCode::NOT_FOUND,"Source row not found; refresh after a source ingestion.".into()))?;
    Ok(Json(
        json!({"row_id":row_id,"collection":row.get::<String,_>("collection"),"data":row.get::<Value,_>("data"),"object_id":row.get::<String,_>("object_id"),"parent_id":row.get::<String,_>("parent_id")}),
    ))
}
pub async fn export(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Query(filter): Query<Filter>,
) -> ApiResult<Response> {
    admin(&app, &headers).await?;
    parameters(&filter)?;
    let (source, collection, columns) = selected(&app.pool, &id, &filter).await?;
    let columns = crate::insights_reports::selected_columns(&columns, filter.columns.as_deref())?;
    let expected_hash = source["sha256"].as_str().unwrap_or("").to_owned();
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let hash: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sha256 FROM source_documents WHERE id=$1",
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?;
    if hash.as_deref() != Some(&expected_hash) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Source changed before export; refresh and retry.".into(),
        ));
    }
    let predicate = crate::table_query::predicate("data", "$7");
    let order = crate::table_query::order("data", "$8", filter.direction.as_deref());
    let filtered = indexed_filter(&filter)?;
    crate::catalog_index::require_index(&id, &collection, filtered)?;
    let relation = crate::catalog_index::relation(&id, &collection);
    let statement = if filtered {
        format!("DECLARE source_export NO SCROLL CURSOR FOR WITH matches AS (SELECT row_id,row_number() OVER(ORDER BY {order},ordinal,row_id) AS position FROM {relation} WHERE {FILTER_SQL} AND {predicate}) SELECT r.data FROM matches m JOIN source_current_records r ON r.row_id=m.row_id ORDER BY m.position")
    } else {
        format!("DECLARE source_export NO SCROLL CURSOR FOR SELECT data FROM source_current_records WHERE {FILTER_SQL} AND {predicate} ORDER BY {order},ordinal,row_id")
    };
    sqlx::query(&crate::tenants::sql(&statement))
        .bind(&id)
        .bind(&collection)
        .bind(filter.q.as_deref().unwrap_or(""))
        .bind(filter.field.as_deref().unwrap_or(""))
        .bind(filter.value.as_deref().unwrap_or(""))
        .bind(filter.parent_id.as_deref().unwrap_or(""))
        .bind(crate::table_query::parse(filter.filters.as_deref())?)
        .bind(filter.sort.as_deref().unwrap_or(""))
        .execute(&mut *tx)
        .await?;
    let header_line = columns
        .iter()
        .map(|v| super::csv_cell(&json!(v)))
        .collect::<Vec<_>>()
        .join(",")
        + "\r\n";
    let state = (tx, columns, Some(header_line));
    let stream =
        futures_util::stream::try_unfold(state, |(mut tx, columns, header_line)| async move {
            if let Some(line) = header_line {
                return Ok::<_, std::io::Error>(Some((line, (tx, columns, None))));
            }
            let records = sqlx::query(&crate::tenants::sql("FETCH FORWARD 200 FROM source_export"))
                .fetch_all(&mut *tx)
                .await
                .map_err(std::io::Error::other)?;
            if records.is_empty() {
                tx.rollback().await.map_err(std::io::Error::other)?;
                return Ok(None);
            }
            let mut chunk = String::new();
            for row in &records {
                let data: Value = row.get("data");
                chunk.push_str(
                    &columns
                        .iter()
                        .map(|key| super::csv_cell(&data[key]))
                        .collect::<Vec<_>>()
                        .join(","),
                );
                chunk.push_str("\r\n");
            }
            Ok(Some((chunk, (tx, columns, None))))
        });
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                &crate::insights_reports::disposition(&format!("{id}-{collection}")),
            ),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn identifiers_follow_object_scope() {
        assert_eq!(
            primary_id(
                "assignments",
                &json!({"AppRoleAssignmentId":"AbC_-Xyz","Id":"wrong"})
            ),
            "AbC_-Xyz"
        );
        assert_eq!(
            primary_id("groups", &json!({"ResourceId":"GROUP","Id":"wrong"})),
            "group"
        );
        assert_eq!(
            primary_id(
                "assignments",
                &json!({"AppRoleAssignmentId":"ROLE","ServicePrincipalId":"APP"})
            ),
            "ROLE"
        );
    }
    #[test]
    fn preview_keeps_scalars_and_marks_full_details() {
        let raw = json!({"Name":"abc","Members":[{"Id":"u"}],"Details":{"a":1}});
        let p = preview(&raw);
        assert_eq!(p["Name"], "abc");
        assert_eq!(p["Members"]["count"], 1);
        assert_eq!(raw["Members"][0]["Id"], "u");
    }
}

#[cfg(test)]
mod dependency_tests {
    use super::*;
    #[test]
    fn dependencies_include_jira_and_identity_correlations() {
        let sources: Vec<_> = [
            "svr",
            "sdhc_guests",
            "users",
            "enterprise",
            "entra_devices",
            "defender_endpoint",
            "defender_cloud_apps",
        ]
        .iter()
        .map(|id| json!({"id":id,"label":id}))
        .collect();
        let map = dependency_map(&sources);
        let edges = map["edges"].as_array().unwrap();
        for (from, to) in [
            ("jira", "svr"),
            ("jira", "sdhc_guests"),
            ("users", "svr"),
            ("enterprise", "svr"),
            ("defender", "defender_endpoint"),
            ("defender_endpoint", "shadow"),
        ] {
            assert!(
                edges.iter().any(|e| e["from"] == from && e["to"] == to),
                "{from} -> {to}"
            );
        }
        assert!(!edges
            .iter()
            .any(|e| e["from"] == "graph" && e["to"] == "sdhc_guests"));
        assert!(crate::collection_contract::dependencies("svr").is_empty());
    }
}
