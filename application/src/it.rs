//! Durable IT application evidence and separately reviewed management decisions.
use super::{csv_cell, invalid, named_person, valid_date, ApiError, ApiResult, App};
use axum::{
    body::Body,
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use chrono::{DateTime, NaiveDate, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::HashMap;

fn default_management() -> Value {
    json!({"technical_owner":"","review_status":"Unreviewed","criticality":"Unknown","next_review_date":"","notes":"","decision_reason":"","evidence_ref":""})
}

pub async fn page(State(app): State<App>, headers: HeaderMap) -> ApiResult<Html<&'static str>> {
    crate::permissions::identity(&app, &headers)?;
    Ok(Html(include_str!("../web/it.html")))
}

async fn asset_links(
    c: &mut sqlx::PgConnection,
    rows: &[sqlx::postgres::PgRow],
) -> ApiResult<HashMap<(String, String), Vec<Value>>> {
    let tenants: Vec<String> = rows
        .iter()
        .map(|r| r.get::<String, _>("tenant_id").to_lowercase())
        .collect();
    let principals: Vec<String> = rows
        .iter()
        .map(|r| r.get::<String, _>("service_principal_id").to_lowercase())
        .collect();
    let links=sqlx::query(&crate::tenants::sql("SELECT l.* FROM unnest($1::text[],$2::text[]) k(tenant,principal) JOIN asset_application_links l ON l.tenant_id=k.tenant AND l.service_principal_id=k.principal ORDER BY l.asset_id"))
 .bind(tenants).bind(principals).fetch_all(c).await?;
    let mut result = HashMap::<(String, String), Vec<Value>>::new();
    for r in links {
        result.entry((r.get("tenant_id"),r.get("service_principal_id"))).or_default().push(json!({"id":r.get::<String,_>("asset_id"),"name":r.get::<String,_>("name"),"mapping_status":r.get::<String,_>("mapping_status")}));
    }
    Ok(result)
}
fn application_json(
    row: &sqlx::postgres::PgRow,
    links: &HashMap<(String, String), Vec<Value>>,
) -> Value {
    let tenant: String = row.get("tenant_id");
    let principal: String = row.get("service_principal_id");
    let snapshot: String = row.get("snapshot_id");
    let latest: Option<String> = row.get("latest_snapshot_id");
    json!({"id":row.get::<String,_>("id"),"source":row.get::<Value,_>("source"),"management":row.get::<Value,_>("management"),
        "version":row.get::<i64,_>("version"),"snapshot_id":snapshot,"source_present_in_latest":latest.as_ref()==Some(&snapshot),
        "microsoft_first_party":row.get::<bool,_>("microsoft_first_party"),
        "linked_assets":links.get(&(tenant.to_lowercase(),principal.to_lowercase())).cloned().unwrap_or_default()})
}
// Reuse Integration's publisher/owner evidence; no source rows or stored reviews change.
const APPLICATION_SELECT: &str = "SELECT a.*, (coalesce(lower(a.source->>'publisher') LIKE '%microsoft%',false) OR EXISTS (SELECT 1 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='enterprise' AND r.collection='Resources' AND r.object_id=a.service_principal_id AND r.tenant_id=a.tenant_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2' AND r.data->>'AppOwnerOrganizationId'='f8cdef31-a31e-4b4a-93e4-5f571e91255a')) AS microsoft_first_party FROM platform_entra_applications a";

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GridQuery {
    pub search: Option<String>,
    pub enabled: Option<String>,
    pub sso: Option<String>,
    pub review: Option<String>,
    pub attention: Option<String>,
    pub hide_microsoft: Option<bool>,
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
}
fn grid_predicate(q: &GridQuery) -> ApiResult<String> {
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "name",
            "publisher",
            "enabled",
            "sso",
            "owners",
            "users",
            "provisioning",
            "portfolio",
            "review",
            "attention",
        ],
    )?;
    if q.search.as_ref().is_some_and(|s| s.len() > 1000)
        || !(1..=200).contains(&q.limit.unwrap_or(50))
        || !(0..=1_000_000).contains(&q.offset.unwrap_or(0))
    {
        return Err(invalid(
            "Use a page of 1–200 applications and at most 1,000 search characters.",
        ));
    }
    Ok(format!("($1='' OR strpos(lower(search),lower($1))>0) AND (NOT $2 OR NOT microsoft) AND ($3='all' OR ($3='unknown' AND (s->>'enabled' IS NULL OR s->>'enabled' NOT IN ('true','false'))) OR s->>'enabled'=$3) AND ($4='all' OR ($4='__unknown' AND coalesce(s->>'sso_mode','')='') OR s->>'sso_mode'=$4) AND ($5='all' OR fields->>'review'=$5) AND ($6='all' OR CASE $6 WHEN 'no-owner' THEN s->>'owner_count'='0' WHEN 'access-unknown' THEN NOT coalesce(access_known,false) WHEN 'certificate' THEN nullif(s->>'certificate_earliest_expiry','') IS NOT NULL AND left(s->>'certificate_earliest_expiry',10)<=to_char(current_date+30,'YYYY-MM-DD') WHEN 'warnings' THEN strpos(fields->>'attention','Workbook warning')>0 WHEN 'missing' THEN NOT current WHEN 'review-due' THEN nullif(m->>'next_review_date','') IS NOT NULL AND left(m->>'next_review_date',10)<=to_char(current_date,'YYYY-MM-DD') WHEN 'unlinked' THEN links=0 ELSE false END) AND {}",crate::table_query::predicate("fields","$7")))
}
fn grid_order(q: &GridQuery) -> String {
    let value = match q.sort.as_deref().unwrap_or("name") {
        "publisher" => "s->>'publisher'",
        "enabled" => "s->>'enabled'",
        "sso" => "s->>'sso_mode'",
        "owners" => "s->>'owner_count'",
        "users" => "p->>'effective_user_assignments'",
        "provisioning" => "p->>'provisioning_status'",
        "portfolio" => "links::text",
        "review" => "coalesce(m->>'review_status','Unreviewed')",
        "attention" => "fields->>'attention'",
        _ => "name",
    };
    crate::table_query::scalar_order(value, q.direction.as_deref())
}
fn bind_grid<'a>(
    query: sqlx::query::Query<'a, sqlx::Postgres, sqlx::postgres::PgArguments>,
    q: &GridQuery,
) -> sqlx::query::Query<'a, sqlx::Postgres, sqlx::postgres::PgArguments> {
    query
        .bind(q.search.clone().unwrap_or_default())
        .bind(q.hide_microsoft.unwrap_or(false))
        .bind(q.enabled.clone().unwrap_or_else(|| "all".into()))
        .bind(q.sso.clone().unwrap_or_else(|| "all".into()))
        .bind(q.review.clone().unwrap_or_else(|| "all".into()))
        .bind(q.attention.clone().unwrap_or_else(|| "all".into()))
        .bind(
            serde_json::from_str::<Value>(q.filters.as_deref().unwrap_or("[]"))
                .unwrap_or(json!([])),
        )
        .bind(q.sort.clone().unwrap_or_else(|| "name".into()))
}
pub async fn bootstrap(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<GridQuery>,
) -> ApiResult<Json<Value>> {
    let user = crate::permissions::identity(&app, &headers)?;
    let predicate = grid_predicate(&q)?;
    let order = grid_order(&q);
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    // These interactive index queries are too short to amortize PostgreSQL JIT.
    sqlx::query(&crate::tenants::sql(
        "SELECT set_config('jit','off',true),set_config('statement_timeout','10s',true)",
    ))
    .execute(&mut *tx)
    .await?;
    let grid = include_str!("it_grid.sql");
    let sql=format!("{grid} SELECT id,count(*) OVER() AS total FROM grid WHERE {predicate} AND $8::text IS NOT NULL ORDER BY {order},lower(name),id LIMIT $9 OFFSET $10");
    let keys = bind_grid(sqlx::query(&crate::tenants::sql(&sql)), &q)
        .bind(q.limit.unwrap_or(50))
        .bind(q.offset.unwrap_or(0))
        .fetch_all(&mut *tx)
        .await?;
    let total = if let Some(row) = keys.first() {
        row.get::<i64, _>("total")
    } else {
        let count = format!(
            "{grid} SELECT count(*) AS total FROM grid WHERE {predicate} AND $8::text IS NOT NULL"
        );
        bind_grid(sqlx::query(&crate::tenants::sql(&count)), &q)
            .fetch_one(&mut *tx)
            .await?
            .get::<i64, _>("total")
    };
    let ids: Vec<String> = keys.iter().map(|r| r.get("id")).collect();
    // Only selected identities enter the detailed application view.
    let rows = sqlx::query(&crate::tenants::sql(&format!(
        "{APPLICATION_SELECT} WHERE a.id=ANY($1) ORDER BY array_position($1,a.id)"
    )))
    .bind(ids)
    .fetch_all(&mut *tx)
    .await?;
    let links = asset_links(&mut tx, &rows).await?;
    let applications: Vec<_> = rows.iter().map(|r| application_json(r, &links)).collect();
    let stats:Value=sqlx::query_scalar(&crate::tenants::sql(&format!("{grid} SELECT jsonb_build_object('applications',count(*),'current_applications',count(*) FILTER(WHERE current),'enabled',count(*) FILTER(WHERE current AND s->>'enabled'='true'),'enabled_known',count(*) FILTER(WHERE current AND s->>'enabled' IN ('true','false')),'no_entra_owner',count(*) FILTER(WHERE current AND s->>'owner_count'='0'),'owner_known',count(*) FILTER(WHERE current AND nullif(s->>'owner_count','') IS NOT NULL),'reviewed',count(*) FILTER(WHERE current AND coalesce(m->>'review_status','Unreviewed')='Reviewed'),'unreviewed',count(*) FILTER(WHERE current AND coalesce(m->>'review_status','Unreviewed')='Unreviewed'),'linked_to_portfolio',count(*) FILTER(WHERE current AND links>0),'assignments_known',count(*) FILTER(WHERE current AND nullif(p->>'effective_user_assignments','') IS NOT NULL),'provisioning_known',count(*) FILTER(WHERE current AND nullif(p->>'provisioning_job_count','') IS NOT NULL),'provisioning_enabled',count(*) FILTER(WHERE current AND p->>'provisioning_enabled'='true'),'certificate_known',count(*) FILTER(WHERE current AND nullif(s->>'certificate_earliest_expiry','') IS NOT NULL),'sso_modes',coalesce(jsonb_agg(DISTINCT s->>'sso_mode') FILTER(WHERE coalesce(s->>'sso_mode','')<>''),'[]')) FROM grid"))).fetch_one(&mut *tx).await?;
    let snapshot=sqlx::query(&crate::tenants::sql("SELECT sha256 AS id,imported_at,metadata || jsonb_build_object('basis','Accepted live Entra collection','source_completed_at',source_completed_at) AS metadata FROM source_documents WHERE id='enterprise' AND metadata->>'collection_status'='Complete' AND metadata->>'collection_contract_version'='2' UNION ALL SELECT id,imported_at,metadata FROM it_snapshots ORDER BY imported_at DESC,id DESC LIMIT 1")).fetch_optional(&mut *tx).await?.map(|r|json!({"id":r.get::<String,_>("id"),"imported_at":r.get::<DateTime<Utc>,_>("imported_at"),"metadata":r.get::<Value,_>("metadata")}));
    tx.commit().await?;
    Ok(Json(
        json!({"permissions":crate::permissions::effective(&app,&headers).await?["permissions"],"user":user,"read_only":app.read_only,"local_mode":app.auth=="local","snapshot":snapshot,"applications":applications,"stats":stats,"paged":true,"total":total,"offset":q.offset.unwrap_or(0),"limit":q.limit.unwrap_or(50)}),
    ))
}

