//! Root Administrator scheduler configuration, optimistic saves and audit.
use crate::{job_scheduler as scheduler, ApiError, ApiResult, App};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

async fn authorize(app: &App, headers: &HeaderMap, write: bool) -> ApiResult<String> {
    if crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Scheduler administration belongs to DSUS.".into(),
        ));
    }
    let user = crate::permissions::require(app, headers, "permissions.manage").await?;
    if user.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Scheduler administration requires a platform administrator in DSUS.".into(),
        ));
    }
    if write {
        crate::permissions::verify_write(app, headers)?;
    }
    Ok(user.name)
}
fn invalid(error: impl std::fmt::Display) -> ApiError {
    ApiError(StatusCode::BAD_REQUEST, error.to_string())
}
fn require_collector(saved: &Value) -> ApiResult<()> {
    if saved["deployment_enabled"].is_null() {
        return Err(ApiError(StatusCode::SERVICE_UNAVAILABLE,"The updated collector scheduler has not checked in yet. Wait for the collector rollout before changing schedules.".into()));
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    version: i64,
    reason: String,
    configuration: scheduler::Configuration,
}
async fn lock(connection: &mut sqlx::PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(scheduler::LOCK)
    .execute(connection)
    .await?;
    Ok(())
}
async fn snapshot(app: &App) -> ApiResult<Value> {
    let mut tx = app.pool.begin().await?;
    lock(&mut tx).await?;
    scheduler::initialize(&mut tx).await.map_err(invalid)?;
    let mut saved = scheduler::current(&mut tx).await?;
    tx.commit().await?;
    saved["effective_enabled"] =
        json!(saved["deployment_enabled"] == true && saved["configuration"]["enabled"] == true);
    saved["commands"] = json!([{"name":"collector.run","description":"Collect configured sources using frozen profiles and existing source ownership, dependencies, windows and resume policy."}]);
    saved["status"] = crate::nightly_collection::status(&app.pool).await?;
    saved["health"] = health(&app.pool).await?;
    saved["history"] = json!(sqlx::query_scalar::<_,Value>(&crate::tenants::sql("SELECT jsonb_build_object('at',at,'actor',actor,'action',action,'version',after_data->'version','reason',after_data->'reason') FROM audit WHERE entity_id='DSUS' AND entity_type='scheduler' ORDER BY at DESC LIMIT 20"))
        .fetch_all(&app.pool).await?);
    Ok(saved)
}
async fn health(pool: &sqlx::PgPool) -> Result<Value, sqlx::Error> {
    // Bounded run history and per-source checkpoint metadata; no evidence scans.
    let runs: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("WITH recent AS MATERIALIZED (SELECT id,status,stage,source_id,message,updated_at,created_at,processed,total FROM collection.runs ORDER BY created_at DESC LIMIT 30) SELECT to_jsonb(r)||jsonb_build_object('recovery_attempts',(SELECT count(*) FROM collection.events e WHERE e.run_id=r.id AND e.stage='Recovery')) FROM recent r WHERE status IN ('Failed','Queued','Running') ORDER BY created_at DESC"))
        .fetch_all(pool).await?;
    let sources: Vec<String> = crate::collection_contract::contracts()
        .iter()
        .filter_map(|c| c["id"].as_str().map(str::to_owned))
        .chain(["svr".into(), "sdhc_guests".into()])
        .collect();
    let checkpoints: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source_id',s.id,'last_success',c.committed_at,'freshness_hours',s.freshness_hours,'stale',c.committed_at IS NULL OR c.committed_at<now()-make_interval(hours=>s.freshness_hours::int)) FROM source_connections s LEFT JOIN collection.checkpoints c ON c.source_id=s.id WHERE s.enabled AND s.id=ANY($1) ORDER BY s.id LIMIT 100"))
        .bind(sources).fetch_all(pool).await?;
    let heartbeat_stale: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT checked_at IS NULL OR checked_at<now()-interval '2 minutes' FROM collection.nightly_settings WHERE id"))
        .fetch_one(pool).await?;
    Ok(
        json!({"heartbeat_stale":heartbeat_stale,"runs":runs,"checkpoints":checkpoints,
        "note":"Recent 30 runs; enabled collector sources. Failed runs retain ownership and evidence. Recovery limit: 3 automatic attempts."}),
    )
}
async fn get_configuration(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false).await?;
    Ok(Json(snapshot(&app).await?))
}
async fn validate(app: &App, change: &Change) -> ApiResult<Value> {
    if change.version < 1 || change.reason.trim().is_empty() || change.reason.len() > 2000 {
        return Err(invalid(
            "A current version and a reason of 1–2000 characters are required.",
        ));
    }
    scheduler::preview(&app.pool, &change.configuration)
        .await
        .map_err(invalid)
}
async fn preview(
    State(app): State<App>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, true).await?;
    let result = validate(&app, &change).await?;
    let saved = scheduler::current(&mut *app.pool.acquire().await?).await?;
    require_collector(&saved)?;
    if saved["version"] != change.version {
        return Err(conflict());
    }
    Ok(Json(json!({"version":change.version,"preview":result})))
}
fn conflict() -> ApiError {
    ApiError(StatusCode::CONFLICT, "Scheduler changed. Your draft is retained; reload the saved configuration before retrying.".into())
}
async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> ApiResult<Json<Value>> {
    let actor = authorize(&app, &headers, true).await?;
    validate(&app, &change).await?;
    let mut tx = app.pool.begin().await?;
    lock(&mut tx).await?;
    scheduler::initialize(&mut tx).await.map_err(invalid)?;
    let before = scheduler::current(&mut tx).await?;
    require_collector(&before)?;
    if before["version"] != change.version {
        return Err(conflict());
    }
    let version = change.version + 1;
    sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_settings SET configuration=$1,version=$2,updated_at=now(),updated_by=$3,enabled=coalesce(deployment_enabled,false) AND $4 WHERE id"))
        .bind(json!(change.configuration)).bind(version).bind(&actor).bind(change.configuration.enabled).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('scheduler','DSUS',$1,'Save scheduler configuration',$2,$3)"))
        .bind(actor).bind(before).bind(json!({"version":version,"configuration":change.configuration,"reason":change.reason.trim()})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"saved":true,"version":version})))
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/scheduler", get(get_configuration).put(save))
        .route("/api/scheduler/preview", post(preview))
        .route(
            "/scheduler-admin.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../web/scheduler-admin.js"),
                )
            }),
        )
}

#[cfg(test)]
#[path = "scheduler_tests.rs"]
mod tests;
