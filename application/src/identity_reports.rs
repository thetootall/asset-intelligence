//! Bounded identity reports; raw payloads are read only after paging.
use crate::{identity_logons as identity, invalid, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

const SUMMARY_COLUMNS: &[&str] = &[
    "Group",
    "PhysicalRows",
    "Occurrences",
    "Successes",
    "Failures",
    "FailureRate",
    "UniqueAccounts",
    "UniqueSourceDevices",
    "MissingAccountRows",
    "MissingDeviceRows",
    "FirstSeen",
    "LastSeen",
];

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/insights/identity/catalog", get(catalog))
        .route("/api/insights/identity/report", get(report))
}

async fn catalog(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &headers, identity::SOURCE).await?;
    let status:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source',s.id,'status',coalesce(d.metadata->>'collection_status','Not collected'),'collected_at',d.source_completed_at,'metadata',d.metadata) FROM (VALUES('defender_identity_logons'),('defender_identity_queries')) s(id) LEFT JOIN source_documents d ON d.id=s.id")).fetch_all(&app.pool).await?;
    Ok(Json(
        json!({"sources":status,"columns":identity::COLUMNS,"summary_columns":SUMMARY_COLUMNS,"raw_payload":"AdditionalFields and unknown upstream fields are returned in detail pages",
        "views":["events","daily","destination","account","device","protocol","failure","query"],
        "datasets":["authentication","queries"],"scope":identity::NOTE,
        "ldap_only":"Matches observed LDAP protocol, LDAP logon type or destination ports 389/636/3268/3269; does not infer encryption, signing, packet counts or domain-controller status.",
        "domain_controller_scope":"Filter DestinationDeviceName using a verified DC inventory; names containing dc are not proof.",
        "counting":"Occurrences sums EventCount. UniqueAccounts counts distinct reported domain/name pairs; UniqueSourceDevices counts nonempty reported device names. Missing identities are counted separately. FailureRate is weighted failures / all represented authentication occurrences, including unknown actions in the denominator. Authentication and queries are separate datasets; never sum them as LDAP sessions."}),
    ))
}

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub dataset: String,
    pub destinations: Option<String>,
    pub from: String,
    pub to: String,
    #[serde(default)]
    pub ldap_only: bool,
    pub view: Option<String>,
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
}

async fn report(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<Request>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &headers, identity::SOURCE).await?;
    Ok(Json(data(&app.pool, q).await?))
}