pub async fn detail(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Json<Value>> {
    crate::permissions::identity(&app, &headers)?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    // These interactive index queries are too short to amortize PostgreSQL JIT.
    sqlx::query(&crate::tenants::sql(
        "SELECT set_config('jit','off',true),set_config('statement_timeout','10s',true)",
    ))
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query(&crate::tenants::sql(&format!(
        "{APPLICATION_SELECT} WHERE id=$1"
    )))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "IT application not found.".into()))?;
    let links = asset_links(&mut tx, std::slice::from_ref(&row)).await?;
    let audit:Vec<_>=sqlx::query(&crate::tenants::sql("SELECT * FROM audit WHERE entity_type='it_application' AND entity_id=$1 ORDER BY at DESC,id DESC LIMIT 200")).bind(&id).fetch_all(&mut *tx).await?.iter().map(|r|json!({"actor":r.get::<String,_>("actor"),"action":r.get::<String,_>("action"),"at":r.get::<DateTime<Utc>,_>("at"),"before":r.get::<Option<Value>,_>("before_data"),"after":r.get::<Option<Value>,_>("after_data")})).collect();
    tx.commit().await?;
    Ok(Json(
        json!({"application":application_json(&row,&links),"audit":audit}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    version: i64,
    management: Value,
    reason: String,
    evidence: String,
}
fn validate_review(before: &Value, after: &Value, reason: &str, evidence: &str) -> ApiResult<()> {
    if reason.trim().is_empty()
        || evidence.trim().is_empty()
        || reason.len() > 4000
        || evidence.len() > 4000
    {
        return Err(invalid(
            "A reason and evidence reference are required (up to 4000 characters).",
        ));
    }
    let allowed = [
        "technical_owner",
        "review_status",
        "criticality",
        "next_review_date",
        "notes",
        "decision_reason",
        "evidence_ref",
    ];
    let object = after
        .as_object()
        .ok_or_else(|| invalid("management must be an object."))?;
    if object.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid("Unknown IT management field."));
    }
    for field in allowed {
        super::text_field(after, field)?;
    }
    let status = after["review_status"].as_str().unwrap();
    let previous = before["review_status"].as_str().unwrap_or("Unreviewed");
    let valid = previous == status
        || match previous {
            "Unreviewed" => status == "In progress",
            "In progress" => ["Reviewed", "Exception"].contains(&status),
            "Reviewed" => status == "In progress",
            "Exception" => ["In progress", "Reviewed"].contains(&status),
            _ => false,
        };
    if !["Unreviewed", "In progress", "Reviewed", "Exception"].contains(&status) || !valid {
        return Err(invalid("Move an unreviewed application to In progress before completing review. Reopen reviewed applications to make a new assessment."));
    }
    if !["Unknown", "Low", "Medium", "High", "Critical"]
        .contains(&after["criticality"].as_str().unwrap())
    {
        return Err(invalid("Unknown criticality."));
    }
    let date = after["next_review_date"].as_str().unwrap();
    if !valid_date(date) {
        return Err(invalid("Review date must use YYYY-MM-DD."));
    }
    if ["Reviewed", "Exception"].contains(&status)
        && !named_person(after["technical_owner"].as_str().unwrap())
    {
        return Err(invalid(
            "A completed review or exception requires an accountable technical owner.",
        ));
    }
    if status == "Exception"
        && NaiveDate::parse_from_str(date, "%Y-%m-%d")
            .map(|d| d <= Utc::now().date_naive())
            .unwrap_or(true)
    {
        return Err(invalid("Exceptions require a future review date."));
    }
    Ok(())
}
pub async fn change(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> ApiResult<Json<Value>> {
    let user = crate::permissions::write(&app, &headers, "portfolio.write").await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,72031014))",
    ))
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    let row = sqlx::query(&crate::tenants::sql("SELECT management,version,base_version,source,snapshot_id FROM platform_entra_applications WHERE id=$1"),
    )
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "IT application not found.".into()))?;
    if row.get::<i64, _>("version") != change.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "This application changed. Reload before saving.".into(),
        ));
    }
    let before: Value = row.get("management");
    let mut after = before.clone();
    for (key, value) in change
        .management
        .as_object()
        .ok_or_else(|| invalid("management must be an object."))?
    {
        after[key] = value.clone();
    }
    after["decision_reason"] = json!(change.reason.trim());
    after["evidence_ref"] = json!(change.evidence.trim());
    validate_review(&before, &after, &change.reason, &change.evidence)?;
    sqlx::query(&crate::tenants::sql("INSERT INTO platform_entra_reviews(id,management,version,source,snapshot_id,source_version) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(id) DO UPDATE SET management=EXCLUDED.management,version=EXCLUDED.version,source=EXCLUDED.source,snapshot_id=EXCLUDED.snapshot_id,source_version=EXCLUDED.source_version,updated_at=clock_timestamp()"))
        .bind(&id).bind(&after).bind(change.version + 1).bind(row.get::<Value,_>("source")).bind(row.get::<String,_>("snapshot_id")).bind(row.get::<i64,_>("base_version")).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('it_application',$1,$2,'IT review decision',$3,$4)")).bind(&id).bind(&user.name).bind(&before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

