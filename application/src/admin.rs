//! Administrative controls over explicitly staged collector exports.
//! No client-supplied paths, Graph credentials, or collector execution enter this API.
use super::{authorize_write, identity, ApiError, ApiResult, App};
use crate::sources::{self, SourceDefinition};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::{collections::HashMap, path::PathBuf};
use uuid::Uuid;

const OPERATION_LOCK: i64 = 724631909;

async fn admin_user(app: &App, headers: &HeaderMap, write: bool) -> ApiResult<super::User> {
    if !write {
        let user = crate::permissions::require(app, headers, "collection.read").await?;
        return Ok(user);
    }
    let user = if write {
        authorize_write(app, headers)?
    } else {
        identity(app, headers)?
    };
    if user.role != "admin" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Source administration requires an administrator role.".into(),
        ));
    }
    Ok(user)
}
async fn registry(app: &App) -> anyhow::Result<sources::Manifest> {
    let root = app
        .source_root
        .as_ref()
        .ok_or_else(|| anyhow::anyhow!("No collector export directory is configured."))?;
    sources::registry(&app.pool, root).await
}
fn registry_error(error: &anyhow::Error) -> String {
    eprintln!("Source registry unavailable: {error:#}");
    "The staged source registry is unavailable or invalid. Stage the selected exports and check the server log.".into()
}
fn db_time(row: &sqlx::postgres::PgRow, key: &str) -> Value {
    json!(row.get::<Option<DateTime<Utc>>, _>(key))
}
fn is_stale(time: Option<&str>, hours: i64) -> Option<bool> {
    time.and_then(|v| DateTime::parse_from_rfc3339(v).ok())
        .map(|v| Utc::now().signed_duration_since(v).num_seconds() > hours * 3600)
}
fn evidence_time<'a>(obs: &'a Value, kind: &str) -> Option<&'a str> {
    obs[if kind == "workbook" {
        "file_modified_at"
    } else {
        "source_completed_at"
    }]
    .as_str()
}
fn health(
    enabled: bool,
    configured: bool,
    error: bool,
    obs: &Value,
    hours: i64,
    kind: &str,
) -> &'static str {
    if !enabled {
        return "Disabled";
    }
    if error {
        return "Failed";
    }
    if !configured {
        return "Unavailable";
    }
    if obs.is_null() {
        return "Not ingested";
    }
    if obs["collection_status"] == "Partial" || obs["collection_status"] == "Failed" {
        return "Partial";
    }
    match is_stale(evidence_time(obs, kind), hours) {
        Some(true) => "Stale",
        Some(false) => "Fresh",
        None => "Unknown",
    }
}