pub async fn data(pool: &sqlx::PgPool, q: Request) -> ApiResult<Value> {
    let source = match q.dataset.as_str() {
        "authentication" => identity::SOURCE,
        "queries" => identity::QUERIES,
        _ => return Err(invalid("Choose authentication or queries.")),
    };
    let destinations: Vec<String> = match q.destinations.as_deref() {
        Some(s) => serde_json::from_str(s).map_err(|_| {
            invalid("Destinations must be a JSON list of verified exact host names.")
        })?,
        None => vec![],
    };
    if destinations.len() > 200
        || destinations
            .iter()
            .any(|s| s.trim().is_empty() || s.len() > 512)
    {
        return Err(invalid("Provide at most 200 exact destination host names."));
    }
    let destinations: Vec<String> = destinations
        .into_iter()
        .map(|s| s.trim().trim_end_matches('.').to_lowercase())
        .collect();
    let (from, to) = crate::insights::dates(&q.from, &q.to)?;
    let start = from.and_hms_opt(0, 0, 0).unwrap().and_utc();
    let end = (to + chrono::Duration::days(1))
        .and_hms_opt(0, 0, 0)
        .unwrap()
        .and_utc();
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(&filters, None, identity::COLUMNS)?;
    let view = q.view.as_deref().unwrap_or("events");
    let group = match view {
        "events" => None,
        "daily" => Some("to_char(event_time AT TIME ZONE 'UTC','YYYY-MM-DD')"),
        "destination" => Some("data->>'DestinationDeviceName'"),
        "account" => Some("jsonb_build_array(data->>'AccountDomain',data->>'AccountName')::text"),
        "device" => Some("jsonb_build_array(data->>'DeviceName',data->>'IPAddress')::text"),
        "protocol" => Some("data->>'Protocol'"),
        "failure" => Some("jsonb_build_array(data->>'FailureReason',data->>'ErrorText')::text"),
        "query" => {
            Some("jsonb_build_array(data->>'QueryType',data->>'QueryTarget',data->>'Query')::text")
        }
        _ => return Err(invalid("Unknown identity report view.")),
    };
    let schema = if group.is_some() {
        SUMMARY_COLUMNS
    } else {
        identity::COLUMNS
    };
    crate::table_query::columns(&json!([]), q.sort.as_deref(), schema)?;
    let page = q.page.unwrap_or(1);
    if !(1..=1_000_000).contains(&page) {
        return Err(invalid("Invalid report page."));
    }
    let size = crate::insights_reports::page_size(q.page_size)?;
    let predicate = crate::table_query::predicate("data", "$4");
    let order = crate::table_query::order("data", "$6", q.direction.as_deref());
    let filtered=format!("SELECT * FROM source_identity_events WHERE source_id=$1 AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id=$1) AND retired_at IS NULL AND event_time >= $2 AND event_time < $3 AND {predicate} AND (cardinality($9::text[])=0 OR lower(rtrim(data->>'DestinationDeviceName','.'))=ANY($9)) AND (NOT $5 OR lower(data->>'Protocol') IN ('ldap','ldaps') OR lower(data->>'LogonType') LIKE '%ldap%' OR data->>'DestinationPort' IN ('389','636','3268','3269'))");
    let rows = if let Some(group) = group {
        format!("SELECT jsonb_build_object('Group',{group},'PhysicalRows',count(*),'Occurrences',sum(event_count),'Successes',CASE WHEN $1='defender_identity_logons' THEN coalesce(sum(event_count) FILTER(WHERE data->>'ActionType'='LogonSuccess'),0) END,'Failures',CASE WHEN $1='defender_identity_logons' THEN coalesce(sum(event_count) FILTER(WHERE data->>'ActionType'='LogonFailed'),0) END,'FailureRate',CASE WHEN $1='defender_identity_logons' THEN round(100.0*coalesce(sum(event_count) FILTER(WHERE data->>'ActionType'='LogonFailed'),0)/nullif(sum(event_count),0),2) END,'UniqueAccounts',count(DISTINCT jsonb_build_array(lower(data->>'AccountDomain'),lower(data->>'AccountName'))) FILTER(WHERE nullif(btrim(data->>'AccountName'),'') IS NOT NULL),'UniqueSourceDevices',count(DISTINCT lower(data->>'DeviceName')) FILTER(WHERE nullif(btrim(data->>'DeviceName'),'') IS NOT NULL),'MissingAccountRows',count(*) FILTER(WHERE nullif(btrim(data->>'AccountName'),'') IS NULL),'MissingDeviceRows',count(*) FILTER(WHERE nullif(btrim(data->>'DeviceName'),'') IS NULL),'FirstSeen',min(event_time),'LastSeen',max(event_time)) data FROM filtered GROUP BY {group}")
    } else {
        "SELECT row_id,data FROM filtered".into()
    };
    let result_rows = if group.is_some() {
        "SELECT coalesce(jsonb_agg(p.data ORDER BY p.position),'[]'::jsonb) FROM paged p"
    } else {
        "SELECT coalesce(jsonb_agg(r.data ORDER BY p.position),'[]'::jsonb) FROM paged p JOIN source_current_records r ON r.row_id=p.row_id"
    };
    let tie = if group.is_some() {
        "data->>'Group'"
    } else {
        "row_id::text"
    };
    let sql=format!("WITH filtered AS MATERIALIZED ({filtered}), report AS MATERIALIZED ({rows}), paged AS MATERIALIZED (SELECT *,row_number() OVER (ORDER BY {order},{tie}) position FROM report ORDER BY {order},{tie} LIMIT $7 OFFSET $8) SELECT jsonb_build_object('total',(SELECT count(*) FROM report),'physical_rows',(SELECT count(*) FROM filtered),'occurrences',(SELECT sum(event_count) FROM filtered),'rows',({result_rows}))");
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let mut result: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(source)
        .bind(start)
        .bind(end)
        .bind(filters)
        .bind(q.ldap_only)
        .bind(q.sort.as_deref().unwrap_or(if group.is_some() {
            "Occurrences"
        } else {
            "Timestamp"
        }))
        .bind(size)
        .bind((page - 1) * size)
        .bind(&destinations)
        .fetch_one(&mut *tx)
        .await?;
    let status:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('status',metadata->>'collection_status','collected_at',source_completed_at,'last_run',metadata->'last_delta_run') FROM source_documents WHERE id=$1")).bind(source).fetch_optional(&mut *tx).await?;
    // At most one coverage record per requested UTC day, irrespective of how
    // frequently collection ran. Range union detects holes inside a day.
    let coverage:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("WITH spans AS MATERIALIZED (SELECT tstzrange((metadata->>'WindowStart')::timestamptz,(metadata->>'WindowEnd')::timestamptz,'[)') span FROM source_interval_index WHERE source_id=$1 AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id=$1) AND retired_at IS NULL AND (metadata->>'WindowEnd')::timestamptz>$2 AND (metadata->>'WindowStart')::timestamptz<$3) SELECT jsonb_build_object('date',to_char(g.day,'YYYY-MM-DD'),'complete',coalesce(range_agg(s.span) @> tstzrange(g.day AT TIME ZONE 'UTC',(g.day+interval '1 day') AT TIME ZONE 'UTC','[)'),false),'partitions',count(s.span)) FROM generate_series($2::timestamptz AT TIME ZONE 'UTC',($3::timestamptz AT TIME ZONE 'UTC')-interval '1 day',interval '1 day') g(day) LEFT JOIN spans s ON s.span && tstzrange(g.day AT TIME ZONE 'UTC',(g.day+interval '1 day') AT TIME ZONE 'UTC','[)') GROUP BY g.day ORDER BY g.day")).bind(source).bind(start).bind(end).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let complete = coverage.iter().all(|day| day["complete"] == true);
    let gaps: Vec<_> = coverage
        .iter()
        .filter(|day| day["complete"] != true)
        .map(|day| day["date"].clone())
        .collect();
    if result["occurrences"].is_null() && complete {
        result["occurrences"] = json!(0);
    }
    result["destinations"] = json!(destinations);
    result["destination_scope"] = json!(if destinations.is_empty() {
        "All observed destinations; DC status unverified"
    } else {
        "Exact caller-supplied destination list; caller must verify DC inventory"
    });
    result["source"] = json!(source);
    result["dataset"] = json!(q.dataset);
    result["view"] = json!(view);
    result["columns"] = json!(schema);
    result["page"] = json!(page);
    result["page_size"] = json!(size);
    result["has_more"] = json!(page * size < result["total"].as_i64().unwrap_or(0));
    result["from"] = json!(q.from);
    result["to"] = json!(q.to);
    result["timezone"] = json!("UTC");
    result["collection"] = status.unwrap_or(json!({"status":"Not collected"}));
    result["coverage"] = json!({"complete":complete,"incomplete_dates":gaps,"days":coverage});
    result["scope"] = json!(identity::NOTE);
    result["ldap_only"] = json!(q.ldap_only);
    Ok(result)
}
