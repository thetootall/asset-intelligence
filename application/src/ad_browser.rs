//! Indexed Classic AD pages. Full attributes are loaded only for one selected object.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, Row};
const GRID: &str = include_str!("ad_browser_grid.sql");
const ROW:&str="data||jsonb_build_object('cloud_match',cloud_match,'transition',CASE WHEN stage IS NULL THEN 'null'::jsonb ELSE jsonb_build_object('stage',stage) END)";
#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BrowserQuery {
    q: Option<String>,
    kind: Option<String>,
    service: Option<String>,
    matched: Option<String>,
    stage: Option<String>,
    dn: Option<String>,
    subtree: Option<bool>,
    sort: Option<String>,
    direction: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
    filters: Option<String>,
}
impl BrowserQuery {
    fn checked(&self) -> ApiResult<(Value, String, String)> {
        if !(1..=200).contains(&self.limit.unwrap_or(75))
            || !(0..=1_000_000).contains(&self.offset.unwrap_or(0))
            || [
                &self.q,
                &self.kind,
                &self.service,
                &self.matched,
                &self.stage,
                &self.dn,
            ]
            .iter()
            .any(|v| v.as_ref().is_some_and(|s| s.len() > 2048))
        {
            return Err(invalid(
                "Select 1–200 AD objects per page and valid filters.",
            ));
        }
        let filters = crate::table_query::parse(self.filters.as_deref())?;
        crate::table_query::columns(
            &filters,
            self.sort.as_deref(),
            &["name", "kind", "upn", "enabled", "match", "stage"],
        )?;
        let mut params = serde_json::to_value(self).map_err(|_| invalid("Invalid AD query."))?;
        params["filters"] = filters;
        let fields="jsonb_build_object('name',name,'kind',kind,'upn',upn,'enabled',enabled,'match',match,'stage',stage)";
        let predicate = crate::table_query::predicate(fields, "($4->'filters')");
        let sort = match self.sort.as_deref().unwrap_or("name") {
            "kind" => "kind",
            "upn" => "upn",
            "enabled" => "enabled::text",
            "match" => "match",
            "stage" => "stage",
            _ => "name",
        };
        let order = crate::table_query::scalar_order(sort, self.direction.as_deref());
        Ok((params, predicate, order))
    }
}
struct Source {
    storage: String,
    index_tenant: String,
    tenant: String,
    metadata: Value,
    sources: Vec<Value>,
}
async fn source(c: &mut PgConnection) -> ApiResult<Source> {
    let row=sqlx::query(&crate::tenants::sql("SELECT metadata,imported_at,sha256,'platform' AS storage FROM platform_ad_snapshot WHERE singleton UNION ALL SELECT metadata,imported_at,sha256,'source' FROM source_documents WHERE id='onprem_ad' AND NOT EXISTS(SELECT 1 FROM platform_ad_snapshot WHERE singleton) LIMIT 1")).fetch_optional(&mut *c).await?;
    let Some(r) = row else {
        return Ok(Source {
            storage: "none".into(),
            index_tenant: String::new(),
            tenant: String::new(),
            metadata: Value::Null,
            sources: vec![],
        });
    };
    let mut metadata: Value = r.get("metadata");
    let tenant = metadata["tenant_id"].as_str().unwrap_or("").to_lowercase();
    let storage: String = r.get("storage");
    metadata["imported_at"] = json!(r.get::<chrono::DateTime<chrono::Utc>, _>("imported_at"));
    metadata["sha256"] = json!(r.get::<String, _>("sha256"));
    metadata["storage"] = json!(if storage == "platform" {
        "Platform AD initial snapshot"
    } else {
        "Previously ingested AD evidence"
    });
    let sources=sqlx::query(&crate::tenants::sql("SELECT id,metadata,source_completed_at,imported_at FROM source_documents WHERE id IN ('users','groups') AND lower(metadata->>'tenant_id')=$1")).bind(&tenant).fetch_all(c).await?.iter().map(|r|json!({"id":r.get::<String,_>("id"),"observed_at":r.get::<Option<String>,_>("source_completed_at"),"imported_at":r.get::<chrono::DateTime<chrono::Utc>,_>("imported_at"),"collection_status":r.get::<Value,_>("metadata")["collection_status"]})).collect();
    Ok(Source {
        index_tenant: if storage == "platform" {
            String::new()
        } else {
            tenant.clone()
        },
        storage,
        tenant,
        metadata,
        sources,
    })
}
async fn transaction(app: &App) -> ApiResult<sqlx::Transaction<'static, sqlx::Postgres>> {
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT set_config('jit','off',true),set_config('statement_timeout','10000ms',true)",
    ))
    .execute(&mut *tx)
    .await?;
    Ok(tx)
}
macro_rules! bound {
    ($sql:expr,$s:expr,$q:expr) => {
        sqlx::query(&crate::tenants::sql($sql))
            .bind(&$s.storage)
            .bind(&$s.index_tenant)
            .bind(&$s.tenant)
            .bind($q)
    };
}
pub async fn bootstrap(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<BrowserQuery>,
) -> ApiResult<Json<Value>> {
    let user = crate::permissions::require(&app, &headers, "ad.read").await?;
    let (params, predicate, order) = q.checked()?;
    let mut tx = transaction(&app).await?;
    let s = source(&mut tx).await?;
    let rows=bound!(&format!("{GRID} SELECT {ROW} AS data FROM filtered WHERE {predicate} ORDER BY {order},object_id LIMIT $5 OFFSET $6"),s,&params).bind(q.limit.unwrap_or(75)).bind(q.offset.unwrap_or(0)).fetch_all(&mut *tx).await?;
    let stats=bound!(&format!("{GRID} SELECT (SELECT count(*) FROM filtered WHERE {predicate}) AS total,(SELECT coalesce(jsonb_object_agg(kind,n),'{{}}') FROM(SELECT kind,count(*) n FROM grid GROUP BY kind) c) || jsonb_build_object('service_confirmed',count(*) FILTER(WHERE kind='user' AND data#>>'{{service_account,status}}'='confirmed'),'service_candidate',count(*) FILTER(WHERE kind='user' AND data#>>'{{service_account,status}}'='candidate')) AS counts,(SELECT coalesce(jsonb_object_agg(stage,n),'{{}}') FROM(SELECT stage,count(*) n FROM grid WHERE kind='user' AND stage IS NOT NULL GROUP BY stage)c) AS stages FROM grid"),s,&params).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"user":user,"snapshot":s.metadata,"cloud_sources":s.sources,"records":rows.iter().map(|r|r.get::<Value,_>("data")).collect::<Vec<_>>(),"total":stats.get::<i64,_>("total"),"counts":stats.get::<Value,_>("counts"),"stages":stats.get::<Value,_>("stages"),"paged":true,"offset":q.offset.unwrap_or(0),"limit":q.limit.unwrap_or(75),"permissions":crate::permissions::effective(&app,&headers).await?["permissions"],"read_only":app.read_only}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ObjectQuery {
    id: Option<String>,
    dn: Option<String>,
}
pub async fn object(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<ObjectQuery>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "ad.read").await?;
    if q.id.is_none() == q.dn.is_none()
        || [&q.id, &q.dn]
            .iter()
            .any(|v| v.as_ref().is_some_and(|s| s.is_empty() || s.len() > 2048))
    {
        return Err(invalid("Select one AD object ID or distinguished name."));
    }
    let mut tx = transaction(&app).await?;
    let s = source(&mut tx).await?;
    let params = json!({"id":q.id,"dn_lookup":q.dn});
    let rows = bound!(
        &format!("{GRID} SELECT record_key,data,cloud_match,supplement FROM filtered LIMIT 2"),
        s,
        &params
    )
    .fetch_all(&mut *tx)
    .await?;
    if rows.len() > 1 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "AD identity is ambiguous in this snapshot.".into(),
        ));
    }
    let Some(selected) = rows.first() else {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "AD object not found in this snapshot.".into(),
        ));
    };
    let key: String = selected.get("record_key");
    let mut record: Value = if s.storage == "platform" {
        sqlx::query_scalar(&crate::tenants::sql(
            "SELECT data-'members'-'primary_group_members'-'member_of' FROM platform_ad_records WHERE collection='Records' AND object_id=$1",
        ))
        .bind(&key)
        .fetch_one(&mut *tx)
        .await?
    } else {
        sqlx::query_scalar(&crate::tenants::sql("SELECT data-'members'-'primary_group_members'-'member_of' FROM source_current_records WHERE row_id=$1::text::bigint AND source_id='onprem_ad' AND collection='Records' AND tenant_id=$2")).bind(&key).bind(&s.tenant).fetch_one(&mut *tx).await?
    };
    let memberships=sqlx::query(&crate::tenants::sql("SELECT a.object_id,a.data->>'name' AS name,a.data->>'dn' AS dn,bool_or(m.relation='direct') AS direct,bool_or(m.relation='primary') AS primary FROM ad_membership_refs m JOIN ad_browser_records a ON a.storage=m.storage AND a.record_key=m.record_key WHERE m.storage=$1 AND m.tenant_id=$2 AND m.member_dn=lower($3) AND m.relation IN ('direct','primary') GROUP BY a.object_id,a.data->>'name',a.data->>'dn' ORDER BY lower(a.data->>'name'),a.object_id LIMIT 201")).bind(&s.storage).bind(&s.index_tenant).bind(record["dn"].as_str().unwrap_or("")).fetch_all(&mut *tx).await?;
    tx.commit().await?;
    let mut matched: Value = selected.get("cloud_match");
    let supplemental: Option<Value> = selected.get("supplement");
    let authority = crate::authority::Observations::load_scoped(
        &app.pool,
        &s.tenant,
        matched["entra_object_id"].as_str().unwrap_or(""),
    )
    .await?;
    let observations = authority.project(
        record["kind"].as_str().unwrap_or(""),
        matched["entra_object_id"].as_str().unwrap_or(""),
        &matched["cloud"]["is_cloud_managed"],
        supplemental.as_ref(),
    );
    let mut effective = supplemental.unwrap_or_else(|| json!({}));
    effective["is_cloud_managed"] = observations["identity"]["value"].clone();
    effective["is_exchange_cloud_managed"] = observations["exchange"]["value"].clone();
    if !observations["exchange"]["mailbox_in_cloud"].is_null() {
        effective["mailbox_in_cloud"] = observations["exchange"]["mailbox_in_cloud"].clone();
    }
    if matched["cloud"].is_object() {
        matched["cloud"]["is_cloud_managed"] = observations["identity"]["value"].clone();
    }
    let profile: Value = selected.get("data");
    record["member_count"] = profile["member_count"].clone();
    record["primary_member_count"] = profile["primary_member_count"].clone();
    record["authority_observations"] = observations;
    record["transition"] = if matches!(record["kind"].as_str(), Some("user" | "group")) {
        crate::ad::transition(&matched, Some(&effective))
    } else {
        Value::Null
    };
    record["cloud_match"] = matched;
    let more = memberships.len() > 200;
    let memberships:Vec<Value>=memberships.iter().take(200).map(|r|json!({"id":r.get::<String,_>("object_id"),"name":r.get::<Option<String>,_>("name"),"dn":r.get::<Option<String>,_>("dn"),"direct":r.get::<bool,_>("direct"),"primary":r.get::<bool,_>("primary")})).collect();
    Ok(Json(
        json!({"record":record,"memberships":memberships,"memberships_has_more":more,"snapshot":s.metadata,"cloud_sources":s.sources}),
    ))
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct ContainerQuery {
    parent: Option<String>,
    offset: Option<i64>,
}
pub async fn containers(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<ContainerQuery>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "ad.read").await?;
    if q.parent.as_ref().is_some_and(|s| s.len() > 2048)
        || !(0..=1_000_000).contains(&q.offset.unwrap_or(0))
    {
        return Err(invalid("Invalid AD container page."));
    }
    let mut tx = transaction(&app).await?;
    let s = source(&mut tx).await?;
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT a.data||jsonb_build_object('has_children',EXISTS(SELECT 1 FROM ad_browser_records c WHERE c.storage=a.storage AND c.tenant_id=a.tenant_id AND lower(c.data->>'parent_dn')=lower(a.data->>'dn') AND c.data->>'kind' IN ('ou','container'))) FROM ad_browser_records a WHERE storage=$1 AND tenant_id=$2 AND lower(data->>'parent_dn')=lower($3) AND data->>'kind' IN ('ou','container') ORDER BY lower(data->>'name'),object_id LIMIT 201 OFFSET $4")).bind(&s.storage).bind(&s.index_tenant).bind(q.parent.unwrap_or_default()).bind(q.offset.unwrap_or(0)).fetch_all(&mut *tx).await?;
    let more = rows.len() > 200;
    tx.commit().await?;
    Ok(Json(
        json!({"records":rows.into_iter().take(200).collect::<Vec<_>>(),"has_more":more,"offset":q.offset.unwrap_or(0),"limit":200}),
    ))
}
pub async fn export(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<BrowserQuery>,
) -> ApiResult<Response> {
    crate::permissions::require(&app, &headers, "ad.export").await?;
    let (params, predicate, order) = q.checked()?;
    let mut tx = transaction(&app).await?;
    let s = source(&mut tx).await?;
    bound!(&format!("DECLARE ad_export NO SCROLL CURSOR FOR {GRID} SELECT {ROW} AS data FROM filtered WHERE {predicate} ORDER BY {order},object_id"),s,&params).execute(&mut *tx).await?;
    let stream=futures_util::stream::try_unfold((tx,Some(String::from("Name,Type,AD objectGUID,Distinguished name,UPN,Enabled,Entra object ID,Match status,Direct members,Primary group members,Observed at\r\n"))),move|(mut tx,heading)|async move{
  if let Some(h)=heading{return Ok::<_,std::io::Error>(Some((h,(tx,None))))}
  let rows=sqlx::query(&crate::tenants::sql("FETCH FORWARD 200 FROM ad_export")).fetch_all(&mut *tx).await.map_err(std::io::Error::other)?;
  if rows.is_empty(){tx.rollback().await.map_err(std::io::Error::other)?;return Ok(None)}
  let mut csv=String::new();for row in rows{let r:Value=row.get("data");csv.push_str(&[&r["name"],&r["kind"],&r["object_guid"],&r["dn"],&r["upn"],&r["enabled"],&r["cloud_match"]["entra_object_id"],&r["cloud_match"]["status"],&r["member_count"],&r["primary_member_count"],&r["observed_at"]].into_iter().map(crate::csv_cell).collect::<Vec<_>>().join(","));csv.push_str("\r\n");}Ok(Some((csv,(tx,None))))
 });
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=classic-ad.csv",
            ),
        ],
        Body::from_stream(stream),
    )
        .into_response())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MemberQuery {
    id: String,
    relation: String,
    offset: Option<i64>,
    limit: Option<i64>,
    q: Option<String>,
}
pub async fn members(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<MemberQuery>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "ad.read").await?;
    if q.id.is_empty()
        || q.id.len() > 2048
        || ![
            "direct",
            "primary",
            "member_of",
            "parent_direct",
            "parent_primary",
        ]
        .contains(&q.relation.as_str())
        || !(1..=200).contains(&q.limit.unwrap_or(50))
        || !(0..=1_000_000).contains(&q.offset.unwrap_or(0))
        || q.q.as_ref().is_some_and(|s| s.len() > 1000)
    {
        return Err(invalid("Invalid AD membership page."));
    }
    let mut tx = transaction(&app).await?;
    let s = source(&mut tx).await?;
    let cte="WITH selected AS(SELECT * FROM ad_browser_records WHERE storage=$1 AND tenant_id=$2 AND object_id=$3),refs AS(SELECT m.member_dn AS dn FROM selected a JOIN ad_membership_refs m ON m.storage=a.storage AND m.record_key=a.record_key WHERE m.relation=$4 UNION SELECT g.data->>'dn' AS dn FROM selected a JOIN ad_membership_refs m ON m.storage=a.storage AND m.tenant_id=a.tenant_id AND m.member_dn=lower(a.data->>'dn') JOIN ad_browser_records g ON g.storage=m.storage AND g.record_key=m.record_key WHERE $4='parent_'||m.relation),resolved AS(SELECT r.dn,a.object_id AS id,a.data->>'name' AS name FROM refs r LEFT JOIN ad_browser_records a ON a.storage=$1 AND a.tenant_id=$2 AND lower(a.data->>'dn')=lower(r.dn) WHERE $5='' OR strpos(lower(concat_ws(' ',r.dn,a.data->>'name')),lower($5))>0)";
    let rows=sqlx::query(&crate::tenants::sql(&format!("{cte} SELECT dn,id,name,count(*) OVER() AS total FROM resolved ORDER BY lower(coalesce(name,dn)),dn LIMIT $6 OFFSET $7"))).bind(&s.storage).bind(&s.index_tenant).bind(&q.id).bind(&q.relation).bind(q.q.as_deref().unwrap_or("")).bind(q.limit.unwrap_or(50)).bind(q.offset.unwrap_or(0)).fetch_all(&mut *tx).await?;
    let total = if let Some(r) = rows.first() {
        r.get::<i64, _>("total")
    } else {
        sqlx::query_scalar(&crate::tenants::sql(&format!(
            "{cte} SELECT count(*) FROM resolved"
        )))
        .bind(&s.storage)
        .bind(&s.index_tenant)
        .bind(&q.id)
        .bind(&q.relation)
        .bind(q.q.as_deref().unwrap_or(""))
        .fetch_one(&mut *tx)
        .await?
    };
    tx.commit().await?;
    Ok(Json(
        json!({"records":rows.iter().map(|r|json!({"dn":r.get::<String,_>("dn"),"id":r.get::<Option<String>,_>("id"),"name":r.get::<Option<String>,_>("name")})).collect::<Vec<_>>(),"total":total,"offset":q.offset.unwrap_or(0),"limit":q.limit.unwrap_or(50)}),
    ))
}