pub async fn page(State(app): State<App>, headers: HeaderMap) -> ApiResult<Html<&'static str>> {
    admin_user(&app, &headers, false).await?;
    Ok(Html(include_str!("../web/admin.html")))
}
pub async fn status(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = admin_user(&app, &headers, false).await?;
    let (manifest, config_error) = match registry(&app).await {
        Ok(manifest) => (Some(manifest), None),
        Err(error) => (None, Some(registry_error(&error))),
    };
    let definitions: HashMap<_, _> = manifest
        .as_ref()
        .map(|m| {
            m.sources
                .iter()
                .map(|s| (s.id.clone(), s.clone()))
                .collect()
        })
        .unwrap_or_default();
    let rows = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM source_connections ORDER BY label",
    ))
    .fetch_all(&app.pool)
    .await?;
    let saved: HashMap<_, _> = rows.iter().map(|r| (r.get::<String, _>("id"), r)).collect();
    let retained = crate::collection_contract::retained_status(&app.pool).await?;
    let mut ids: Vec<_> = definitions.keys().chain(saved.keys()).cloned().collect();
    ids.sort();
    ids.dedup();
    ids.retain(|id| crate::sources::collector_source(id));
    let latest_sam = sqlx::query(&crate::tenants::sql("SELECT metadata,imported_at FROM snapshots WHERE kind='SAM' ORDER BY imported_at DESC LIMIT 1")).fetch_optional(&app.pool).await?;
    let latest_hash = latest_sam.as_ref().and_then(|r| {
        r.get::<Value, _>("metadata")["workbook_sha256"]
            .as_str()
            .map(str::to_owned)
    });
    let mut connections = Vec::new();
    for id in ids {
        let definition = definitions.get(&id);
        let row = saved.get(&id);
        let accepted = retained.iter().find(|source| source["id"] == id);
        let live_delta = accepted.is_some_and(|source| !source["live_checkpoint"].is_null())
            || row.is_some_and(|r| {
                r.get::<Option<Value>, _>("observation")
                    .is_some_and(|v| v["mode"] == "Live Graph delta")
            });
        let configured = definition.is_some() || live_delta;
        let enabled = row.map(|r| r.get::<bool, _>("enabled")).unwrap_or(true);
        let hours = row
            .map(|r| r.get::<i64, _>("freshness_hours"))
            .unwrap_or_else(|| definition.map(|d| d.freshness_hours).unwrap_or(168));
        let obs = row
            .and_then(|r| r.get::<Option<Value>, _>("observation"))
            .unwrap_or(Value::Null);
        let error = row.and_then(|r| r.get::<Option<String>, _>("last_error"));
        let kind = definition
            .map(|d| d.kind.clone())
            .unwrap_or_else(|| row.unwrap().get("kind"));
        let label = definition
            .map(|d| d.label.clone())
            .unwrap_or_else(|| row.unwrap().get("label"));
        let staged_hash = definition.and_then(|d| d.sha256.clone());
        let changed = staged_hash
            .as_ref()
            .map(|h| !live_delta && obs["sha256"].as_str() != Some(h.as_str()));
        let mut metrics = obs["metrics"].as_object().cloned().unwrap_or_default();
        if kind == "workbook" {
            metrics.insert(
                "matches_imported_workbook".into(),
                json!(staged_hash
                    .as_ref()
                    .zip(latest_hash.as_ref())
                    .map(|(a, b)| a.eq_ignore_ascii_case(b))),
            );
        }
        let freshness = health(enabled, configured, error.is_some(), &obs, hours, &kind);
        let record_count = if id == "m365" || crate::authority::is_source(&id) {
            accepted
                .map(|source| &source["record_count"])
                .unwrap_or(&Value::Null)
        } else {
            &obs["record_count"]
        };
        connections.push(json!({"id":id,"label":label,"kind":kind,"file":definition.map(|d|&d.file),"origin":definition.map(|d|&d.origin),
            "live_delta":live_delta,"configured":configured,"enabled":enabled,"version":row.map(|r|r.get::<i64,_>("version")).unwrap_or(0),"freshness_hours":hours,
            "last_attempt_at":row.map(|r|db_time(r,"last_attempt_at")),"last_success_at":row.map(|r|db_time(r,"last_success_at")),
            "observed_at":row.map(|r|db_time(r,"last_success_at")),"source_completed_at":obs["source_completed_at"],"file_modified_at":obs["file_modified_at"],
            "source_sha256":staged_hash,"ingested_sha256":obs["sha256"],"record_count":record_count,"report_summary":accepted.map(|source| &source["report_summary"]),"collection_status":obs["collection_status"],
            "state":if !enabled {"Disabled"} else if error.is_some(){"Failed"}else if obs.is_null(){"Not ingested"}else{"Succeeded"},
            "health":freshness,"freshness":match is_stale(evidence_time(&obs,&kind),hours){Some(true)=>"Stale",Some(false)=>"Fresh",None=>"Unknown"},
            "metrics":metrics,"warnings":obs.get("warnings").cloned().unwrap_or(json!([])),"error":error,"changed_since_ingestion":changed}));
    }
    let metric = |kind: &str, key: &str| {
        connections
            .iter()
            .find(|v| v["kind"] == kind)
            .map(|v| v["metrics"][key].clone())
            .unwrap_or(Value::Null)
    };
    let count: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT COUNT(*) FROM assets"))
        .fetch_one(&app.pool)
        .await?;
    let snapshots: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT COUNT(*) FROM snapshots"))
        .fetch_one(&app.pool)
        .await?;
    let runs = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM source_ingestion_runs ORDER BY started_at DESC LIMIT 100",
    ))
    .fetch_all(&app.pool)
    .await?;
    // Use the live operation lock so an interrupted run cannot disable retry.
    let mut check = app.pool.begin().await?;
    let idle: bool =
        sqlx::query_scalar(&crate::tenants::sql("SELECT pg_try_advisory_xact_lock($1)"))
            .bind(OPERATION_LOCK)
            .fetch_one(&mut *check)
            .await?;
    check.rollback().await?;
    let active = !idle;
    let last_ingestion: Option<DateTime<Utc>> = sqlx::query_scalar(&crate::tenants::sql("SELECT max(t) FROM (SELECT completed_at t FROM source_ingestion_runs WHERE status='Succeeded' UNION ALL SELECT committed_at FROM collection.checkpoints) times"),
    )
    .fetch_one(&app.pool)
    .await?;
    let stats = json!({"software_assets":count,"application_records":metric("enterprise","application_count"),"directory_users":metric("users","user_count"),
        "groups":metric("groups","group_count"),"assignment_rows":metric("assignments","assignment_count"),"provisioning_jobs":metric("provisioning","provisioning_jobs"),
        "access_packages":metric("packages","package_count"),"sign_in_events_30d":metric("access","report_application_sign_in_events_30d"),"source_count":connections.len(),
        "enabled_sources":connections.iter().filter(|v|v["enabled"]==true).count(),"stale_sources":connections.iter().filter(|v|v["freshness"]=="Stale").count(),
        "failed_sources":connections.iter().filter(|v|v["state"]=="Failed").count(),"snapshot_count":snapshots,"last_portfolio_import":latest_sam.as_ref().map(|r|r.get::<DateTime<Utc>,_>("imported_at")),"last_ingestion":last_ingestion});
    let run_values: Vec<_> = runs.iter().map(|r|json!({"id":r.get::<String,_>("id"),"source_id":r.get::<Option<String>,_>("source_id"),"source_label":r.get::<String,_>("source_label"),
        "actor":r.get::<String,_>("actor"),"kind":r.get::<String,_>("kind"),"status":r.get::<String,_>("status"),"started_at":r.get::<DateTime<Utc>,_>("started_at"),
        "completed_at":r.get::<Option<DateTime<Utc>>,_>("completed_at"),"record_count":r.get::<Option<i64>,_>("record_count"),"message":r.get::<String,_>("message")})).collect();
    let sam_ready = connections
        .iter()
        .any(|v| v["kind"] == "sam" && v["configured"] == true && v["enabled"] == true);
    let it_ready = connections
        .iter()
        .any(|v| v["kind"] == "it_landscape" && v["configured"] == true && v["enabled"] == true);
    let it_count: i64 =
        sqlx::query_scalar(&crate::tenants::sql("SELECT COUNT(*) FROM it_applications"))
            .fetch_one(&app.pool)
            .await?;
    let last_it_import: Option<DateTime<Utc>> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT MAX(imported_at) FROM it_snapshots",
    ))
    .fetch_one(&app.pool)
    .await?;
    Ok(Json(
        json!({"user":user,"can_edit_sources": !app.read_only && crate::tenants::current().is_none() && crate::permissions::require(&app,&headers,"collection.sources.edit").await.is_ok(),"read_only":app.read_only,"checked_at":Utc::now(),"mode":"Entra collection and initial seed",
        "staging":{"configured":manifest.is_some(),"generated_at":manifest.as_ref().map(|m|&m.generated_at),"error":config_error},
        "stats":stats,"connections":connections,"runs":run_values,"active_run":active,
        "it_import":{"can_import":it_ready&&!app.read_only&&!active,"application_count":it_count,"last_import":last_it_import,"reason":if it_ready {"Imports the staged application landscape. Existing IT reviews are preserved."}else{"Stage an application landscape workbook to enable import."}},
        "portfolio_import":{"can_import":sam_ready&&!app.read_only&&!active,"reason":if sam_ready {"Imports staged SAM evidence and the matching dashboard when configured. Reviewed management decisions are preserved."}else{"Stage and enable a SAM export first."}}}),
    ))
}

