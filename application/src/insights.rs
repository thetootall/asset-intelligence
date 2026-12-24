//! Read-only, workspace-scoped report queries over retained evidence.
use crate::{invalid, permissions, tenants, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, Uri},
    response::{Html, IntoResponse, Redirect, Response},
    routing::get,
    Json, Router,
};
use chrono::{Duration, NaiveDate};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

pub fn source_permission(source: &str) -> Option<&'static str> {
    match source {
        "enterprise" | "users" | "groups" | "assignments" | "access" | "m365" | "provisioning"
        | "packages" | "governance" => Some("evidence.read"),
        "svr" | "sdhc_guests" => Some("portfolio.read"),
        "onprem_ad" => Some("ad.read"),
        "entra_devices"
        | "intune_devices"
        | "defender_devices"
        | "defender_identity_logons"
        | "defender_identity_queries"
        | "defender_peripherals"
        | "defender_software_evidence" => Some("collection.read"),
        _ => None,
    }
}
pub async fn require(app: &App, h: &HeaderMap, source: &str) -> ApiResult<()> {
    permissions::require(app, h, "insights.read").await?;
    if source == "onprem_ad" && tenants::current().is_some() {
        return Err(crate::ApiError(
            axum::http::StatusCode::FORBIDDEN,
            "Classic AD reporting is available in the Datasite workspace only.".into(),
        ));
    }
    permissions::require(
        app,
        h,
        source_permission(source).ok_or_else(|| invalid("Unsupported report source."))?,
    )
    .await?;
    Ok(())
}
pub async fn catalog(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    permissions::require(&app, &h, "insights.read").await?;
    let effective = permissions::effective(&app, &h).await?;
    let grants = effective["permissions"].as_array().unwrap();
    let rows=sqlx::query(&crate::tenants::sql("SELECT d.id,d.label,d.source_completed_at,d.metadata,c.name,c.columns,c.count FROM source_documents d JOIN source_collections c ON c.source_id=d.id ORDER BY d.label,c.name")).fetch_all(&app.pool).await?;
    let mut sources:Vec<Value>=rows.iter().filter(|r|r.get::<&str,_>("id")!="onprem_ad" && source_permission(r.get::<&str,_>("id")).is_some_and(|p|grants.iter().any(|g|g==p))).map(|r|json!({"source":r.get::<String,_>("id"),"label":r.get::<String,_>("label"),"collection":r.get::<String,_>("name"),"columns":r.get::<Value,_>("columns"),"count":r.get::<i64,_>("count"),"collected_at":r.get::<Option<String>,_>("source_completed_at")})).collect();
    if tenants::current().is_none() && grants.iter().any(|g| g == "ad.read") {
        sources.extend(crate::insights_ad::catalog(&app).await?);
    }
    for source in &mut sources {
        source["searchable_columns"] = json!(crate::catalog_index::searchable_columns(
            source["source"].as_str().unwrap_or(""),
            source["collection"].as_str().unwrap_or(""),
            &source["columns"]
        ));
    }
    let apps: Vec<Value> = if grants.iter().any(|g| g == "evidence.read") {
        sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',r.object_id,'app_id',r.data->>'AppId','name',r.data->>'DisplayName') FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='enterprise' AND r.collection='Resources' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY lower(r.data->>'DisplayName'),r.object_id")).fetch_all(&app.pool).await?
    } else {
        vec![]
    };
    let attributes = if grants.iter().any(|g| g == "evidence.read") {
        crate::insights_reports::attributes(&app).await?
    } else {
        json!([])
    };
    let reports = if grants.iter().any(|g| g == "portfolio.read") {
        let (_, columns, scope) = crate::insights_reports::definition("portfolio-ownership")?;
        json!([{"kind":"portfolio-ownership","label":"Portfolio ownership","columns":columns,"scope":scope,"permission":"portfolio.read","date_range":false}])
    } else {
        json!([])
    };
    Ok(Json(
        json!({"reports":reports,"sources":sources,"applications":apps,"attributes":attributes,"timezone":"UTC","scope":"Interactive sign-ins only; source records are retained observations, not all authentication types"}),
    ))
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Daily {
    pub from: String,
    pub to: String,
    pub apps: String,
    #[serde(default = "default_outcome")]
    pub outcome: String,
}
fn default_outcome() -> String {
    "success".into()
}
pub(crate) fn dates(from: &str, to: &str) -> ApiResult<(NaiveDate, NaiveDate)> {
    let a = NaiveDate::parse_from_str(from, "%Y-%m-%d")
        .map_err(|_| invalid("Use YYYY-MM-DD UTC dates."))?;
    let b = NaiveDate::parse_from_str(to, "%Y-%m-%d")
        .map_err(|_| invalid("Use YYYY-MM-DD UTC dates."))?;
    if a.to_string() != from || b.to_string() != to || b < a || (b - a).num_days() > 365 {
        return Err(invalid("Select an inclusive range of at most 366 days."));
    }
    Ok((a, b))
}
pub async fn daily(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Daily>,
) -> ApiResult<Json<Value>> {
    Ok(Json(daily_data(&app, &h, q).await?))
}
pub async fn daily_data(app: &App, h: &HeaderMap, q: Daily) -> ApiResult<Value> {
    require(app, h, "access").await?;
    let (from, to) = dates(&q.from, &q.to)?;
    if !["success", "failure", "all"].contains(&q.outcome.as_str()) {
        return Err(invalid("Unknown sign-in outcome."));
    }
    let ids = q
        .apps
        .split(',')
        .map(|s| {
            uuid::Uuid::parse_str(s)
                .map(|id| id.to_string())
                .map_err(|_| invalid("Choose valid Entra application IDs."))
        })
        .collect::<ApiResult<std::collections::BTreeSet<_>>>()?;
    if ids.len() != 2 {
        return Err(invalid("Select two different Entra applications."));
    }
    let ids: Vec<_> = ids.into_iter().collect();
    let directory = tenants::directory_id(
        &app.pool,
        &tenants::current()
            .map(|t| t.code)
            .unwrap_or_else(|| "DSUS".into()),
    )
    .await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let apps:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',r.object_id,'app_id',r.data->>'AppId','name',r.data->>'DisplayName') FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='enterprise' AND r.collection='Resources' AND r.object_id=ANY($1) AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY r.object_id")).bind(&ids).fetch_all(&mut *tx).await?;
    if apps.len() != 2 {
        return Err(invalid(
            "Both applications must exist in the selected workspace's accepted inventory.",
        ));
    }
    let app_ids = apps
        .iter()
        .map(|a| {
            uuid::Uuid::parse_str(a["app_id"].as_str().unwrap_or(""))
                .map(|id| id.to_string())
                .map_err(|_| invalid("Selected application has no valid client ID."))
        })
        .collect::<ApiResult<Vec<_>>>()?;
    if app_ids[0] == app_ids[1] {
        return Err(invalid(
            "These service principals share a client ID; choose different applications to compare.",
        ));
    }
    let rows=sqlx::query(&crate::tenants::sql("SELECT activity_date AS day,app_id,sum(CASE $5 WHEN 'success' THEN successful_count WHEN 'failure' THEN failed_count ELSE event_count END)::bigint AS logins,count(DISTINCT user_id) AS users,sum(CASE WHEN $5='success' THEN 0 ELSE failed_count END)::bigint AS failures FROM source_signin_days WHERE tenant_id=$1 AND app_id=ANY($2) AND activity_date>=$3 AND activity_date<=$4 AND (CASE $5 WHEN 'success' THEN successful_count WHEN 'failure' THEN failed_count ELSE event_count END)>0 GROUP BY activity_date,app_id"))
        .bind(&directory).bind(&app_ids).bind(&q.from).bind(&q.to).bind(&q.outcome).fetch_all(&mut *tx).await?;
    let coverage=sqlx::query(&crate::tenants::sql("SELECT day,window_start,window_end FROM collection.activity_days WHERE tenant_id=$1 AND day >=$2 AND day <=$3 ORDER BY day")).bind(&directory).bind(from).bind(to).fetch_all(&mut *tx).await?;
    let collected: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT source_completed_at FROM source_documents WHERE id='access'",
    ))
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    let mut result = Vec::new();
    for n in 0..=(to - from).num_days() {
        let date = from + Duration::days(n);
        let day = date.to_string();
        let coverage = coverage
            .iter()
            .find(|r| r.get::<NaiveDate, _>("day") == date);
        let complete = coverage.is_some_and(|r| {
            let start = r.get::<chrono::DateTime<chrono::Utc>, _>("window_start");
            let end = r.get::<chrono::DateTime<chrono::Utc>, _>("window_end");
            start <= date.and_hms_opt(0, 0, 0).unwrap().and_utc()
                && end
                    >= (date + Duration::days(1))
                        .and_hms_opt(0, 0, 0)
                        .unwrap()
                        .and_utc()
        });
        for (index, a) in apps.iter().enumerate() {
            let row = rows.iter().find(|r| {
                r.get::<String, _>("day") == day && r.get::<String, _>("app_id") == app_ids[index]
            });
            let count = |key| {
                row.map(|r| json!(r.get::<i64, _>(key)))
                    .unwrap_or(if complete { json!(0) } else { Value::Null })
            };
            result.push(json!({"date":day,"application":a["name"],"service_principal_id":a["id"],"app_id":app_ids[index],"unique_logins":count("logins"),"unique_users":count("users"),"failed_logins":count("failures"),"coverage":if complete{"Complete"}else if coverage.is_some(){"Partial"}else{"Unknown"}}));
        }
    }
    tx.commit().await?;
    Ok(
        json!({"rows":result,"applications":apps,"from":q.from,"to":q.to,"outcome":q.outcome,"timezone":"UTC","collected_at":collected,"definitions":{"unique_logins":"Distinct retained sign-in event keys matching outcome","unique_users":"Distinct directory user IDs with an event matching outcome; not assigned/entitled users","coverage":"Complete requires accepted full UTC-day coverage. Partial/unknown zero observations are null."},"scope":"Interactive sign-ins only"}),
    )
}
#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Records {
    pub report_name: Option<String>,
    pub source: String,
    pub collection: String,
    #[serde(default)]
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub columns: Option<String>,
    pub time_field: Option<String>,
    pub from: Option<String>,
    pub to: Option<String>,
}
pub async fn records(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Records>,
) -> ApiResult<Json<Value>> {
    Ok(Json(record_data(&app, &h, q).await?))
}
const RECORD_WHERE: &str = "source_id=$1 AND collection=$2 AND ($1='svr' OR tenant_id=(SELECT COALESCE(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id=$1))";
fn record_relation(source: &str, collection: &str) -> (&'static str, &'static str) {
    if source == "onprem_ad" {
        (
            crate::insights_ad::RELATION,
            "source_id=$1 AND collection=$2",
        )
    } else {
        (
            crate::catalog_index::relation(source, collection),
            RECORD_WHERE,
        )
    }
}
fn record_schema_sql(source: &str) -> String {
    if source == "onprem_ad" {
        crate::insights_ad::schema_sql()
    } else {
        "SELECT columns FROM source_collections WHERE source_id=$1 AND name=$2".into()
    }
}
pub async fn record_data(app: &App, h: &HeaderMap, q: Records) -> ApiResult<Value> {
    require(app, h, &q.source).await?;
    let columns: Value = sqlx::query_scalar(&crate::tenants::sql(&record_schema_sql(&q.source)))
        .bind(&q.source)
        .bind(&q.collection)
        .fetch_optional(&app.pool)
        .await?
        .ok_or_else(|| invalid("Unknown source collection."))?;
    let keys: Vec<_> = columns
        .as_array()
        .unwrap()
        .iter()
        .filter_map(Value::as_str)
        .collect();
    let schema: Vec<String> = keys.iter().map(|k| (*k).to_owned()).collect();
    let selected = crate::insights_reports::selected_columns(&schema, q.columns.as_deref())?;
    let size = crate::insights_reports::page_size(q.page_size)?;
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(&filters, q.sort.as_deref(), &keys)?;
    let time = q.time_field.unwrap_or_default();
    let from = q.from.unwrap_or_default();
    let to = q.to.unwrap_or_default();
    if !time.is_empty() {
        if !keys.contains(&time.as_str()) {
            return Err(invalid("Unknown time column."));
        }
        dates(&from, &to)?;
    }
    let predicate = crate::table_query::predicate("data", "$3");
    let order = crate::table_query::order("data", "$4", q.direction.as_deref());
    let page = q.page.unwrap_or(1).clamp(1, 1000000);
    let filtering = !filters.as_array().unwrap().is_empty()
        || q.sort.as_deref().is_some_and(|v| !v.is_empty())
        || !time.is_empty();
    if q.source != "onprem_ad" {
        crate::catalog_index::require_index(&q.source, &q.collection, filtering)?;
        let mut fields: Vec<&str> = filters
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|v| v["column"].as_str())
            .collect();
        fields.extend([q.sort.as_deref().unwrap_or(""), time.as_str()]);
        crate::catalog_index::fields(&q.source, &q.collection, &fields)?;
    }
    let (relation, record_where) = record_relation(&q.source, &q.collection);
    let time_predicate = if q.source == "access" && q.collection == "SignInEvents" && time == "Date"
    {
        "activity_date>=$6 AND activity_date<=$7 AND $5::text='Date'".to_owned()
    } else {
        "($5='' OR (substring(data->>$5,1,10) ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' AND substring(data->>$5,1,10)>=$6 AND substring(data->>$5,1,10)<=$7))".to_owned()
    };
    let sql = if q.source != "onprem_ad" && !filtering {
        format!("WITH page AS MATERIALIZED (SELECT row_id,ordinal FROM source_current_records WHERE {RECORD_WHERE} AND $3::jsonb='[]'::jsonb AND $4::text='' AND $5::text='' AND $6::text IS NOT NULL AND $7::text IS NOT NULL ORDER BY ordinal,row_id LIMIT $9 OFFSET $8) SELECT (SELECT jsonb_object_agg(k,r.data->k) FROM unnest($10::text[]) k) AS data FROM page p JOIN source_current_records r ON r.row_id=p.row_id ORDER BY p.ordinal,p.row_id")
    } else if q.source != "onprem_ad" {
        format!("WITH page AS MATERIALIZED (SELECT row_id,row_number() OVER(ORDER BY {order},row_id) AS position FROM {relation} WHERE {record_where} AND {predicate} AND {time_predicate} ORDER BY {order},row_id LIMIT $9 OFFSET $8) SELECT (SELECT jsonb_object_agg(k,r.data->k) FROM unnest($10::text[]) k) AS data FROM page p JOIN source_current_records r ON r.row_id=p.row_id ORDER BY p.position")
    } else {
        format!("SELECT (SELECT jsonb_object_agg(k,data->k) FROM unnest($10::text[]) k) AS data FROM {relation} WHERE {record_where} AND {predicate} AND {time_predicate} ORDER BY {order},row_id LIMIT $9 OFFSET $8")
    };
    let rows = sqlx::query(&crate::tenants::sql(&sql))
        .bind(&q.source)
        .bind(&q.collection)
        .bind(filters)
        .bind(q.sort.unwrap_or_default())
        .bind(time)
        .bind(from)
        .bind(to)
        .bind((page - 1) * size)
        .bind(size + 1)
        .bind(&selected)
        .fetch_all(&app.pool)
        .await?;
    let more = rows.len() > size as usize;
    let rows: Vec<Value> = rows
        .iter()
        .take(size as usize)
        .map(|r| r.get("data"))
        .collect();
    let total = if more {
        None
    } else {
        Some((page - 1) * size + rows.len() as i64)
    };
    Ok(
        json!({"rows":rows,"columns":selected,"schema":columns,"total":total,"has_more":more,"page":page,"page_size":size,"scope":"Current retained source records, not historical snapshots. Time filtering uses ISO YYYY-MM-DD fields."}),
    )
}
pub async fn export(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Records>,
) -> ApiResult<Response> {
    if q.source == "onprem_ad" {
        permissions::require(&app, &h, "ad.export").await?;
    }
    // Reuse the exact page validation and permission gates before opening a stable export snapshot.
    let validated = record_data(&app, &h, q.clone()).await?;
    let columns: Vec<String> = serde_json::from_value(validated["columns"].clone())
        .map_err(|_| invalid("Invalid source schema."))?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let current: Option<Value> =
        sqlx::query_scalar(&crate::tenants::sql(&record_schema_sql(&q.source)))
            .bind(&q.source)
            .bind(&q.collection)
            .fetch_optional(&mut *tx)
            .await?;
    if current.as_ref() != Some(&validated["schema"]) {
        return Err(crate::ApiError(
            axum::http::StatusCode::CONFLICT,
            "Source schema changed; refresh the report.".into(),
        ));
    }
    let predicate = crate::table_query::predicate("data", "$3");
    let order = crate::table_query::order("data", "$4", q.direction.as_deref());
    let (relation, record_where) = record_relation(&q.source, &q.collection);
    let filtering = !crate::table_query::parse(q.filters.as_deref())?
        .as_array()
        .unwrap()
        .is_empty()
        || q.sort.as_deref().is_some_and(|s| !s.is_empty())
        || q.time_field.as_deref().is_some_and(|s| !s.is_empty());
    let time_predicate="($5='' OR (substring(data->>$5,1,10) ~ '^[0-9]{4}-[0-9]{2}-[0-9]{2}$' AND substring(data->>$5,1,10)>=$6 AND substring(data->>$5,1,10)<=$7))";
    let sql = if q.source != "onprem_ad" && filtering {
        format!("DECLARE insights_export NO SCROLL CURSOR FOR WITH matches AS (SELECT row_id,row_number() OVER(ORDER BY {order},row_id) AS position FROM {relation} WHERE {record_where} AND {predicate} AND {time_predicate}) SELECT (SELECT jsonb_object_agg(k,r.data->k) FROM unnest($8::text[]) k) AS data FROM matches m JOIN source_current_records r ON r.row_id=m.row_id ORDER BY m.position")
    } else {
        let relation = if q.source == "onprem_ad" {
            relation
        } else {
            "source_current_records"
        };
        format!("DECLARE insights_export NO SCROLL CURSOR FOR SELECT (SELECT jsonb_object_agg(k,data->k) FROM unnest($8::text[]) k) AS data FROM {relation} WHERE {record_where} AND {predicate} AND {time_predicate} ORDER BY {order},row_id")
    };
    sqlx::query(&crate::tenants::sql(&sql))
        .bind(&q.source)
        .bind(&q.collection)
        .bind(crate::table_query::parse(q.filters.as_deref())?)
        .bind(q.sort.unwrap_or_default())
        .bind(q.time_field.unwrap_or_default())
        .bind(q.from.unwrap_or_default())
        .bind(q.to.unwrap_or_default())
        .bind(&columns)
        .execute(&mut *tx)
        .await?;
    Ok(csv_response(
        tx,
        columns,
        q.report_name
            .as_deref()
            .unwrap_or(&format!("{}-{}", q.source, q.collection)),
    ))
}
pub(crate) fn csv_response(
    tx: sqlx::Transaction<'static, sqlx::Postgres>,
    columns: Vec<String>,
    report: &str,
) -> Response {
    let header = columns
        .iter()
        .map(|c| crate::csv_cell(&json!(c)))
        .collect::<Vec<_>>()
        .join(",")
        + "\r\n";
    let stream = futures_util::stream::try_unfold(
        (tx, columns, Some(header)),
        |(mut tx, columns, header)| async move {
            if let Some(header) = header {
                return Ok::<_, std::io::Error>(Some((header, (tx, columns, None))));
            }
            let rows = sqlx::query(&crate::tenants::sql(
                "FETCH FORWARD 200 FROM insights_export",
            ))
            .fetch_all(&mut *tx)
            .await
            .map_err(std::io::Error::other)?;
            if rows.is_empty() {
                tx.rollback().await.map_err(std::io::Error::other)?;
                return Ok(None);
            }
            let mut chunk = String::new();
            for row in rows {
                let data: Value = row.get("data");
                chunk.push_str(
                    &columns
                        .iter()
                        .map(|c| crate::csv_cell(&data[c]))
                        .collect::<Vec<_>>()
                        .join(","),
                );
                chunk.push_str("\r\n");
            }
            Ok(Some((chunk, (tx, columns, None))))
        },
    );
    let entity = tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into());
    let filename = crate::insights_reports::filename(&entity, report, "csv");
    (
        [
            (axum::http::header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                axum::http::header::CONTENT_DISPOSITION,
                &format!("attachment; filename=\"{filename}\""),
            ),
        ],
        axum::body::Body::from_stream(stream),
    )
        .into_response()
}
pub fn routes() -> Router<App> {
    Router::new()
        .merge(crate::insights_m365::routes())
        .route(
            "/endpoints",
            get(|| async { Html(include_str!("../web/endpoints.html")) }),
        )
        .merge(crate::endpoints::assets())
        .route("/api/endpoints/records", get(crate::endpoints::records))
        .route("/api/endpoints/devices/:id", get(crate::endpoints::detail))
        .route(
            "/api/insights/dashboard/endpoints",
            get(crate::endpoints::dashboard),
        )
        .route(
            "/insights",
            get(|uri: Uri| async move {
                Redirect::temporary(&format!(
                    "/insights/query{}",
                    uri.query().map(|q| format!("?{q}")).unwrap_or_default()
                ))
            }),
        )
        .route(
            "/insights/dashboard",
            get(|| async { Html(include_str!("../web/insights-dashboard.html")) }),
        )
        .route(
            "/api/insights/dashboard",
            get(crate::insights_dashboard::dashboard),
        )
        .route(
            "/service/assets/insights-dashboard.js",
            get(dashboard_script),
        )
        .route("/insights/explorer", get(crate::explorer::page))
        .route(
            "/api/insights/saved-reports",
            get(crate::saved_reports::list).post(crate::saved_reports::create),
        )
        .route(
            "/api/insights/saved-reports/:id",
            axum::routing::put(crate::saved_reports::update),
        )
        .route(
            "/insights/query",
            get(|| async { Html(include_str!("../web/insights.html")) }),
        )
        .route(
            "/api/insights/dashboard-views",
            get(crate::dashboard_views::list).post(crate::dashboard_views::create),
        )
        .route(
            "/api/insights/dashboard-views/:id",
            axum::routing::put(crate::dashboard_views::update),
        )
        .route(
            "/api/insights/dashboard/migration",
            get(crate::insights_dashboard::migration),
        )
        .route(
            "/api/insights/dashboard/executive",
            get(crate::insights_executive::dashboard),
        )
        .route(
            "/api/insights/dashboard/shadow-ai",
            get(crate::shadow_dashboard::dashboard),
        )
        .route(
            "/api/insights/dashboard/domains",
            get(crate::insights_dashboard::domains),
        )
        .route(
            "/api/insights/dashboard/groups",
            get(crate::group_activity::dashboard),
        )
        .route("/api/insights/catalog", get(catalog))
        .route("/api/insights/daily", get(daily))
        .route("/api/insights/records", get(records))
        .route("/api/insights/records.csv", get(export))
        .route("/api/insights/report", get(crate::insights_reports::report))
        .route(
            "/api/insights/report.csv",
            get(crate::insights_reports::export),
        )
        .route(
            "/service/assets/insights.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../web/insights.js"),
                )
            }),
        )
}
pub async fn dashboard_script() -> impl IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        include_str!("../web/insights-dashboard.js"),
    )
}
pub async fn script() -> impl axum::response::IntoResponse {
    (
        [(
            axum::http::header::CONTENT_TYPE,
            "text/javascript; charset=utf-8",
        )],
        include_str!("../web/insights.js"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn bounded_dates() {
        assert!(dates("2026-01-01", "2026-01-31").is_ok());
        assert!(dates("2026-02-02", "2026-01-01").is_err());
        assert!(dates("2020-01-01", "2026-01-01").is_err());
        assert!(dates("junk", "2026-01-01").is_err());
        assert!(dates("2026-1-1", "2026-01-01").is_err());
        assert!(source_permission("credentials").is_none());
    }
}
