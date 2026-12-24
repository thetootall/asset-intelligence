//! One versioned Jamf connection per workspace; credentials remain in Key Vault.
use crate::{invalid, ApiError, ApiResult, App};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/service/api/jamf", get(status).put(save))
        .route("/service/api/jamf/check", post(check))
        .route("/api/jamf/devices", get(devices))
        .route("/api/jamf/devices/:id", get(device))
}
pub async fn configuration(pool: &sqlx::PgPool) -> Result<(crate::jamf::Config, i64)> {
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT config,version FROM jamf_configuration WHERE id",
    ))
    .fetch_optional(pool)
    .await?
    .context("Jamf is not configured in this workspace")?;
    let config: crate::jamf::Config = serde_json::from_value(row.get("config"))?;
    config.validate()?;
    Ok((config, row.get("version")))
}
pub async fn enabled(pool: &sqlx::PgPool) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce((SELECT (config->>'enabled')::boolean FROM jamf_configuration WHERE id),false) AND coalesce((SELECT enabled FROM source_connections WHERE id='jamf_devices'),false)")).fetch_one(pool).await
}
async fn workspace_directory(pool: &sqlx::PgPool) -> Result<String, sqlx::Error> {
    if let Some(tenant) = crate::tenants::current() {
        return Ok(tenant.directory);
    }
    let directory: Option<String> = sqlx::query_scalar::<_, Option<String>>(&crate::tenants::sql(
        "SELECT metadata->>'tenant_id' FROM source_documents WHERE id='users'",
    ))
    .fetch_optional(pool)
    .await?
    .flatten();
    Ok(directory.unwrap_or_else(|| std::env::var("AZURE_TENANT_ID").unwrap_or_default()))
}
async fn status(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "collection.read").await?;
    expire_check(&app.pool).await?;
    let row:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('config',config,'version',version,'check',last_check) FROM jamf_configuration WHERE id")).fetch_optional(&app.pool).await?;
    Ok(Json(
        json!({"connection":row,"directory_id":workspace_directory(&app.pool).await?,"suggested_origin":"https://datasite.jamfcloud.com","profile":crate::jamf::PROFILE,"sections":crate::jamf::SECTIONS,"can_edit":crate::permissions::effective(&app,&headers).await?["permissions"].as_array().is_some_and(|p|p.iter().any(|p|p=="collection.sources.edit")) && !app.read_only}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    version: i64,
    config: crate::jamf::Config,
}
async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Json(change): Json<Save>,
) -> ApiResult<Json<Value>> {
    let user = crate::permissions::write(&app, &headers, "collection.sources.edit").await?;
    change
        .config
        .validate()
        .map_err(|e| invalid(&e.to_string()))?;
    if change.version < 0 {
        return Err(invalid("Invalid connection version"));
    }
    let directory = workspace_directory(&app.pool).await?;
    if uuid::Uuid::parse_str(&directory).ok() != Some(change.config.tenant_id) {
        return Err(invalid(
            "Jamf directory must match the selected workspace directory",
        ));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key("configuration", "jamf"))
    .execute(&mut *tx)
    .await?;
    let old = sqlx::query(&crate::tenants::sql(
        "SELECT config,version FROM jamf_configuration WHERE id FOR UPDATE",
    ))
    .fetch_optional(&mut *tx)
    .await?;
    if old.as_ref().map_or(0, |r| r.get::<i64, _>("version")) != change.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Jamf configuration changed. Refresh before saving.".into(),
        ));
    }
    if let Some(old) = &old {
        let c: Value = old.get("config");
        if c["connection_id"] != json!(change.config.connection_id) {
            return Err(invalid("The Jamf connection identity is immutable; only one instance per workspace is supported"));
        }
    }
    let active: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM collection.runs WHERE sources ? 'jamf_devices' AND status IN ('Queued','Running','Failed') AND NOT collector_scopes ? 'jamf_devices')",
    ))
    .fetch_one(&mut *tx)
    .await?;
    if active {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "A legacy Jamf run has no configuration snapshot. Complete that run before changing its configuration."
                .into(),
        ));
    }
    let version:i64=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO jamf_configuration(id,config,version,updated_by) VALUES(true,$1,1,$2) ON CONFLICT(id) DO UPDATE SET config=EXCLUDED.config,version=jamf_configuration.version+1,updated_by=EXCLUDED.updated_by,last_check=NULL RETURNING version")).bind(json!(change.config)).bind(&user.name).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,enabled,freshness_hours) VALUES('jamf_devices','Jamf computers','jamf_devices',$1,$2) ON CONFLICT(id) DO UPDATE SET enabled=EXCLUDED.enabled,freshness_hours=EXCLUDED.freshness_hours,version=source_connections.version+1")).bind(change.config.enabled).bind(i64::from(change.config.freshness_hours)).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('source-setup','jamf_devices',$1,'Configure Jamf',$2,$3)")).bind(&user.name).bind(old.map(|r|r.get::<Value,_>("config"))).bind(json!(change.config)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"saved":true,"version":version})))
}
async fn check(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::write(&app, &headers, "collection.sources.edit").await?;
    let (result, _) = queue_check(&app.pool)
        .await
        .map_err(crate::ingestion_setup::error)?;
    Ok(Json(result))
}
/// Only the collector service dispatcher launches Jobs. Web/MCP merely persist
/// requests; neither needs Kubernetes or Key Vault credentials.
pub async fn dispatch_check(pool: &sqlx::PgPool) -> Result<()> {
    expire_check(pool).await?;
    let mut lock = pool.begin().await?;
    let acquired: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key(
        "dispatch",
        "jamf-validation",
    ))
    .fetch_one(&mut *lock)
    .await?;
    if !acquired {
        return Ok(());
    }
    let result: Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT last_check FROM jamf_configuration WHERE id AND last_check->>'status'='Queued' AND NOT (last_check ? 'dispatched_at')")).fetch_optional(pool).await?;
    let Some(result) = result else {
        return Ok(());
    };
    let id = uuid::Uuid::parse_str(
        result["id"]
            .as_str()
            .context("Missing Jamf validation ID")?,
    )?;
    let version = result["version"]
        .as_i64()
        .context("Missing Jamf validation version")?;
    let tenant = crate::tenants::current();
    match crate::delta_job::launch_command(
        id,
        vec!["jamf-check".into(), "--id".into(), id.to_string()],
        tenant.as_ref().map(|t| t.code.as_str()),
    )
    .await
    {
        Ok(()) => {
            sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET last_check=last_check || jsonb_build_object('dispatched_at',now()) WHERE id AND version=$1 AND last_check->>'id'=$2")).bind(version).bind(id.to_string()).execute(pool).await?;
        }
        Err(error) => {
            finish_check(pool,id,version,json!({"status":"Failed","message":"Jamf validation worker could not start. Retry validation."})).await?;
            return Err(error.context("Jamf validation worker launch"));
        }
    }
    lock.commit().await?;
    Ok(())
}
// One bounded readiness result per connection, fenced by configuration version and
// request identity. No inventory is published by validation.
async fn expire_check(pool: &sqlx::PgPool) -> Result<(), sqlx::Error> {
    sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET last_check=last_check || jsonb_build_object('status','Failed','message','Validation worker did not complete within five minutes. Retry validation.','completed_at',now()) WHERE id AND last_check->>'status' IN ('Queued','Running') AND (last_check->>'queued_at')::timestamptz < now()-interval '5 minutes'")) .execute(pool).await?;
    Ok(())
}
pub(crate) async fn queue_check(pool: &sqlx::PgPool) -> Result<(Value, bool)> {
    expire_check(pool).await?;
    let mut tx = pool.begin().await?;
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT config,version,last_check FROM jamf_configuration WHERE id FOR UPDATE",
    ))
    .fetch_optional(&mut *tx)
    .await?
    .context("Jamf is not configured in this workspace")?;
    let config: crate::jamf::Config = serde_json::from_value(row.get("config"))?;
    config.validate()?;
    let previous: Option<Value> = row.get("last_check");
    if let Some(result) =
        previous.filter(|r| matches!(r["status"].as_str(), Some("Queued" | "Running")))
    {
        return Ok((result, false));
    }
    let result = json!({"id":uuid::Uuid::new_v4(),"version":row.get::<i64,_>("version"),"status":"Queued","queued_at":chrono::Utc::now()});
    sqlx::query(&crate::tenants::sql(
        "UPDATE jamf_configuration SET last_check=$1 WHERE id",
    ))
    .bind(&result)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok((result, true))
}
pub(crate) async fn finish_check(
    pool: &sqlx::PgPool,
    id: uuid::Uuid,
    version: i64,
    result: Value,
) -> Result<bool, sqlx::Error> {
    Ok(sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET last_check=last_check || $3 || jsonb_build_object('completed_at',now()) WHERE id AND version=$1 AND last_check->>'id'=$2 AND last_check->>'status' IN ('Queued','Running')")) .bind(version).bind(id.to_string()).bind(result).execute(pool).await?.rows_affected()==1)
}
pub async fn run_check(pool: &sqlx::PgPool, id: uuid::Uuid) -> Result<()> {
    expire_check(pool).await?;
    let row = sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET last_check=last_check || jsonb_build_object('status','Running','started_at',now()) WHERE id AND last_check->>'id'=$1 AND last_check->>'status'='Queued' RETURNING config,version")).bind(id.to_string()).fetch_optional(pool).await?.context("Jamf validation is missing, superseded or already claimed")?;
    let version: i64 = row.get("version");
    let outcome: Result<Value> = async {
        let config = serde_json::from_value(row.get("config"))?;
        tokio::time::timeout(std::time::Duration::from_secs(240), async {
            crate::jamf::Client::new(pool, config).await?.check().await
        })
        .await
        .context("Jamf validation exceeded four minutes; retry validation")?
    }
    .await;
    let result = match &outcome {
        Ok(value) => value.clone(),
        Err(error) => json!({"status":"Failed","message":error.to_string()}),
    };
    ensure!(
        finish_check(pool, id, version, result).await?,
        "Jamf validation was superseded; its result was not applied"
    );
    outcome.map(|_| ())
}
#[derive(Default, Deserialize)]
pub struct Search {
    #[serde(default)]
    pub offset: i64,
    #[serde(default)]
    pub limit: Option<i64>,
    #[serde(default)]
    pub search: String,
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub matched: Option<bool>,
    pub managed: Option<bool>,
}
async fn devices(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<Search>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "evidence.read").await?;
    if q.offset < 0 || q.offset > 1_000_000 || q.search.len() > 256 {
        return Err(invalid("Invalid Jamf page or search"));
    }
    let limit = q.limit.unwrap_or(50).clamp(1, 250);
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "DeviceName",
            "Model",
            "SerialNumber",
            "OsVersion",
            "Managed",
            "FileVaultStatus",
            "BatteryHealth",
            "EntraDeviceMatch",
            "InventoryReportDate",
            "software_count",
            "PhysicalMemoryInBytes",
            "FreeStorageSpaceInBytes",
            "BatteryChargePercent",
            "ReadinessStatus",
        ],
    )?;
    let rules: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT config->'readiness' FROM jamf_configuration WHERE id",
    ))
    .fetch_optional(&app.pool)
    .await?
    .unwrap_or(json!({}));
    let needs_policy = filters
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["column"] == "ReadinessStatus")
        || q.sort.as_deref() == Some("ReadinessStatus");
    let predicate = crate::table_query::predicate(
        "(data || jsonb_build_object('software_count',software_count))",
        "$6",
    );
    let order = if q
        .sort
        .as_deref()
        .is_none_or(|s| s.is_empty() || s == "DeviceName")
    {
        format!(
            "sort_name {} NULLS LAST",
            if q.direction.as_deref() == Some("desc") {
                "DESC"
            } else {
                "ASC"
            }
        )
    } else {
        crate::table_query::order(
            "(data || jsonb_build_object('software_count',software_count))",
            "$7",
            q.direction.as_deref(),
        )
    };
    let scope="($1='' OR strpos(lower(data->>'DeviceName'),lower($1))>0 OR strpos(lower(data->>'SerialNumber'),lower($1))>0) AND ($2::boolean IS NULL OR (data->>'EntraObjectId' IS NOT NULL)=$2) AND ($3::boolean IS NULL OR (data->>'Managed')::boolean=$3) AND ($7::text IS NULL OR true)";
    // Required app lookups use the dedicated inventory/bundle index and only
    // configured bundles, never raw software history or every fleet application.
    let policy="CROSS JOIN LATERAL (SELECT public.jamf_readiness(p.data,$8,coalesce((SELECT jsonb_agg(a) FROM (SELECT DISTINCT jsonb_build_object('bundleId',e.data->'bundle_id','version',e.data->'version') a FROM source_entity_profiles e WHERE e.source_id='jamf_devices' AND e.collection='SoftwareInstallations' AND e.retired_at IS NULL AND e.data->>'inventory_id'=p.object_id AND e.data->>'bundle_id' IN (SELECT jsonb_object_keys(coalesce($8::jsonb->'applications','{}')))) apps),'[]'),$9) result) readiness";
    let base="SELECT data,software_count,object_id,lower(data->>'DeviceName') sort_name FROM source_device_profiles WHERE source_id='jamf_devices' AND collection='Resources' AND retired_at IS NULL";
    let sql = if needs_policy {
        format!("WITH profiles AS NOT MATERIALIZED ({base}), evaluated AS NOT MATERIALIZED (SELECT p.data||jsonb_build_object('ReadinessStatus',result->'status','Readiness',result) data,software_count,object_id,sort_name FROM profiles p {policy}) SELECT data||jsonb_build_object('software_count',software_count) FROM evaluated WHERE {scope} AND {predicate} ORDER BY {order},object_id OFFSET $4 LIMIT $5")
    } else {
        format!("WITH profiles AS NOT MATERIALIZED ({base}), page AS MATERIALIZED (SELECT * FROM profiles WHERE {scope} AND {predicate} ORDER BY {order},object_id OFFSET $4 LIMIT $5) SELECT p.data||jsonb_build_object('software_count',software_count,'ReadinessStatus',result->'status','Readiness',result) FROM page p {policy} ORDER BY {order},object_id")
    };
    let rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(&q.search)
        .bind(q.matched)
        .bind(q.managed)
        .bind(q.offset)
        .bind(limit + 1)
        .bind(filters)
        .bind(q.sort)
        .bind(rules)
        .bind(chrono::Utc::now())
        .fetch_all(&app.pool)
        .await?;
    let more = rows.len() > limit as usize;
    Ok(Json(
        json!({"items":rows.into_iter().take(limit as usize).collect::<Vec<_>>(),"has_more":more,"next_offset":if more{Some(q.offset+limit)}else{None},"source":"jamf_devices"}),
    ))
}
async fn device(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "evidence.read").await?;
    crate::device_inventory::valid_id(crate::jamf::SOURCE, &id)
        .map_err(|e| invalid(&e.to_string()))?;
    let data:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='jamf_devices' AND collection='Resources' AND object_id=$1 LIMIT 1")).bind(&id).fetch_optional(&app.pool).await?;
    let data = data.ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "Jamf computer not found in this workspace.".into(),
        )
    })?;
    let (config, _) = configuration(&app.pool)
        .await
        .map_err(crate::ingestion_setup::error)?;
    Ok(Json(
        json!({"record":data,"readiness":config.readiness.evaluate(&data,chrono::Utc::now())}),
    ))
}
pub async fn freeze(
    pool: &sqlx::PgPool,
    run: uuid::Uuid,
    config: &crate::jamf::Config,
) -> Result<()> {
    let fingerprint = config.fingerprint();
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO jamf_run_state(run_id,fingerprint) VALUES($1,$2) ON CONFLICT DO NOTHING",
    ))
    .bind(run)
    .bind(&fingerprint)
    .execute(pool)
    .await?;
    let saved: String = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT fingerprint FROM jamf_run_state WHERE run_id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    ensure!(saved==fingerprint,"Jamf configuration changed; start a new plan. Accepted evidence and previous checkpoints remain retained");
    Ok(())
}