pub async fn import_it(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let user = admin_user(&app, &headers, true).await?;
    if body.as_object().map(|m| !m.is_empty()).unwrap_or(true) {
        return Err(super::invalid(
            "This operation takes no file paths or options.",
        ));
    }
    let manifest = registry(&app)
        .await
        .map_err(|e| super::invalid(&registry_error(&e)))?;
    let definition = manifest
        .sources
        .iter()
        .find(|s| s.kind == "it_landscape")
        .ok_or_else(|| super::invalid("Stage an IT landscape workbook first."))?;
    let enabled = sqlx::query_scalar::<_, bool>(&crate::tenants::sql(
        "SELECT enabled FROM source_connections WHERE id=$1",
    ))
    .bind(&definition.id)
    .fetch_optional(&app.pool)
    .await?
    .unwrap_or(true);
    if !enabled {
        return Err(super::invalid(
            "Enable the IT landscape source before importing.",
        ));
    }
    let gate = operation_gate(&app.pool).await?;
    let id = start_run(
        &app.pool,
        None,
        Some("it_landscape"),
        "IT / Entra landscape",
        &user.name,
        "IT landscape import",
        json!({"schema_version":1,"manifest":manifest}),
    )
    .await?;
    let run_id = id.clone();
    let root = app.source_root.clone().unwrap();
    tokio::spawn(async move {
        let result = crate::it::import_snapshot(&app.pool, &root, manifest, &user.name).await;
        match result {
            Ok(count) => {
                let _=finish_run(&app.pool,&id,"Succeeded",Some(count as i64),None,"IT landscape imported. Identical workbook hashes are a no-op; reviewed management decisions are preserved.").await;
            }
            Err(error) => {
                eprintln!("IT import rejected: {error:#}");
                let _=finish_run(&app.pool,&id,"Failed",None,None,"IT import rejected. Check the staged schema, identities, fingerprint and source dates. Previous evidence and reviews remain intact.").await;
            }
        }
        let _ = gate.commit().await;
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"ok":true,"run_id":run_id})),
    )
        .into_response())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ConnectionChange {
    version: i64,
    enabled: bool,
    freshness_hours: i64,
}
pub async fn change_connection(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(change): Json<ConnectionChange>,
) -> ApiResult<Json<Value>> {
    let user = crate::collector_editor::authorize(&app, &headers).await?;
    if !(1..=8760).contains(&change.freshness_hours) {
        return Err(super::invalid(
            "Freshness must be between 1 and 8760 hours.",
        ));
    }
    let supported = crate::sources::collector_source(&id)
        && crate::service::contracts().iter().any(|c| c["id"] == id);
    let manifest = match registry(&app).await {
        Ok(manifest) => Some(manifest),
        Err(_) if supported => None,
        Err(e) => return Err(super::invalid(&registry_error(&e))),
    };
    let def = manifest
        .as_ref()
        .and_then(|m| m.sources.iter().find(|d| d.id == id));
    if def.is_none() && !supported {
        return Err(super::invalid("Unknown supported source."));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SELECT pg_advisory_xact_lock($1)"))
        .bind(OPERATION_LOCK + 1)
        .execute(&mut *tx)
        .await?;
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM source_connections WHERE id=$1 FOR UPDATE",
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?;
    let version = row
        .as_ref()
        .map(|r| r.get::<i64, _>("version"))
        .unwrap_or(0);
    if version != change.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Source settings changed. Refresh before saving.".into(),
        ));
    }
    let label = def
        .map(|d| d.label.clone())
        .or_else(|| row.as_ref().map(|r| r.get::<String, _>("label")))
        .unwrap_or_else(|| id.clone());
    let kind = def
        .map(|d| d.kind.clone())
        .or_else(|| row.as_ref().map(|r| r.get::<String, _>("kind")))
        .unwrap_or_else(|| id.clone());
    let before = row.as_ref().map(|r|json!({"enabled":r.get::<bool,_>("enabled"),"freshness_hours":r.get::<i64,_>("freshness_hours")}));
    sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,enabled,freshness_hours) VALUES($1,$2,$3,$4,$5) ON CONFLICT(id) DO UPDATE SET enabled=EXCLUDED.enabled,freshness_hours=EXCLUDED.freshness_hours,version=source_connections.version+1,updated_at=clock_timestamp()"))
        .bind(&id).bind(&label).bind(&kind).bind(change.enabled).bind(change.freshness_hours).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('source',$1,$2,'Source settings changed',$3,$4)")).bind(&id).bind(user.name).bind(before).bind(json!({"enabled":change.enabled,"freshness_hours":change.freshness_hours})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}