pub async fn import_snapshot(
    pool: &PgPool,
    root: &std::path::Path,
    manifest: crate::sources::Manifest,
    actor: &str,
) -> anyhow::Result<usize> {
    let root = root.to_owned();
    let loaded =
        tokio::task::spawn_blocking(move || crate::it_sources::load(&root, &manifest)).await??;
    let tenant = loaded.metadata["tenant_id"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing tenant identity."))?;
    let workbook_hash = loaded.metadata["workbook_sha256"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Missing workbook fingerprint."))?;
    let mut metadata = loaded.metadata.clone();
    metadata["source_sha256"] = json!(loaded.fingerprint);
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SELECT pg_advisory_xact_lock($1)"))
        .bind(724631911_i64)
        .execute(&mut *tx)
        .await?;
    let existing: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM it_snapshots WHERE workbook_sha256=$1)",
    ))
    .bind(workbook_hash)
    .fetch_one(&mut *tx)
    .await?;
    if existing {
        tx.rollback().await?;
        return Ok(loaded.records.len());
    }
    if let Some(previous) = sqlx::query(&crate::tenants::sql(
        "SELECT tenant_id,metadata FROM it_snapshots ORDER BY imported_at DESC LIMIT 1",
    ))
    .fetch_optional(&mut *tx)
    .await?
    {
        anyhow::ensure!(
            previous.get::<String, _>("tenant_id") == tenant,
            "The IT landscape tenant differs from the current workspace."
        );
        let old: Value = previous.get("metadata");
        if let Some(old_date) = old["source_completed_at"]
            .as_str()
            .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        {
            let new_date = metadata["source_completed_at"]
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .ok_or_else(|| {
                    anyhow::anyhow!("Cannot replace dated evidence with an undated snapshot.")
                })?;
            anyhow::ensure!(
                new_date >= old_date,
                "An older IT snapshot cannot replace newer evidence."
            );
        }
    }
    let id = uuid::Uuid::new_v4().to_string();
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO it_snapshots(id,tenant_id,workbook_sha256,metadata) VALUES($1,$2,$3,$4)",
    ))
    .bind(&id)
    .bind(tenant)
    .bind(workbook_hash)
    .bind(&metadata)
    .execute(&mut *tx)
    .await?;
    for record in &loaded.records {
        let source = serde_json::to_value(record)?;
        sqlx::query(&crate::tenants::sql("INSERT INTO it_applications(id,tenant_id,service_principal_id,source,management,snapshot_id) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(id) DO UPDATE SET source=EXCLUDED.source,snapshot_id=EXCLUDED.snapshot_id,version=it_applications.version+1,updated_at=clock_timestamp()"))
            .bind(&record.id).bind(&record.tenant_id).bind(&record.service_principal_id).bind(source).bind(default_management()).bind(&id).execute(&mut *tx).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('it_snapshot',$1,$2,'IT landscape imported',$3)")).bind(&id).bind(actor).bind(json!({"workbook_sha256":workbook_hash,"record_count":loaded.records.len()})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(loaded.records.len())
}