async fn start_run(
    pool: &PgPool,
    parent: Option<&str>,
    source_id: Option<&str>,
    label: &str,
    actor: &str,
    kind: &str,
    configuration: Value,
) -> Result<String, sqlx::Error> {
    let id = Uuid::new_v4().to_string();
    sqlx::query(&crate::tenants::sql("INSERT INTO source_ingestion_runs(id,parent_id,source_id,source_label,actor,kind,status,configuration) VALUES($1,$2,$3,$4,$5,$6,'Running',$7)"))
        .bind(&id).bind(parent).bind(source_id).bind(label).bind(actor).bind(kind).bind(configuration).execute(pool).await?;
    Ok(id)
}
async fn finish_run(
    pool: &PgPool,
    id: &str,
    status: &str,
    count: Option<i64>,
    hash: Option<&str>,
    message: &str,
) -> Result<(), sqlx::Error> {
    sqlx::query(&crate::tenants::sql("UPDATE source_ingestion_runs SET status=$1,completed_at=clock_timestamp(),record_count=$2,source_sha256=$3,message=$4 WHERE id=$5"))
        .bind(status).bind(count).bind(hash).bind(message).bind(id).execute(pool).await?;
    Ok(())
}
pub(crate) async fn operation_gate(pool: &PgPool) -> ApiResult<Transaction<'static, Postgres>> {
    let mut tx = pool.begin().await?;
    let acquired: bool =
        sqlx::query_scalar(&crate::tenants::sql("SELECT pg_try_advisory_xact_lock($1)"))
            .bind(OPERATION_LOCK)
            .fetch_one(&mut *tx)
            .await?;
    if !acquired {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "A source operation is already running.".into(),
        ));
    }
    // An unlocked running record came from an interrupted process, not a live operation.
    sqlx::query(&crate::tenants::sql("UPDATE source_ingestion_runs SET status='Interrupted',completed_at=clock_timestamp(),message='The previous process stopped before recording completion.' WHERE status='Running'")).execute(pool).await?;
    Ok(tx)
}
pub async fn recover_interrupted(pool: &PgPool) -> anyhow::Result<()> {
    match operation_gate(pool).await {
        Ok(tx) => {
            tx.commit().await?;
        }
        Err(ApiError(StatusCode::CONFLICT, _)) => {}
        Err(e) => anyhow::bail!("Could not inspect ingestion state: {}", e.1),
    }
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngestRequest {
    source_id: Option<String>,
}
pub async fn ingest(
    State(app): State<App>,
    headers: HeaderMap,
    Json(request): Json<IngestRequest>,
) -> ApiResult<Response> {
    let user = admin_user(&app, &headers, true).await?;
    let manifest = registry(&app)
        .await
        .map_err(|e| super::invalid(&registry_error(&e)))?;
    let definitions: Vec<_> = manifest
        .sources
        .into_iter()
        .filter(|d| {
            request
                .source_id
                .as_ref()
                .map(|id| &d.id == id)
                .unwrap_or(true)
        })
        .collect();
    if definitions.is_empty() {
        return Err(super::invalid("No matching source is configured."));
    }
    for definition in &definitions {
        let live: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM collection.checkpoints WHERE source_id=$1)",
        ))
        .bind(&definition.id)
        .fetch_one(&app.pool)
        .await?;
        if live {
            return Err(super::invalid("This source has a live checkpoint. Use live delta sync; staged JSON cannot replace accepted live evidence."));
        }
    }
    let gate = operation_gate(&app.pool).await?;
    let definitions = staged_profiles(&app.pool, definitions).await?;
    let id = start_run(
        &app.pool,
        None,
        request.source_id.as_deref(),
        "Connected sources",
        &user.name,
        "Source health ingestion",
        json!({"schema_version":1,"definitions":definitions}),
    )
    .await?;
    let run_id = id.clone();
    let root = app.source_root.clone().unwrap();
    tokio::spawn(async move {
        let result = ingest_sources(&app.pool, &root, definitions, &id, &user.name).await;
        let (status,message)=match result {Ok((ok,failed))=>(if failed==0{"Succeeded"}else{"Partial"},format!("{ok} sources ingested; {failed} failed. This operation reads staged exports; it does not run Microsoft Graph collection.")),Err(e)=>{eprintln!("Ingestion failed: {e:#}");("Failed","Source ingestion stopped unexpectedly. Review the server log; prior successful evidence remains available.".into())}};
        let _ = finish_run(&app.pool, &id, status, None, None, &message).await;
        let _ = gate.commit().await;
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"ok":true,"run_id":run_id})),
    )
        .into_response())
}

/// Runs the same hash-verified source ingestion as the Administration page, but
/// from a controlled operator Job. It is independent of HTTP read-only mode:
/// Kubernetes access to the service account, source volume, and database secret
/// is the authorization boundary for this non-interactive operation.
pub async fn operator_ingest_sources(
    pool: &PgPool,
    root: &std::path::Path,
    source_id: Option<&str>,
) -> anyhow::Result<()> {
    let manifest = sources::registry(pool, root).await?;
    let definitions: Vec<_> = manifest
        .sources
        .into_iter()
        .filter(|definition| source_id.map(|id| definition.id == id).unwrap_or(true))
        .collect();
    anyhow::ensure!(
        !definitions.is_empty(),
        "No matching source is configured in the staged bundle."
    );
    let gate = operation_gate(pool)
        .await
        .map_err(|error| anyhow::anyhow!("Could not begin source ingestion: {}", error.1))?;
    let definitions = staged_profiles(pool, definitions).await?;
    let run_id = start_run(
        pool,
        None,
        source_id,
        "Connected sources",
        "Kubernetes operator job",
        "Source health ingestion",
        json!({"schema_version":1,"definitions":definitions}),
    )
    .await?;
    let result = ingest_sources(pool, root, definitions, &run_id, "Kubernetes operator job").await;
    let (status, message, outcome) = match result {
        Ok((ok, 0)) => (
            "Succeeded",
            format!("{ok} sources ingested by Kubernetes operator job."),
            Ok(()),
        ),
        Ok((ok, failed)) => (
            "Partial",
            format!("{ok} sources ingested; {failed} failed in Kubernetes operator job."),
            Err(anyhow::anyhow!(
                "One or more source ingestions failed; inspect run {run_id}."
            )),
        ),
        Err(error) => (
            "Failed",
            "Source ingestion stopped unexpectedly; prior successful evidence was retained."
                .to_owned(),
            Err(error),
        ),
    };
    finish_run(pool, &run_id, status, None, None, &message).await?;
    gate.commit().await?;
    outcome
}