pub async fn report(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<GridQuery>,
) -> ApiResult<Response> {
    crate::permissions::identity(&app, &headers)?;
    let predicate = grid_predicate(&q)?;
    let order = grid_order(&q);
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    // These interactive index queries are too short to amortize PostgreSQL JIT.
    sqlx::query(&crate::tenants::sql(
        "SELECT set_config('jit','off',true),set_config('statement_timeout','10s',true)",
    ))
    .execute(&mut *tx)
    .await?;
    let sql=format!("DECLARE entra_export NO SCROLL CURSOR FOR {} SELECT id FROM grid WHERE {predicate} AND $8::text IS NOT NULL ORDER BY {order},lower(name),id",include_str!("it_grid.sql"));
    bind_grid(sqlx::query(&crate::tenants::sql(&sql)), &q)
        .execute(&mut *tx)
        .await?;
    let columns = [
        ("Application", "source", "display_name"),
        ("Tenant ID", "source", "tenant_id"),
        ("Service principal ID", "source", "service_principal_id"),
        ("App ID", "source", "app_id"),
        ("Enabled", "source", "enabled"),
        ("SSO mode", "source", "sso_mode"),
        ("Entra owner count", "source", "owner_count"),
        (
            "Direct user assignments",
            "source",
            "direct_user_assignments",
        ),
        ("Group assignments", "source", "group_assignments"),
        (
            "Effective assigned users",
            "source",
            "effective_user_assignments",
        ),
        ("Provisioning status", "source", "provisioning_status"),
        ("Provisioning jobs", "source", "provisioning_job_count"),
        ("Certificate status", "source", "certificate_status"),
        (
            "Certificate earliest expiry",
            "source",
            "certificate_earliest_expiry",
        ),
        (
            "Access collection status",
            "source",
            "access_collection_status",
        ),
        ("Last accessed", "source", "last_accessed_at"),
        ("Governance status", "source", "governance_status"),
        ("CSA coverage percent", "source", "csa_coverage_percent"),
        ("Technical owner", "management", "technical_owner"),
        ("Review status", "management", "review_status"),
        ("Criticality", "management", "criticality"),
        ("Next review", "management", "next_review_date"),
        ("Notes", "management", "notes"),
    ];
    let mut csv = columns
        .iter()
        .map(|(label, _, _)| csv_cell(&json!(label)))
        .collect::<Vec<_>>()
        .join(",");
    csv.push_str(",\"Present in latest snapshot\"\r\n");
    let stream =
        futures_util::stream::try_unfold((tx, Some(csv)), move |(mut tx, header)| async move {
            if let Some(csv) = header {
                return Ok::<_, std::io::Error>(Some((csv, (tx, None))));
            }
            let keys = sqlx::query(&crate::tenants::sql("FETCH FORWARD 200 FROM entra_export"))
                .fetch_all(&mut *tx)
                .await
                .map_err(std::io::Error::other)?;
            if keys.is_empty() {
                tx.rollback().await.map_err(std::io::Error::other)?;
                return Ok(None);
            }
            let ids: Vec<String> = keys.iter().map(|r| r.get("id")).collect();
            let rows = sqlx::query(&crate::tenants::sql(&format!(
                "{APPLICATION_SELECT} WHERE a.id=ANY($1) ORDER BY array_position($1,a.id)"
            )))
            .bind(ids)
            .fetch_all(&mut *tx)
            .await
            .map_err(std::io::Error::other)?;
            let links = HashMap::new();
            let mut chunk = String::new();
            for row in &rows {
                let application = application_json(row, &links);
                chunk.push_str(
                    &columns
                        .iter()
                        .map(|(_, part, key)| csv_cell(&application[*part][*key]))
                        .collect::<Vec<_>>()
                        .join(","),
                );
                chunk.push(',');
                chunk.push_str(&csv_cell(&application["source_present_in_latest"]));
                chunk.push_str("\r\n");
            }
            Ok(Some((chunk, (tx, None))))
        });
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                &crate::insights_reports::disposition("entra-applications"),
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
    fn review_requires_workflow_accountability_and_expiring_exception() {
        let before = default_management();
        let mut after = before.clone();
        after["review_status"] = json!("Reviewed");
        after["technical_owner"] = json!("Named owner");
        assert!(validate_review(&before, &after, "Assessed", "test://evidence").is_err());
        after["review_status"] = json!("In progress");
        assert!(validate_review(&before, &after, "Assessed", "test://evidence").is_ok());
        let before = after.clone();
        after["review_status"] = json!("Exception");
        assert!(validate_review(&before, &after, "Assessed", "test://evidence").is_err());
        after["next_review_date"] = json!("2099-01-01");
        assert!(validate_review(&before, &after, "Assessed", "test://evidence").is_ok());
        after["technical_owner"] = json!("Unknown");
        assert!(validate_review(&before, &after, "Assessed", "test://evidence").is_err());
    }
}