#[derive(serde::Serialize)]
struct StagedProfile {
    definition: SourceDefinition,
    enabled: bool,
}
async fn staged_profiles(
    pool: &PgPool,
    definitions: Vec<SourceDefinition>,
) -> Result<Vec<StagedProfile>, sqlx::Error> {
    let mut profiles = Vec::new();
    for definition in definitions {
        let enabled = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT enabled FROM source_connections WHERE id=$1",
        ))
        .bind(&definition.id)
        .fetch_optional(pool)
        .await?
        .unwrap_or(true);
        profiles.push(StagedProfile {
            definition,
            enabled,
        });
    }
    Ok(profiles)
}
async fn ingest_sources(
    pool: &PgPool,
    root: &std::path::Path,
    defs: Vec<StagedProfile>,
    parent: &str,
    actor: &str,
) -> anyhow::Result<(usize, usize)> {
    let (mut ok, mut failed) = (0, 0);
    for StagedProfile {
        definition: def,
        enabled,
    } in defs
    {
        let live: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM collection.checkpoints WHERE source_id=$1)",
        ))
        .bind(&def.id)
        .fetch_one(pool)
        .await?;
        anyhow::ensure!(
            !live,
            "Source {} has a live checkpoint; staged snapshot replacement is disabled",
            def.id
        );
        sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$2,$3,$4) ON CONFLICT(id) DO UPDATE SET label=EXCLUDED.label,kind=EXCLUDED.kind")).bind(&def.id).bind(&def.label).bind(&def.kind).bind(def.freshness_hours).execute(pool).await?;
        let run = start_run(
            pool,
            Some(parent),
            Some(&def.id),
            &def.label,
            actor,
            "Source ingestion",
            json!({"schema_version":1,"definition":def,"enabled":enabled}),
        )
        .await?;
        if !enabled {
            finish_run(
                pool,
                &run,
                "Skipped",
                None,
                None,
                "Connection disabled; retained evidence was not deleted.",
            )
            .await?;
            continue;
        }
        sqlx::query(&crate::tenants::sql(
            "UPDATE source_connections SET last_attempt_at=clock_timestamp() WHERE id=$1",
        ))
        .bind(&def.id)
        .execute(pool)
        .await?;
        let observed = crate::explorer::ingest(pool, root, &def).await;
        match observed {
            Ok(observation) => {
                sqlx::query(&crate::tenants::sql("UPDATE source_connections SET observation=$1,last_success_at=clock_timestamp(),last_error=NULL WHERE id=$2")).bind(serde_json::to_value(&observation)?).bind(&def.id).execute(pool).await?;
                let detail = format!(
                    "Source evidence ingested. Upstream collection status: {}. {} warnings.",
                    observation.collection_status,
                    observation.warnings.len()
                );
                finish_run(
                    pool,
                    &run,
                    "Succeeded",
                    observation.record_count,
                    Some(&observation.sha256),
                    &detail,
                )
                .await?;
                ok += 1;
            }
            Err(error) => {
                eprintln!("Source {} could not be ingested: {error:#}", def.id);
                let message="Source unavailable, changing, or invalid. Prior successful evidence retained. Check the staged file and server log.";
                sqlx::query(&crate::tenants::sql(
                    "UPDATE source_connections SET last_error=$1 WHERE id=$2",
                ))
                .bind(message)
                .bind(&def.id)
                .execute(pool)
                .await?;
                finish_run(pool, &run, "Failed", None, None, message).await?;
                failed += 1;
            }
        }
    }
    Ok((ok, failed))
}
pub async fn import_portfolio(
    State(app): State<App>,
    headers: HeaderMap,
    Json(body): Json<Value>,
) -> ApiResult<Response> {
    let user = admin_user(&app, &headers, true).await?;
    if body.as_object().map(|m| !m.is_empty()).unwrap_or(true) {
        return Err(super::invalid(
            "This operation takes no file paths or options.",
        ));
    }
    let manifest = registry(&app)
        .await
        .map_err(|e| super::invalid(&registry_error(&e)))?;
    let sam = manifest
        .sources
        .iter()
        .find(|d| d.kind == "sam")
        .cloned()
        .ok_or_else(|| super::invalid("No SAM source is staged."))?;
    let dashboard = manifest
        .sources
        .iter()
        .find(|d| d.kind == "dashboard")
        .cloned();
    for def in std::iter::once(&sam).chain(dashboard.iter()) {
        let enabled = sqlx::query_scalar::<_, bool>(&crate::tenants::sql(
            "SELECT enabled FROM source_connections WHERE id=$1",
        ))
        .bind(&def.id)
        .fetch_optional(&app.pool)
        .await?
        .unwrap_or(true);
        if !enabled {
            return Err(super::invalid("Enable the configured SAM and dashboard connections before importing the portfolio."));
        }
    }
    let gate = operation_gate(&app.pool).await?;
    let id = start_run(
        &app.pool,
        None,
        Some(&sam.id),
        "Software asset portfolio",
        &user.name,
        "Portfolio import",
        json!({"schema_version":1,"sam":sam,"dashboard":dashboard}),
    )
    .await?;
    let run_id = id.clone();
    let root = app.source_root.clone().unwrap();
    tokio::spawn(async move {
        let result = portfolio_operation(&app.pool, root, sam, dashboard).await;
        match result {
            Ok(count) => {
                let _=finish_run(&app.pool,&id,"Succeeded",Some(count),None,"Staged portfolio import completed. Identical source hashes are a no-op; management decisions are preserved.").await;
            }
            Err(error) => {
                eprintln!("Portfolio import rejected: {error:#}");
                let _=finish_run(&app.pool,&id,"Failed",None,None,"Import rejected. Check source identity, generation hashes and completion dates in the server log. The previous portfolio remains intact.").await;
            }
        }
        let _ = gate.commit().await;
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"ok":true,"run_id":run_id})),
    )
        .into_response())
}
async fn portfolio_operation(
    pool: &PgPool,
    root: PathBuf,
    sam: SourceDefinition,
    dashboard: Option<SourceDefinition>,
) -> anyhow::Result<i64> {
    let validated_root = root.clone();
    let checked_sam = sam.clone();
    let checked_dashboard = dashboard.clone();
    tokio::task::spawn_blocking(move || -> anyhow::Result<()> {
        sources::observe(&validated_root, &checked_sam)?;
        if let Some(d) = checked_dashboard {
            sources::observe(&validated_root, &d)?;
        }
        Ok(())
    })
    .await??;
    let sam_path = root.join(sam.file);
    let dashboard_path = dashboard.map(|d| root.join(d.file));
    crate::importer::import(pool, &sam_path, dashboard_path.as_deref()).await?;
    Ok(
        sqlx::query_scalar(&crate::tenants::sql("SELECT COUNT(*) FROM assets"))
            .fetch_one(pool)
            .await?,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn staged_import_json_snapshot() -> anyhow::Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,enabled,freshness_hours) VALUES('users','Users','users',false,24)")).execute(&pool).await?;
            let definition:SourceDefinition=serde_json::from_value(json!({"id":"users","kind":"users","label":"Users","file":"users.json","origin":"fixture","freshness_hours":24,"sha256":null}))?;
            let profiles=staged_profiles(&pool,vec![definition.clone()]).await?;
            let parent=start_run(&pool,None,None,"Fixture","fixture","Source health ingestion",json!({"schema_version":1,"definitions":profiles})).await?;
            sqlx::query(&crate::tenants::sql("UPDATE source_connections SET enabled=true WHERE id='users'")).execute(&pool).await?;
            let result=ingest_sources(&pool,std::path::Path::new("/nonexistent-fixture"),profiles,&parent,"fixture").await?;
            assert_eq!(result,(0,0));
            let child:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('configuration',configuration,'status',status) FROM source_ingestion_runs WHERE parent_id=$1")).bind(&parent).fetch_one(&pool).await?;
            assert_eq!(child["status"],"Skipped");assert_eq!(child["configuration"]["enabled"],false);
            assert_eq!(child["configuration"]["definition"],json!(definition));
            let parent_config:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT configuration FROM source_ingestion_runs WHERE id=$1")).bind(parent).fetch_one(&pool).await?;
            assert_eq!(parent_config["definitions"][0]["definition"],json!(definition));
            Ok(())
        }).await
    }
    #[test]
    fn health_keeps_partial_unknown_and_failure_distinct() {
        assert_eq!(
            health(true, false, true, &Value::Null, 24, "groups"),
            "Failed"
        );
        assert_eq!(
            health(true, false, false, &Value::Null, 24, "groups"),
            "Unavailable"
        );
        let workbook = json!({"file_modified_at":"2000-01-01T00:00:00Z"});
        assert_eq!(
            is_stale(evidence_time(&workbook, "workbook"), 24),
            Some(true)
        );
        assert_eq!(
            health(true, true, false, &workbook, 24, "workbook"),
            "Stale"
        );
        assert_eq!(evidence_time(&workbook, "enterprise"), None);
        assert_eq!(
            health(true, true, false, &Value::Null, 24, "enterprise"),
            "Not ingested"
        );
        assert_eq!(
            health(
                true,
                true,
                false,
                &json!({"collection_status":"Unknown"}),
                24,
                "enterprise"
            ),
            "Unknown"
        );
        assert_eq!(
            health(
                true,
                true,
                false,
                &json!({"collection_status":"Partial","source_completed_at":"2000-01-01T00:00:00Z"}),
                24,
                "assignments"
            ),
            "Partial"
        );
        assert_eq!(
            health(true, true, true, &json!({"record_count":0}), 24, "groups"),
            "Failed"
        );
        assert_eq!(
            health(false, true, true, &Value::Null, 24, "groups"),
            "Disabled"
        );
    }
}
