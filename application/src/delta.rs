//! On-demand Graph -> durable JSONL -> validated transactional evidence publication.
use crate::{authorize_write, identity, ApiError, ApiResult, App};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::Utc;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{BufRead, Write},
};
use uuid::Uuid;

pub use crate::collection_contract::SOURCES;
use crate::collection_contract::{self as contract, Inputs};
const VERSION: i32 = contract::VERSION;
pub fn tenant() -> Result<String> {
    let id = match crate::tenants::current() {
        Some(t) => t.directory,
        None => std::env::var("AZURE_TENANT_ID")?,
    };
    Ok(Uuid::parse_str(&id)
        .context("Invalid workload tenant ID")?
        .to_string())
}
pub(crate) fn source_available(source: &str) -> bool {
    (SOURCES.contains(&source)
        || source == "shadow_ai"
        || crate::defender::is_source(source)
        || source == crate::entra_devices::SOURCE
        || crate::device_inventory::is_source(source))
        || crate::authority::is_source(source)
        || (["svr", "sdhc_guests"].contains(&source) && crate::tenants::current().is_none())
}
fn collection(source: &str) -> &'static str {
    contract::collection(source)
}
fn entity(source: &str) -> &'static str {
    match source {
        "users" => "users",
        "entra_devices" => "devices",
        "groups" => "groups",
        "packages" => "identityGovernance/entitlementManagement/accessPackages",
        _ => "servicePrincipals",
    }
}
// Relationship collectors consume the accepted Enterprise generation. Listing
// service principals again changes the parent scope and is not a configured
// operation in their frozen request recipes.
fn accepted_parent_inventory(source: &str, inputs: &Inputs) -> Result<Option<Vec<Value>>> {
    if !["access", "assignments", "provisioning"].contains(&source) {
        return Ok(None);
    }
    ensure!(
        inputs.rows.contains_key("enterprise"),
        "Accepted Enterprise inventory is missing"
    );
    Ok(Some(
        inputs
            .values("enterprise")
            .map(|row| Ok(json!({"id":guid(row,"ServicePrincipalId")?})))
            .collect::<Result<_>>()?,
    ))
}
fn guid(value: &Value, field: &str) -> Result<String> {
    Ok(
        Uuid::parse_str(value[field].as_str().context("Directory ID missing")?)
            .context("Invalid directory GUID")?
            .to_string(),
    )
}
pub(crate) fn graph_object_not_found(error: &anyhow::Error) -> bool {
    error
        .chain()
        .any(|cause| cause.to_string().contains("Graph returned HTTP 404"))
}
fn normalized(raw: &Value) -> Value {
    let mut result = serde_json::Map::new();
    for (key, value) in raw.as_object().into_iter().flatten() {
        if key.starts_with('@') {
            continue;
        }
        let mut chars = key.chars();
        if let Some(first) = chars.next() {
            result.insert(
                format!("{}{}", first.to_uppercase(), chars.as_str()),
                value.clone(),
            );
        }
    }
    Value::Object(result)
}
#[derive(Serialize, Deserialize, Debug)]
#[serde(deny_unknown_fields)]
struct Change {
    version: i32,
    tenant_id: String,
    source_id: String,
    object_id: String,
    data: Option<Value>,
}
fn clear_target_manager(data: &mut Value, status: &str) {
    data["ManagerId"] = Value::Null;
    data["Manager"] = json!("");
    data["ManagerUserPrincipalName"] = Value::Null;
    data["ManagerCollectionStatus"] = json!(status);
}

fn apply_target_manager(data: &mut Value, expansion: Result<Option<Value>, ()>) {
    match expansion {
        Ok(None) | Ok(Some(Value::Null)) => clear_target_manager(data, "NotAssigned"),
        Ok(Some(manager)) => {
            if let Some(manager_id) = manager.get("id").and_then(Value::as_str) {
                data["ManagerId"] = json!(manager_id);
                data["Manager"] = json!(manager["displayName"].as_str().unwrap_or_default());
                data["ManagerUserPrincipalName"] = manager["userPrincipalName"].clone();
                data["ManagerCollectionStatus"] = json!("Complete");
            } else {
                clear_target_manager(data, "Unavailable");
            }
        }
        Err(()) => clear_target_manager(data, "Unavailable"),
    }
}
fn validate(change: &Change, source: &str, tenant: &str) -> Result<()> {
    ensure!(
        change.version == VERSION && change.tenant_id == tenant && change.source_id == source,
        "JSONL scope or schema mismatch"
    );
    ensure!(
        !change.object_id.is_empty() && change.object_id.len() < 1024,
        "Invalid record key"
    );
    if !["assignments", "m365", "svr", "sdhc_guests", "shadow_ai"].contains(&source)
        && !crate::authority::is_source(source)
        && !crate::defender::is_source(source)
        && source != crate::jamf::SOURCE
        && source != crate::device_inventory::DEFENDER
    {
        Uuid::parse_str(&change.object_id).context("Record key is not a GUID")?;
    }
    if let Some(data) = &change.data {
        ensure!(data.is_object(), "JSONL record is not an object");
        let key = match source {
            "svr" => "SvrRequestKey",
            "assignments" => "AppRoleAssignmentId",
            "groups" | "governance" => "ResourceId",
            "enterprise" | "provisioning" | "access" => "ServicePrincipalId",
            "m365" => "Id",
            _ => "Id",
        };
        ensure!(
            if source == "svr" {
                data[key]
                    .as_str()
                    .is_some_and(|s| s.eq_ignore_ascii_case(&change.object_id))
            } else {
                data[key].as_str() == Some(&change.object_id)
            },
            "Record identity differs from its JSONL key"
        );
        if source == "groups" {
            let members = data["Members"]
                .as_array()
                .context("Group members are missing")?;
            ensure!(
                data["MemberCount"].as_u64() == Some(members.len() as u64),
                "Group member count does not match its records"
            );
            let mut ids = BTreeSet::new();
            for member in members {
                ensure!(ids.insert(guid(member, "Id")?), "Duplicate group member");
            }
        }
        if source == "assignments" {
            guid(data, "PrincipalId")?;
            ensure!(
                guid(data, "ResourceId")? == guid(data, "ServicePrincipalId")?,
                "Assignment resource scope mismatch"
            );
        }
        if source == "provisioning" {
            ensure!(
                data["Provisioning"]["Jobs"].is_array(),
                "Provisioning jobs missing"
            );
        }
        if source == "packages" {
            ensure!(
                data["ResourceRoles"].is_array() && data["AssignmentPolicies"].is_array(),
                "Package dependencies missing"
            );
        }
        contract::validate(source, data)?;
    }
    Ok(())
}
async fn authorize(app: &App, headers: &HeaderMap, write: bool) -> ApiResult<String> {
    if !write {
        let user = crate::permissions::require(app, headers, "collection.read").await?;
        return Ok(user.name);
    }
    let user = if write {
        authorize_write(app, headers)?
    } else {
        identity(app, headers)?
    };
    if user.role != "admin" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Live collection requires an administrator role.".into(),
        ));
    }
    Ok(user.name)
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Start {
    sources: Vec<String>,
    #[serde(default)]
    m365_periods: Option<Vec<String>>,
}
pub async fn enqueue(pool: &PgPool, sources: &[String], actor: &str) -> Result<Uuid> {
    enqueue_reserved(pool, sources, actor, Uuid::new_v4()).await
}

/// Nightly orchestration reserves its identifier durably before queueing. A
/// restart can find the committed run instead of launching the same slot twice.
pub(crate) async fn enqueue_reserved(
    pool: &PgPool,
    sources: &[String],
    actor: &str,
    id: Uuid,
) -> Result<Uuid> {
    enqueue_periods(pool, sources, actor, id, None).await
}
async fn enqueue_periods(
    pool: &PgPool,
    sources: &[String],
    actor: &str,
    id: Uuid,
    periods: Option<&[String]>,
) -> Result<Uuid> {
    enqueue_configured(
        pool,
        sources,
        actor,
        id,
        periods,
        &std::collections::BTreeMap::new(),
    )
    .await
}
pub(crate) async fn enqueue_configured(
    pool: &PgPool,
    sources: &[String],
    actor: &str,
    id: Uuid,
    periods: Option<&[String]>,
    windows: &std::collections::BTreeMap<String, crate::collector_window::QueryWindow>,
) -> Result<Uuid> {
    for (source, window) in windows {
        ensure!(
            sources.contains(source),
            "Window override requires the requested source: {source}"
        );
        window.validate_for(source)?;
    }
    let explicit_periods = periods.is_some();
    let periods = crate::m365_snapshots::requested_periods(periods)?;
    ensure!(
        sources.iter().any(|s| s == "m365") || periods == ["D7"],
        "Custom M365 periods require the m365 source"
    );
    ensure!(
        sources.iter().all(|s| crate::sources::collector_source(s)),
        "Derived dashboards are not collection sources; select the underlying Defender sources"
    );
    let all_requested = sources;
    let (primary, mut enhancements) = crate::enhancements::split(sources)?;
    let requested = &primary;
    ensure!(
        requested.iter().all(|source| source_available(source)),
        "Unsupported collection source"
    );
    let mut plan_request = requested.clone();
    if enhancements.iter().any(|s| s == crate::defender::ENDPOINT)
        && !plan_request
            .iter()
            .any(|s| s == crate::entra_devices::SOURCE)
    {
        plan_request.push(crate::entra_devices::SOURCE.into());
    }
    let mut planned = contract::plan(pool, &plan_request).await?;
    if planned.iter().any(|s| s == crate::defender::CLOUD)
        && planned.iter().any(|s| s == crate::defender::ENDPOINT)
    {
        planned.retain(|s| s != crate::defender::ENDPOINT);
        if !enhancements.iter().any(|s| s == crate::defender::ENDPOINT) {
            enhancements.push(crate::defender::ENDPOINT.into());
        }
    }
    let sources = &planned;
    ensure!(
        !sources.is_empty()
            && sources.len()
                <= SOURCES.len()
                    + crate::authority::SOURCES.len()
                    + crate::device_inventory::SOURCES.len()
                    + 3,
        "Select at least one supported source"
    );
    let mut unique = BTreeSet::new();
    let mut jira_config = None;
    for source in requested
        .iter()
        .filter(|s| ["svr", "sdhc_guests"].contains(&s.as_str()))
    {
        jira_config = Some(crate::jira_service::prepare(pool, source).await?);
    }
    let configured: BTreeSet<String> = all_requested
        .iter()
        .chain(sources)
        .chain(enhancements.iter())
        .cloned()
        .collect();
    for optional_source in configured.iter().filter(|s| {
        ["m365", "shadow_ai"].contains(&s.as_str())
            || crate::authority::is_source(s)
            || crate::defender::is_source(s)
            || s.as_str() == crate::entra_devices::SOURCE
            || crate::device_inventory::is_source(s)
    }) {
        // Add the optional source on explicit request in the current scope.
        // Existing descriptors, source records and checkpoints are untouched.
        // The controller does not receive the worker's Azure token environment.
        // Resolve DSUS from its retained directory evidence, targets from registry.
        let directory = match crate::tenants::current() {
            Some(t) => t.directory,
            None => sqlx::query_scalar::<_, Option<String>>(&crate::tenants::sql(
                "SELECT metadata->>'tenant_id' FROM source_documents WHERE id='users'",
            ))
            .fetch_optional(pool)
            .await?
            .flatten()
            .context("Collect directory users before the first M365 collection")?,
        };
        let directory = Uuid::parse_str(&directory)
            .context("M365 requires the directory tenant ID from accepted users")?
            .to_string();
        let mut tx = pool.begin().await?;
        let label = match optional_source.as_str() {
            "entra_soa" => "Entra identity authority",
            "exchange_soa" => "Exchange attribute authority",
            "entra_devices" => "Entra devices",
            "jamf_devices" => "Jamf computers",
            "intune_devices" => "Intune devices",
            "defender_devices" => "Defender devices",
            "defender_cloud_apps" => "Defender for Cloud Apps",
            "defender_endpoint" => "Defender for Endpoint",
            "defender_software_evidence" => "Binary execution evidence",
            "defender_identity_logons" => "Defender identity authentication",
            "defender_identity_queries" => "Defender directory queries (LDAP)",
            "defender_peripherals" => "Observed USB peripherals",
            "shadow_ai" => "Legacy combined Defender collection",
            _ => "Microsoft 365 usage",
        };
        sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$2,$1,24) ON CONFLICT(id) DO NOTHING")).bind(optional_source).bind(label).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$2,$1,'',$3) ON CONFLICT(id) DO NOTHING")).bind(optional_source).bind(label).bind(json!({"tenant_id":directory,"collection_status":"Pending","CollectionStatus":"Pending","initial_mode":"Explicit live collection; no accepted evidence yet"})).execute(&mut *tx).await?;
        tx.commit().await?;
    }
    for s in sources {
        ensure!(
            source_available(s) && unique.insert(s),
            "Unknown or duplicate delta source: {s}"
        );
        let enabled: Option<bool> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT enabled FROM source_connections WHERE id=$1",
        ))
        .bind(s)
        .fetch_optional(pool)
        .await?;
        ensure!(
            enabled == Some(true),
            "Source {s} must be initially seeded and enabled"
        );
        let seeded: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM source_documents WHERE id=$1)",
        ))
        .bind(s)
        .fetch_one(pool)
        .await?;
        ensure!(seeded, "Source {s} requires an initial seed");
    }
    let mut tx = pool.begin().await?;
    let mut collector_scopes = crate::collector_scope::freeze(&mut tx, &configured).await?;
    for (source, window) in windows {
        collector_scopes[source]["scope"]["settings"]["window"] = json!(window);
        collector_scopes[source]["run_override"] = json!(true);
    }
    let periods = if configured.contains("m365") && !explicit_periods {
        serde_json::from_value::<Vec<String>>(
            collector_scopes["m365"]["scope"]["settings"]["periods"].clone(),
        )?
    } else {
        periods
    };
    if configured.contains("m365") {
        collector_scopes["m365"]["scope"]["settings"]["periods"] = json!(periods);
        collector_scopes["m365"]["run_override"] = json!(explicit_periods);
    }
    if let Some((_, version)) = &jira_config {
        let current: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT version FROM jira_connector WHERE id='DSUS' FOR UPDATE",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            current == *version,
            "Jira configuration changed; validate and retry"
        );
    }
    if let Some((config, version)) = &jira_config {
        for source in configured
            .iter()
            .filter(|s| ["svr", "sdhc_guests"].contains(&s.as_str()))
        {
            collector_scopes[source] = json!({"version":version,"connector":{"version":version,"configuration":crate::connector_calls::expand_configuration("jira", json!(config))}});
        }
    }
    let configuration = crate::job_configuration::Configuration::new(
        sources,
        requested,
        &periods,
        collector_scopes.clone(),
    );
    configuration.validate()?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.runs(id,actor,sources,requested_sources,job_group,m365_periods,collector_scopes,configuration) VALUES($1,$2,$3,$4,$5,$6,$7,$8)",
    ))
    .bind(id)
    .bind(actor)
    .bind(json!(sources))
    .bind(json!(requested))
    .bind(crate::collection_schedule::group(all_requested))
    .bind(json!(periods))
    .bind(collector_scopes)
    .bind(json!(configuration))
    .execute(&mut *tx)
    .await
    .context("Could not queue the collection job")?;
    if configured.iter().any(|source| {
        source == "shadow_ai"
            || crate::defender::is_source(source)
            || source == crate::entra_devices::SOURCE
    }) {
        crate::shadow_ai::freeze_selection(&mut tx, id).await?;
    }
    if let Some((config, version)) = jira_config {
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO jira_run_configs(run_id,config_version,configuration) VALUES($1,$2,$3)",
        ))
        .bind(id)
        .bind(version)
        .bind(json!(config))
        .execute(&mut *tx)
        .await?;
    }
    for source in enhancements {
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO collection.enhancements(parent_run,source_id) VALUES($1,$2)",
        ))
        .bind(id)
        .bind(source)
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(id)
}
#[derive(Deserialize)]
pub struct PlanQuery {
    sources: String,
}
pub async fn preview(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<PlanQuery>,
) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false).await?;
    let requested = query
        .sources
        .split(',')
        .map(str::to_owned)
        .collect::<Vec<_>>();
    let mut sources = contract::plan(&app.pool, &requested)
        .await
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    let (_, mut followups) = crate::enhancements::split(&requested)
        .map_err(|e| ApiError(StatusCode::BAD_REQUEST, e.to_string()))?;
    if sources.iter().any(|s| s == crate::defender::CLOUD)
        && sources.iter().any(|s| s == crate::defender::ENDPOINT)
    {
        sources.retain(|s| s != crate::defender::ENDPOINT);
        followups.push(crate::defender::ENDPOINT.into());
    }
    Ok(Json(
        json!({"requested_sources":requested,"sources":sources,"enhancements":followups,"contracts":contract::contracts(),"retained":contract::retained_status(&app.pool).await?}),
    ))
}
pub async fn start(
    State(app): State<App>,
    headers: HeaderMap,
    Json(request): Json<Start>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let actor = authorize(&app, &headers, true).await?;
    if std::env::var("DELTA_JOB_IMAGE").is_err() {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "The live worker is not configured on this backend.".into(),
        ));
    }
    let id = enqueue_periods(
        &app.pool,
        &request.sources,
        &actor,
        Uuid::new_v4(),
        request.m365_periods.as_deref(),
    )
    .await
    .map_err(|e| ApiError(StatusCode::CONFLICT, e.to_string()))?;
    dispatch(&app.pool, id).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"run_id":id}))))
}
/// Platform/API clients queue work; only the collection service launches workers.
pub async fn queue(
    State(app): State<App>,
    headers: HeaderMap,
    Json(request): Json<Start>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let actor = authorize(&app, &headers, true).await?;
    let id = enqueue_periods(
        &app.pool,
        &request.sources,
        &actor,
        Uuid::new_v4(),
        request.m365_periods.as_deref(),
    )
    .await
    .map_err(|e| ApiError(StatusCode::CONFLICT, e.to_string()))?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"run_id":id,"status":"Queued"})),
    ))
}
pub async fn dispatch(pool: &PgPool, id: Uuid) -> ApiResult<()> {
    // Both operator retries and background recovery can see the same queued
    // child. Serialize its launch without holding the worker's ingestion lock.
    let mut launch = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key("dispatch", "workspace"))
    .execute(&mut *launch)
    .await?;
    let pending: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.runs WHERE id=$1 AND status IN ('Queued','Running'))"))
        .bind(id).fetch_one(&mut *launch).await?;
    if !pending {
        return Ok(());
    }
    let state: (String, String) = sqlx::query_as(&crate::tenants::sql(
        "SELECT status,stage FROM collection.runs WHERE id=$1",
    ))
    .bind(id)
    .fetch_one(pool)
    .await?;
    if state.0 == "Running" {
        return Ok(());
    }
    if state.1 != "Launching" {
        if !crate::collection_schedule::runnable(pool, id)
            .await
            .map_err(|e| ApiError(StatusCode::CONFLICT, e.to_string()))?
        {
            return Ok(());
        }
        let active:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.runs WHERE id<>$1 AND (status='Running' OR (status='Queued' AND stage='Launching'))")).bind(id).fetch_one(pool).await?;
        if active >= crate::collection_schedule::limit() as i64 {
            crate::collection_schedule::wait(pool, id, "", None, "Waiting for collection capacity")
                .await
                .map_err(|e| ApiError(StatusCode::CONFLICT, e.to_string()))?;
            return Ok(());
        }
        sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET stage='Launching',waiting_for=NULL,message='Starting collection worker',updated_at=now() WHERE id=$1")).bind(id).execute(pool).await?;
    }
    if let Err(e) = crate::delta_job::launch(pool, id).await {
        eprintln!("Collector job launch failed: {e:#}");
        sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Failed',stage='Launch',message='Worker Job could not be launched. Check service Kubernetes permissions and retry.',updated_at=now() WHERE id=$1")).bind(id).execute(pool).await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_connections SET last_error='Enhancement worker Job could not be launched; previous accepted evidence retained',last_attempt_at=now() WHERE id IN (SELECT source_id FROM collection.enhancements WHERE child_run=$1)"))
            .bind(id).execute(pool).await?;
        crate::collection_schedule::failed(pool, id)
            .await
            .map_err(|e| ApiError(StatusCode::INTERNAL_SERVER_ERROR, e.to_string()))?;
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Worker Job launch failed; the run is retained for retry.".into(),
        ));
    }
    launch.commit().await?;
    Ok(())
}
pub async fn retry(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let _ = queue_resume(State(app.clone()), headers, Path(id)).await?;
    dispatch(&app.pool, id).await?;
    Ok((StatusCode::ACCEPTED, Json(json!({"run_id":id}))))
}
pub async fn cancel(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(request): Json<crate::collector_cancel::Request>,
) -> ApiResult<Json<Value>> {
    let actor = authorize(&app, &headers, true).await?;
    if crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Job cancellation is available in the primary workspace only.".into(),
        ));
    }
    Ok(Json(
        crate::collector_cancel::cancel(&app.pool, id, &actor, &request.reason).await?,
    ))
}

pub async fn queue_resume(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    authorize(&app, &headers, true).await?;
    // A retry conflicts only with its own live worker.
    let mut tx = app.pool.begin().await?;
    let free = crate::collection_schedule::run_lock(&mut tx, id).await?;
    if !free {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "This collection worker is still running.".into(),
        ));
    }
    let updated=sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Queued',stage='Queued',waiting_for=NULL,message='Operator requested resume',updated_at=now(),completed_at=NULL WHERE id=$1 AND status IN ('Failed','Running','Queued')")).bind(id).execute(&mut *tx).await?;
    if updated.rows_affected() != 1 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Only unfinished runs can be retried.".into(),
        ));
    }
    tx.commit().await?;
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"run_id":id,"status":"Queued"})),
    ))
}
pub async fn status(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false).await?;
    let mut data = summary(&app.pool).await?;
    data["can_collect"] = json!(crate::identity(&app, &headers).is_ok_and(|u| u.role == "admin"));
    Ok(Json(data))
}
pub async fn summary(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let mut supported = SOURCES.to_vec();
    supported.push(crate::entra_devices::SOURCE);
    supported.extend(crate::device_inventory::SOURCES);
    if !crate::jamf_service::enabled(pool).await? {
        supported.retain(|s| *s != crate::jamf::SOURCE);
    }
    supported.extend(crate::defender::SOURCES);
    supported.extend(crate::authority::SOURCES);
    let mut contracts = contract::contracts();
    if crate::tenants::current().is_none()
        && sqlx::query_scalar::<_, bool>(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM jira_connector WHERE id='DSUS')",
        ))
        .fetch_one(pool)
        .await?
    {
        supported.extend(["svr", "sdhc_guests"]);
        contracts.push(json!({"id":"sdhc_guests","dependencies":contract::dependencies("sdhc_guests"),"mode":contract::mode("sdhc_guests"),"version":VERSION}));
        contracts.push(
            json!({"id":"svr","dependencies":[],"mode":contract::mode("svr"),"version":VERSION}),
        );
    }
    let mut runs:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(r)||jsonb_build_object('change_count',(SELECT coalesce(sum(count),0) FROM collection.change_counts c WHERE c.run_id=r.id),'parent_run',(SELECT parent_run FROM collection.enhancements e WHERE e.child_run=r.id)) FROM collection.runs r WHERE r.status IN ('Queued','Running') OR r.id IN (SELECT id FROM collection.runs ORDER BY created_at DESC LIMIT 30) ORDER BY r.created_at DESC")).fetch_all(pool).await?;
    for run in &mut runs {
        crate::job_configuration::redact_jira(run);
        crate::collection_schedule::describe_run(run);
    }
    let checkpoints:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source_id',source_id,'tenant_id',tenant_id,'committed_at',committed_at,'run_id',run_id,'has_delta_cursor',cursor IS NOT NULL) FROM collection.checkpoints ORDER BY source_id")).fetch_all(pool).await?;
    Ok(
        json!({"nightly_schedule":crate::nightly_collection::status(pool).await?,"runs":runs,"max_concurrent_jobs":crate::collection_schedule::limit(),"checkpoints":checkpoints,"supported_sources":supported,"contracts":contracts.into_iter().filter(|contract|source_available(contract["id"].as_str().unwrap_or_default())).collect::<Vec<_>>(),"retained":contract::retained_status(pool).await?,"job_configured":std::env::var("DELTA_JOB_IMAGE").is_ok()}),
    )
}
pub(crate) async fn source_progress(pool: &PgPool, id: Uuid) -> Result<Vec<Value>, sqlx::Error> {
    let mut sources:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source_id',p.source_id,'tenant_id',(SELECT metadata->>'tenant_id' FROM source_documents WHERE id=p.source_id),'discovered',jsonb_array_length(p.inventory),'deferred_parent_ids',p.deferred_parent_ids,'unresolved_reference_count',jsonb_array_length(p.unresolved_references),'missing_parent_ids',(SELECT coalesce(jsonb_agg(x.id),'[]') FROM jsonb_array_elements_text(p.inventory) x(id) WHERE p.source_id IN ('assignments','provisioning') AND NOT EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=p.run_id AND b.source_id=p.source_id AND b.status='Committed') AND NOT EXISTS(SELECT 1 FROM source_entity_current e WHERE e.source_id='enterprise' AND e.collection='Resources' AND e.object_id=x.id)),'checked',CASE WHEN p.source_id IN ('svr','sdhc_guests') AND EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=p.run_id AND b.source_id=p.source_id) THEN jsonb_array_length(p.inventory) ELSE (SELECT count(*) FROM collection.partitions x WHERE x.run_id=p.run_id AND x.source_id=p.source_id) END,'committed',EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=p.run_id AND b.source_id=p.source_id AND b.status='Committed')) FROM collection.plans p WHERE p.run_id=$1 ORDER BY p.source_id")).bind(id).fetch_all(pool).await?;
    for source in sources
        .iter_mut()
        .filter(|s| crate::defender::is_source(contract::text(s, "source_id")))
    {
        let saved:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id=$3)"))
            .bind(id).bind(contract::text(source,"source_id")).bind(crate::defender::MANIFEST).fetch_one(pool).await?;
        source["checked"] = json!(source["checked"]
            .as_u64()
            .unwrap_or(0)
            .saturating_sub(u64::from(saved)));
        source["discovered"] = json!(source["discovered"].as_u64().unwrap_or(0).saturating_sub(1));
    }
    crate::collection_reporting::authority_progress(pool, id, &mut sources).await?;
    Ok(sources)
}
pub async fn detail(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false).await?;
    let run: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(r) FROM collection.runs r WHERE id=$1",
    ))
    .bind(id)
    .fetch_optional(&app.pool)
    .await?;
    let mut run = run.ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Run not found.".into()))?;
    if !crate::identity(&app, &headers).is_ok_and(|u| u.role == "admin") {
        crate::job_configuration::redact_jira(&mut run);
    }
    crate::collection_schedule::describe_run(&mut run);
    let enhancements = crate::enhancements::list(&app.pool, id).await?;
    let parent_run: Option<Uuid> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT parent_run FROM collection.enhancements WHERE child_run=$1",
    ))
    .bind(id)
    .fetch_optional(&app.pool)
    .await?;
    let events:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(e) FROM (SELECT * FROM collection.events WHERE run_id=$1 ORDER BY id DESC LIMIT 200) e ORDER BY id")).bind(id).fetch_all(&app.pool).await?;
    let counts = crate::collection_reporting::counts(&app.pool, id).await?;
    let sources = source_progress(&app.pool, id).await?;
    let unresolved: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT issue FROM collection.plans p CROSS JOIN LATERAL jsonb_array_elements(p.unresolved_references) issue WHERE p.run_id=$1 ORDER BY p.source_id,issue->>'ObjectId',issue->>'DependencySource',issue->>'DependencyObjectId' LIMIT 200")).bind(id).fetch_all(&app.pool).await?;
    let mut previous_change_run:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(r) FROM collection.runs r WHERE r.created_at < (SELECT created_at FROM collection.runs WHERE id=$1) AND EXISTS(SELECT 1 FROM collection.changes c WHERE c.run_id=r.id AND c.source_id IN (SELECT jsonb_array_elements_text(sources) FROM collection.runs WHERE id=$1)) ORDER BY r.created_at DESC LIMIT 1")).bind(id).fetch_optional(&app.pool).await?;
    if let Some(run) = &mut previous_change_run {
        crate::job_configuration::redact_jira(run);
        crate::collection_schedule::describe_run(run);
    }
    Ok(Json(
        json!({"run":run,"events":events,"counts":counts,"sources":sources,"unresolved_references":unresolved,"previous_change_run":previous_change_run,"enhancements":enhancements,"parent_run":parent_run}),
    ))
}
#[derive(Deserialize, Default)]
pub struct ChangeFilter {
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
    offset: Option<i64>,
    after: Option<i64>,
    source: Option<String>,
    kind: Option<String>,
    q: Option<String>,
}
pub async fn changes(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Query(f): Query<ChangeFilter>,
) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false).await?;
    let filters = crate::table_query::parse(f.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        f.sort.as_deref(),
        &["source_id", "change_type", "name", "object_id"],
    )?;
    let data="jsonb_build_object('source_id',source_id,'change_type',change_type,'object_id',object_id,'name',coalesce(after_data->>'DisplayName',before_data->>'DisplayName',after_data->>'PrincipalDisplayName',before_data->>'PrincipalDisplayName',object_id))";
    let predicate = crate::table_query::predicate(data, "$6");
    let order = if f.sort.as_deref().is_none_or(str::is_empty) {
        // Keep the bound sort argument typed without serializing any evidence for an empty sort.
        "nullif($7::text,'')".to_owned()
    } else {
        crate::table_query::order(data, "$7", f.direction.as_deref())
    };
    let offset = f.offset.unwrap_or(0).clamp(0, 100000000);
    // Only authority bundles need run-relative row numbering. Ordinary collector
    // changes page directly by their durable sequence without sorting the run.
    let authority: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.runs WHERE id=$1 AND sources ?| ARRAY['entra_soa','exchange_soa']) OR EXISTS(SELECT 1 FROM collection.change_counts WHERE run_id=$1 AND source_id IN ('entra_soa','exchange_soa') AND count>0)"))
        .bind(id).fetch_one(&app.pool).await?;
    let changes = if authority {
        crate::collection_reporting::CHANGES
    } else {
        "WITH changes AS (SELECT id,id AS storage_id,run_id,source_id,object_id,change_type,before_data,after_data,created_at FROM collection.changes)"
    };

    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql(&format!("{}, page AS MATERIALIZED (SELECT c.* FROM changes c WHERE run_id=$1 AND id>$2 AND ($3='' OR source_id=$3) AND ($4='' OR change_type=$4) AND ($5='' OR strpos(lower(coalesce(after_data,before_data)::text),lower($5))>0) AND {predicate} ORDER BY {order},id LIMIT 101 OFFSET $8) SELECT to_jsonb(page) FROM page ORDER BY {order},id",changes))).bind(id).bind(if f.offset.is_some(){0}else{f.after.unwrap_or(0)}).bind(f.source.unwrap_or_default()).bind(f.kind.unwrap_or_default()).bind(f.q.unwrap_or_default()).bind(filters).bind(f.sort.unwrap_or_default()).bind(offset).fetch_all(&app.pool).await?;
    let more = rows.len() > 100;
    let rows: Vec<Value> = rows.into_iter().take(100).collect();
    Ok(Json(
        json!({"next_after":if f.offset.is_some(){if more {Some(json!(offset+100))}else{None}}else{rows.last().map(|r|r["id"].clone())},"rows":rows}),
    ))
}
pub(crate) async fn progress(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    stage: &str,
    processed: usize,
    total: usize,
    message: &str,
) -> Result<()> {
    let observed: Option<Value> = if crate::authority::is_source(source) {
        sqlx::query_scalar(&crate::tenants::sql(
            "SELECT record_progress FROM collection.plans WHERE run_id=$1 AND source_id=$2",
        ))
        .bind(run)
        .bind(source)
        .fetch_optional(pool)
        .await?
        .flatten()
    } else {
        None
    };
    let (processed, total) = observed
        .map(|p| {
            (
                p["checked"].as_u64().unwrap_or(0) as usize,
                p["discovered"].as_u64().unwrap_or(0) as usize,
            )
        })
        .unwrap_or((processed, total));
    let (processed, total) = if crate::defender::is_source(source) && stage == "Hydrating" {
        let counts:(i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id<>$3),coalesce((SELECT greatest(jsonb_array_length(inventory)-1,0) FROM collection.plans WHERE run_id=$1 AND source_id=$2),0)::bigint"))
            .bind(run).bind(source).bind(crate::defender::MANIFEST).fetch_one(pool).await?;
        (counts.0 as usize, counts.1 as usize)
    } else {
        (processed, total)
    };
    sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET stage=$2,source_id=$3,processed=$4,total=$5,message=$6,updated_at=now() WHERE id=$1")).bind(run).bind(stage).bind(source).bind(processed as i64).bind(total as i64).bind(message).execute(pool).await?;
    crate::collector_watchdog::progress();
    println!(
        "[{}] [{source}] {stage}: {processed}/{total} {message}",
        Utc::now().to_rfc3339()
    );
    if processed == 0 || processed == total {
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,$3,$4)",
        ))
        .bind(run)
        .bind(source)
        .bind(stage)
        .bind(message)
        .execute(pool)
        .await?;
    }
    Ok(())
}
pub async fn run(pool: &PgPool, id: Uuid) -> Result<()> {
    let _heartbeat = crate::collector_watchdog::start();
    let result = run_inner(pool, id).await;
    if std::env::var("KUBERNETES_SERVICE_HOST").is_ok()
        && result
            .as_ref()
            .err()
            .is_some_and(crate::collector_watchdog::recoverable)
    {
        crate::collector_watchdog::terminate(
            "Recoverable operation failure; see the retained run error",
        );
    }
    result
}
async fn run_inner(pool: &PgPool, id: Uuid) -> Result<()> {
    let Some(lock) = crate::collection_schedule::worker(pool, id).await? else {
        return Ok(());
    };
    let sources:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("UPDATE collection.runs SET status='Running',waiting_for=NULL,updated_at=now() WHERE id=$1 AND status IN ('Queued','Running','Failed') RETURNING sources")).bind(id).fetch_optional(pool).await?;
    sources.context("Run is missing or already complete")?;
    let mut waiting = false;
    let result: Result<()> = async {
        let configuration = crate::job_configuration::load(pool, id).await?;
        let sources = json!(configuration.sources);
        let tenant = tenant()?;
        let root = crate::tenants::staging_root()?.join(id.to_string());
        std::fs::create_dir_all(&root)?;
        match crate::collection_storage::cleanup_committed(pool).await {
            Ok(bytes) if bytes > 0 => println!("Released {bytes} bytes of committed-source staging files; database history and unfinished checkpoints retained"),
            Err(error) => eprintln!("Committed staging cleanup deferred: {error:#}"),
            _ => {},
        }
        let mut graph = crate::graph::Graph::new()?;
        for source in SOURCES {
            if !sources
                .as_array()
                .context("Invalid sources")?
                .iter()
                .any(|s| s == source)
            {
                println!("[{source}] Skipped: not requested; retained evidence remains available");
            }
        }
        for source in sources.as_array().context("Invalid run sources")? {
            let source = source.as_str().context("Invalid source ID")?;
            ensure!(source_available(source), "Unsupported source");
            ensure!(source!="shadow_ai","This legacy combined Defender run cannot be resumed. Start Defender for Cloud Apps and Defender for Endpoint as separate jobs; retained evidence is unchanged.");
            let source_guard=match crate::collection_schedule::source(pool,id,source,&tenant).await? {
                crate::collection_schedule::Source::Ready(guard)=>guard,
                crate::collection_schedule::Source::Reused=>continue,
                crate::collection_schedule::Source::Waiting=>{waiting=true;return Ok(());},
            };
            if crate::authority::is_source(source) {
                progress(
                    pool,
                    id,
                    source,
                    "Dependencies",
                    0,
                    0,
                    "Preparing enhancement from accepted directory inputs",
                )
                .await?;
                crate::enhancements::require_successful_parent(pool, id, source).await?;
            }
            if ["svr", "sdhc_guests"].contains(&source) {
                collect_jira(pool, id, &tenant, &root, source).await?;
            } else {
                graph.bind_calls(source, &configuration.profiles[source]["scope"])?;
                collect(pool, &mut graph, id, source, &tenant, &root).await?;
            }
            if source == "m365" {
                crate::m365_retention::prune(pool, id, &tenant).await?;
            }
            crate::collection_schedule::release(pool,id,source).await?;
            source_guard.commit().await?;
            if let Err(error) = crate::collection_storage::cleanup_source(&root,source) {
                eprintln!("Committed staging cleanup deferred for {source}: {error:#}");
            }
        }
        Ok(())
    }
    .await;
    if waiting {
        lock.commit().await?;
        return Ok(());
    }
    let (status, mut message) = match &result {
        Ok(()) => {
            let deferred: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(DISTINCT x.id) FROM collection.plans p CROSS JOIN LATERAL jsonb_array_elements_text(p.deferred_parent_ids) x(id) WHERE run_id=$1")).bind(id).fetch_one(pool).await?;
            (
                "Succeeded",
                if deferred == 0 {
                    "All selected sources committed".into()
                } else {
                    format!("All selected sources committed within their accepted prerequisite generations; {deferred} new applications deferred to the next enterprise-first delta")
                },
            )
        }
        Err(e) => (
            "Failed",
            if e.chain().any(|cause| {
                cause
                    .downcast_ref::<std::io::Error>()
                    .is_some_and(|io| io.raw_os_error() == Some(28))
            }) {
                format!("Collector staging storage is full (No space left on device). Expand the staging volume, then resume this run; completed partitions are retained. {e:#}")
            } else {
                format!("{e:#}")
            },
        ),
    };
    let unresolved_count: i64=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(sum(jsonb_array_length(unresolved_references)),0)::bigint FROM collection.plans WHERE run_id=$1")).bind(id).fetch_one(pool).await?;
    if result.is_ok() && unresolved_count > 0 {
        message.push_str(&format!("; {unresolved_count} unresolved references flagged for review and applicable prerequisite refresh; dependent enrichment is unknown"));
    }
    if result.is_err() {
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) SELECT id,source_id,'Failed', $2 FROM collection.runs WHERE id=$1")).bind(id).bind(&message).execute(pool).await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_connections SET last_error=$2,last_attempt_at=now() WHERE id=(SELECT source_id FROM collection.runs WHERE id=$1)")).bind(id).bind(&message).execute(pool).await?;
    }
    sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status=$2,message=$3,updated_at=now(),completed_at=now() WHERE id=$1")).bind(id).bind(status).bind(message).execute(pool).await?;
    if result.is_err() {
        crate::collection_schedule::failed(pool, id).await?;
    }
    lock.commit().await?;
    result
}
async fn collect_jira(
    pool: &PgPool,
    run: Uuid,
    tenant: &str,
    root: &std::path::Path,
    source: &str,
) -> Result<()> {
    use crate::jira::{Config, Jira};
    ensure!(
        ["svr", "sdhc_guests"].contains(&source),
        "Unsupported Jira source"
    );
    let guest = source == "sdhc_guests";
    let identity = if guest { "Id" } else { "SvrRequestKey" };
    ensure!(crate::tenants::current().is_none(), "Jira is DSUS-only");
    let configuration = crate::job_configuration::load(pool, run).await?;
    let frozen = &configuration.profiles[source]["connector"];
    let (config, version): (Config, i64) = if frozen.is_object() {
        (
            serde_json::from_value(frozen["configuration"].clone())?,
            frozen["version"]
                .as_i64()
                .context("Missing Jira profile revision")?,
        )
    } else {
        ensure!(configuration.legacy, "Jira job configuration is missing");
        let scope = sqlx::query(&crate::tenants::sql(
            "SELECT configuration,config_version FROM jira_run_configs WHERE run_id=$1",
        ))
        .bind(run)
        .fetch_one(pool)
        .await?;
        (
            serde_json::from_value(scope.get("configuration"))?,
            scope.get("config_version"),
        )
    };
    config.validate()?;
    // The queued run owns this full configuration, even after a newer version is saved.
    let batch: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT status FROM collection.batches WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(pool)
    .await?;
    if batch.as_deref() == Some("Committed") {
        progress(
            pool,
            run,
            source,
            "Skipped",
            0,
            0,
            "Already committed in this run",
        )
        .await?;
        return Ok(());
    }
    let path = root.join(format!("{source}.jsonl"));
    if batch.is_none() {
        let rows = sqlx::query(&crate::tenants::sql(
            "SELECT object_id,data FROM source_current_records WHERE source_id=$1 AND collection='Records'",
        ))
        .bind(source)
        .fetch_all(pool)
        .await?;
        let mut saved = BTreeMap::new();
        for row in rows {
            let key: String = row.get("object_id");
            let data: Value = row.get("data");
            ensure!(!key.is_empty() && data[identity].as_str().is_some_and(|s|s.eq_ignore_ascii_case(&key)),"Legacy Jira identity is missing or inconsistent; reconcile the seed before collecting");
            ensure!(
                saved.insert(key, data).is_none(),
                "Duplicate legacy Jira keys; reconcile the seed before collecting"
            );
        }
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,$3,imported_at,'[]','[]',$2,'{}' FROM source_documents WHERE id=$3 ON CONFLICT DO NOTHING")).bind(run).bind(VERSION).bind(source).execute(pool).await?;
        check_baseline(pool, run, source).await?;
        progress(
            pool,
            run,
            source,
            "Dependencies",
            0,
            0,
            "Resolving the current Key Vault secret and Jira filter",
        )
        .await?;
        let jira = Jira::new(&config).await?;
        let (jql, fields) = if guest {
            (crate::sdhc_guests::JQL.into(), crate::sdhc_guests::fields())
        } else {
            jira.scope(&config).await?
        };
        let frozen_end: chrono::DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT created_at FROM collection.runs WHERE id=$1",
        ))
        .bind(run)
        .fetch_one(pool)
        .await?;
        let prior: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT cursor FROM collection.checkpoints WHERE source_id=$1",
        ))
        .bind(source)
        .fetch_optional(pool)
        .await?
        .flatten();
        let prior: Value = prior
            .and_then(|v| serde_json::from_str(&v).ok())
            .unwrap_or(Value::Null);
        let lower = if !guest
            && prior["configuration_version"] == version
            && prior["resolved_jql"] == jql
        {
            prior["coverage_end_ms"].as_i64()
        } else {
            None
        };
        let end_ms = frozen_end.timestamp_millis() / 60000 * 60000;
        let query_jql = lower
            .map(|start| crate::jira::updated_range(&jql, start, end_ms))
            .transpose()?
            .unwrap_or_else(|| jql.clone());
        let mut in_scope = BTreeSet::new();
        if lower.is_some() {
            let mut next = None;
            let mut seen = BTreeSet::new();
            loop {
                let page = jira.identities(&jql, next.as_deref()).await?;
                for row in page["issues"]
                    .as_array()
                    .context("Jira identity page missing")?
                {
                    in_scope.insert(
                        row["key"]
                            .as_str()
                            .context("Jira key missing")?
                            .to_ascii_lowercase(),
                    );
                }
                if page["isLast"] == true {
                    break;
                }
                let token = page["nextPageToken"]
                    .as_str()
                    .context("Jira identity continuation missing")?
                    .to_owned();
                ensure!(
                    seen.insert(token.clone()) && seen.len() <= 10000,
                    "Invalid Jira identity continuation"
                );
                next = Some(token);
            }
        }
        progress(
            pool,
            run,
            source,
            "Enumerating",
            0,
            0,
            "Reading new and changed Jira evidence; retained records remain available",
        )
        .await?;
        let mut current = Vec::new();
        let mut next: Option<String> = None;
        let mut tokens = BTreeSet::new();
        let mut pages = 0;
        loop {
            pages += 1;
            ensure!(
                pages <= 10000,
                "Jira page limit exceeded; narrow the filter"
            );
            let page = jira.page(&query_jql, &fields, next.as_deref(), 100).await?;
            let rows = page["issues"]
                .as_array()
                .context("Jira search issues array missing")?;
            for row in rows {
                if guest {
                    current.extend(crate::sdhc_guests::collect_issue(&jira, &config, row).await?);
                    if current.len().is_multiple_of(10) {
                        progress(
                            pool,
                            run,
                            source,
                            "Hydrating",
                            current.len(),
                            0,
                            &format!(
                                "Reading SDHC tickets and attached guest forms; {} records shaped",
                                current.len()
                            ),
                        )
                        .await?;
                    }
                } else {
                    current.push(crate::jira::shape(row, &config, &fields)?);
                }
            }
            ensure!(current.len() <= 1_000_000, "Jira issue limit exceeded");
            progress(
                pool,
                run,
                source,
                "Hydrating",
                current.len(),
                0,
                &format!(
                    "Jira page {pages} read; {} matching requests shaped",
                    current.len()
                ),
            )
            .await?;
            match page["isLast"].as_bool() {
                Some(true) => break,
                Some(false) => {}
                None => anyhow::bail!("Jira search completion marker missing"),
            };
            let token = page["nextPageToken"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 20000)
                .context("Jira continuation token missing")?
                .to_string();
            ensure!(
                tokens.insert(token.clone()),
                "Jira continuation token repeated; incomplete scan discarded"
            );
            next = Some(token);
        }
        // Saved filter edits during pagination must not publish a mixed scope.
        if !guest && config.filter_id.is_some() {
            ensure!(
                jira.scope(&config).await?.0 == jql,
                "Jira saved filter changed during collection; retry the run"
            );
        }
        if lower.is_some() {
            let fetched: BTreeSet<String> = current
                .iter()
                .filter_map(|r| r[identity].as_str().map(str::to_ascii_lowercase))
                .collect();
            for key in &in_scope {
                if !fetched.contains(key)
                    && saved.get(key).is_none_or(|row| row["InFilter"] != true)
                {
                    if let Some(issue) = jira.issue(key).await? {
                        current.push(crate::jira::shape(&issue, &config, &fields)?);
                    }
                }
            }
        }
        let matched = current.len();
        let mut live_keys: BTreeSet<String> = current
            .iter()
            .filter_map(|v| v[identity].as_str().map(str::to_ascii_lowercase))
            .collect();
        if lower.is_some() {
            live_keys.extend(in_scope.iter().cloned());
            let changed_ids: BTreeSet<String> = current
                .iter()
                .filter_map(|v| v["IssueId"].as_str().map(str::to_owned))
                .collect();
            current.extend(
                saved
                    .iter()
                    .filter(|(key, row)| {
                        in_scope.contains(*key)
                            && !changed_ids.contains(row["IssueId"].as_str().unwrap_or(""))
                    })
                    .map(|(_, row)| row.clone()),
            );
        }
        let mut current = if guest {
            crate::sdhc_guests::reconcile(&saved, current)?
        } else {
            crate::jira::reconcile(&saved, current)?
        };
        let mut outside = 0;
        let mut unavailable = 0;
        for (key, row) in current.iter_mut() {
            if live_keys.contains(key) {
                continue;
            }
            let id = row["IssueId"]
                .as_str()
                .filter(|s| !s.is_empty())
                .unwrap_or(key)
                .to_owned();
            let readable = jira.issue(&id).await?.is_some();
            row["InFilter"] = json!(false);
            row["ScopeStatus"] = json!(if readable && guest {
                "NotInCurrentScan"
            } else if readable {
                "OutsideFilter"
            } else {
                "MissingOrInaccessible"
            });
            if readable {
                outside += 1;
            } else {
                unavailable += 1;
            }
        }
        let dependencies = if guest {
            json!({})
        } else {
            crate::jira::enrich(pool, &mut current).await?
        };
        sqlx::query(&crate::tenants::sql(
            "UPDATE collection.plans SET dependencies=$2 WHERE run_id=$1 AND source_id=$3",
        ))
        .bind(run)
        .bind(dependencies)
        .bind(source)
        .execute(pool)
        .await?;
        for row in current.values() {
            if guest {
                crate::sdhc_guests::validate(row)?;
            } else {
                crate::jira::validate(row)?;
            }
        }
        let evidence = json!({"site":config.site,"filter_id":if guest {None} else {config.filter_id.clone()},"resolved_jql":jql,"field_mapping":fields,"secret_version":jira.secret_version,"matched_count":matched,"outside_filter_count":outside,"unavailable_count":unavailable,"accepted_count":current.len(),"page_count":pages});
        sqlx::query(&crate::tenants::sql(
            "UPDATE jira_run_configs SET evidence=evidence || jsonb_build_object($3::text,$2::jsonb) WHERE run_id=$1",
        ))
        .bind(run)
        .bind(evidence).bind(source)
        .execute(pool)
        .await?;
        sqlx::query(&crate::tenants::sql("UPDATE collection.plans SET inventory=$2,changed_ids=$2 WHERE run_id=$1 AND source_id=$3")).bind(run).bind(json!(current.keys().collect::<Vec<_>>())).bind(source).execute(pool).await?;
        progress(
            pool,
            run,
            source,
            "Staging",
            0,
            current.len(),
            "Complete Jira scan accepted for staging; requests outside the filter remain flagged",
        )
        .await?;
        let mut file = std::fs::File::create(&path)?;
        for key in saved.keys().chain(current.keys()).collect::<BTreeSet<_>>() {
            if saved.get(key) == current.get(key) {
                continue;
            }
            let change = Change {
                version: VERSION,
                tenant_id: tenant.into(),
                source_id: source.into(),
                object_id: key.clone(),
                data: current.get(key).cloned(),
            };
            validate(&change, source, tenant)?;
            serde_json::to_writer(&mut file, &change)?;
            file.write_all(b"\n")?;
        }
        file.sync_all()?;
        let hash = staged_hash(&path)?;
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO collection.batches(run_id,source_id,sha256,cursor) VALUES($1,$4,$2,$3)",
        ))
        .bind(run)
        .bind(hash)
        .bind(
            json!({"configuration_version":version,"resolved_jql":jql,"coverage_end_ms":end_ms,"completed_scan_at":Utc::now().to_rfc3339()})
                .to_string(),
        )
        .bind(source)
        .execute(pool)
        .await?;
    }
    progress(
        pool,
        run,
        source,
        "Validating",
        0,
        0,
        "Verifying staged Jira identities and hash before transactional publication",
    )
    .await?;
    let batch = sqlx::query(&crate::tenants::sql(
        "SELECT sha256,cursor FROM collection.batches WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_one(pool)
    .await?;
    let hash: String = batch.get("sha256");
    let change_count = StagedChanges::open(&path, &hash, source, tenant)?
        .try_fold(0usize, |count, change| change.map(|_| count + 1))?;
    progress(
        pool,
        run,
        source,
        "Committing",
        0,
        change_count,
        "Publishing Jira evidence, differences and checkpoint together",
    )
    .await?;
    commit(
        pool,
        run,
        source,
        tenant,
        StagedChanges::open(&path, &hash, source, tenant)?,
        batch.get("cursor"),
        &batch.get::<String, _>("sha256"),
    )
    .await?;
    let accepted: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT count(*) FROM source_current_records WHERE source_id=$1 AND collection='Records'",
    ))
    .bind(source)
    .fetch_one(pool)
    .await?;
    progress(
        pool,
        run,
        source,
        "Completed",
        accepted as usize,
        accepted as usize,
        "Jira evidence committed; retained directory and portfolio data preserved",
    )
    .await?;
    Ok(())
}

async fn retained_record(pool: &PgPool, source: &str, id: &str) -> Result<Option<Value>> {
    Ok(sqlx::query_scalar(&crate::tenants::sql(
        "SELECT data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND object_id=$3",
    ))
    .bind(source)
    .bind(collection(source))
    .bind(id)
    .fetch_optional(pool)
    .await?)
}

fn write_change(
    file: &mut std::fs::File,
    change: &Change,
    source: &str,
    tenant: &str,
) -> Result<()> {
    validate(change, source, tenant)?;
    serde_json::to_writer(&mut *file, change)?;
    file.write_all(b"\n")?;
    Ok(())
}

// Called only when no collection.partitions checkpoint exists for this object.
// Never discard a completed partition or silently recover a bad saved hash.
fn discard_unfinished_partition(path: &std::path::Path) -> Result<bool> {
    let mut discarded = false;
    for candidate in [path.to_path_buf(), path.with_extension("partial")] {
        match std::fs::remove_file(&candidate) {
            Ok(()) => discarded = true,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => return Err(error.into()),
        }
    }
    Ok(discarded)
}

fn staged_hash(path: &std::path::Path) -> Result<String> {
    use std::io::Read;
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 65536];
    loop {
        let len = file.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        hash.update(&buffer[..len]);
    }
    Ok(format!("{:x}", hash.finalize()))
}

// Both preflight validation and publication use this iterator. Errors never mark
// a batch complete; independent publishers retain already committed receipts.
struct StagedChanges {
    reader: std::io::BufReader<std::fs::File>,
    hash: Sha256,
    expected: String,
    source: String,
    tenant: String,
    keys: BTreeSet<String>,
    done: bool,
}
impl StagedChanges {
    fn open(path: &std::path::Path, expected: &str, source: &str, tenant: &str) -> Result<Self> {
        Ok(Self {
            reader: std::io::BufReader::new(
                std::fs::File::open(path)
                    .context("Staged JSONL is missing; restore the durable batch before retry")?,
            ),
            hash: Sha256::new(),
            expected: expected.into(),
            source: source.into(),
            tenant: tenant.into(),
            keys: BTreeSet::new(),
            done: false,
        })
    }
}
impl Iterator for StagedChanges {
    type Item = Result<Change>;
    fn next(&mut self) -> Option<Self::Item> {
        if self.done {
            return None;
        }
        let result = (|| -> Result<Option<Change>> {
            let mut line = Vec::new();
            if self.reader.read_until(b'\n', &mut line)? == 0 {
                self.done = true;
                ensure!(
                    format!("{:x}", self.hash.clone().finalize()) == self.expected,
                    "Staged JSONL hash mismatch"
                );
                return Ok(None);
            }
            self.hash.update(&line);
            let change: Change = serde_json::from_slice(&line)?;
            validate(&change, &self.source, &self.tenant)?;
            ensure!(
                self.keys.insert(change.object_id.clone()),
                "Duplicate JSONL key"
            );
            Ok(Some(change))
        })();
        match result {
            Ok(Some(change)) => Some(Ok(change)),
            Ok(None) => None,
            Err(error) => {
                self.done = true;
                Some(Err(error))
            }
        }
    }
}

// Keep only identities for the partitioned collector. Full source payloads can
// exceed the worker limit before the first live request or during resume.
async fn retained_index(
    pool: &PgPool,
    source: &str,
    tenant: &str,
) -> Result<BTreeMap<String, Value>> {
    let metadata: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT metadata FROM source_documents WHERE id=$1",
    ))
    .bind(source)
    .fetch_one(pool)
    .await?;
    let saved = metadata["tenant_id"]
        .as_str()
        .filter(|s| !s.is_empty())
        .context("Seed is missing tenant provenance")?;
    ensure!(
        saved.eq_ignore_ascii_case(tenant),
        "Source tenant differs from workload tenant"
    );
    let rows = sqlx::query(&crate::tenants::sql(
        "SELECT object_id,CASE WHEN $1 IN ('assignments','provisioning','enterprise') THEN jsonb_build_object('ServicePrincipalId',data->'ServicePrincipalId') ELSE '{}'::jsonb END AS data FROM source_current_records WHERE source_id=$1 AND collection=$2",
    ))
    .bind(source)
    .bind(collection(source))
    .fetch_all(pool)
    .await?;
    let mut map = BTreeMap::new();
    for row in rows {
        let key: String = row.get("object_id");
        ensure!(
            map.insert(key, row.get("data")).is_none(),
            "Seed contains duplicate object IDs"
        );
    }
    Ok(map)
}
async fn collect(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    source: &str,
    tenant: &str,
    root: &std::path::Path,
) -> Result<()> {
    let saved = retained_index(pool, source, tenant).await?;
    let path = root.join(format!("{source}.jsonl"));
    let batch = sqlx::query(&crate::tenants::sql(
        "SELECT sha256,cursor,status FROM collection.batches WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(pool)
    .await?;
    if batch
        .as_ref()
        .is_some_and(|b| b.get::<String, _>("status") == "Committed")
    {
        progress(
            pool,
            run,
            source,
            "Skipped",
            0,
            0,
            "Already committed in this run",
        )
        .await?;
        return Ok(());
    }
    // Keep the Graph client here: device inventory chooses the Defender client
    // for machine/product reads, but software snapshots require Graph hunting.
    let inputs = match crate::collection_schedule::inputs(pool, run, source, tenant).await? {
        Some(inputs) => inputs,
        None => Inputs::load(pool, source, tenant).await?,
    };
    progress(pool,run,source,"Dependencies",0,inputs.rows.len(),"Accepted prerequisite generations verified; source facts will be shaped against these inputs").await?;
    if source == crate::jamf::SOURCE {
        return collect_jamf(pool, run, tenant, root, &inputs).await;
    }
    if batch.is_none() {
        let plan = sqlx::query(&crate::tenants::sql(
            "SELECT * FROM collection.plans WHERE run_id=$1 AND source_id=$2",
        ))
        .bind(run)
        .bind(source)
        .fetch_optional(pool)
        .await?;
        let (mut ids, changed, cursor): (BTreeSet<String>, BTreeSet<String>, Option<String>) =
            if let Some(plan) = plan {
                check_baseline(pool, run, source).await?;
                (
                    serde_json::from_value(plan.get("inventory"))?,
                    serde_json::from_value(plan.get("changed_ids"))?,
                    plan.get("cursor"),
                )
            } else {
                progress(
                    pool,
                    run,
                    source,
                    "Enumerating",
                    0,
                    0,
                    "Reading live object GUIDs; retained evidence remains available",
                )
                .await?;
                let defender_plan = if crate::defender::is_source(source) {
                    Some(crate::defender::plan(graph, pool, run, source, &inputs, tenant).await?)
                } else {
                    None
                };
                let inventory = if let Some(plan) = &defender_plan {
                    plan["Records"]
                        .as_object()
                        .context("Defender plan records missing")?
                        .keys()
                        .map(|id| json!({"id":id}))
                        .collect()
                } else if crate::device_inventory::is_source(source) {
                    crate::device_inventory::inventory(graph, source).await?
                } else if ["m365", "shadow_ai"].contains(&source)
                    || crate::authority::is_source(source)
                {
                    vec![json!({"id":source})]
                } else if let Some(inventory) = accepted_parent_inventory(source, &inputs)? {
                    inventory
                } else if source == "governance" {
                    let ids: BTreeSet<String> = inputs
                        .values("packages")
                        .flat_map(|p| contract::array(p, "ResourceRoles"))
                        .filter(|r| {
                            ["AadGroup", "AadApplication"]
                                .contains(&contract::text(r, "ResourceOriginSystem"))
                        })
                        .map(|r| contract::guid(r, "ResourceOriginId"))
                        .collect::<Result<_>>()?;
                    ids.into_iter().map(|id| json!({"id":id})).collect()
                } else if ["users", "enterprise", "groups", "entra_devices"].contains(&source) {
                    saved.keys().map(|id| json!({"id":id})).collect()
                } else {
                    graph
                        .pages(&format!("{}?$select=id", entity(source)))
                        .await?
                        .0
                };
                let mut ids = BTreeSet::new();
                for row in inventory {
                    let key = if source == crate::device_inventory::DEFENDER
                        || crate::defender::is_source(source)
                        || ["m365", "shadow_ai"].contains(&source)
                        || crate::authority::is_source(source)
                    {
                        row["id"]
                            .as_str()
                            .context("M365 inventory key missing")?
                            .to_owned()
                    } else {
                        guid(&row, "id")?
                    };
                    ensure!(ids.insert(key), "Duplicate inventory GUID");
                }
                let checkpoint = sqlx::query(&crate::tenants::sql("SELECT tenant_id,version,cursor FROM collection.checkpoints WHERE source_id=$1"),
        )
        .bind(source)
        .fetch_optional(pool)
        .await?;
                if let Some(c) = &checkpoint {
                    ensure!(
                        c.get::<String, _>("tenant_id") == tenant
                            && c.get::<i32, _>("version") <= VERSION,
                        "Checkpoint scope or schema differs"
                    );
                }
                let mut changed = ids.clone();
                let mut removals = BTreeSet::new();
                let mut cursor = defender_plan
                    .map(|p| serde_json::to_string(&p))
                    .transpose()?;
                if ["users", "enterprise", "groups", "entra_devices"].contains(&source) {
                    let old = checkpoint
                        .as_ref()
                        .and_then(|c| c.get::<Option<String>, _>("cursor"));
                    let first = format!("{}/delta", entity(source));
                    if old.is_none() {
                        ids.clear();
                    }
                    let (delta, next) = match graph.pages(old.as_deref().unwrap_or(&first)).await {
                        Err(e)
                            if old.is_some()
                                && e.downcast_ref::<crate::graph::GraphStatus>()
                                    .is_some_and(|e| e.0 == 410) =>
                        {
                            progress(pool,run,source,"Reconciling",0,0,"Graph cursor expired; reconciling a fresh delta before committing a replacement checkpoint").await?;
                            ids.clear();
                            graph.pages(&first).await?
                        }
                        result => result?,
                    };
                    ensure!(
                        next.is_some(),
                        "Delta enumeration did not finish with a deltaLink"
                    );
                    cursor = next;
                    for row in &delta {
                        let key = guid(row, "id")?;
                        if row.get("@removed").is_some() {
                            removals.insert(key.clone());
                            ids.remove(&key);
                        } else {
                            ids.insert(key);
                        }
                    }
                    changed = delta
                        .iter()
                        .filter(|r| r.get("@removed").is_none())
                        .map(|r| guid(r, "id"))
                        .collect::<Result<_>>()?;
                    if checkpoint
                        .as_ref()
                        .is_none_or(|c| c.get::<i32, _>("version") < VERSION)
                    {
                        changed = ids.clone();
                    }
                    changed.extend(ids.iter().filter(|id| !saved.contains_key(*id)).cloned());
                }

                sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,cursor,contract_version,dependencies,observed_removals) SELECT $1,$2,imported_at,$3,$4,$5,$6,$7,$8 FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(json!(ids)).bind(json!(changed)).bind(&cursor).bind(VERSION).bind(&inputs.versions).bind(json!(removals)).execute(pool).await?;
                (ids, changed, cursor)
            };
        if ["assignments", "provisioning"].contains(&source) {
            let deferred = contract::late_parents(&ids, &inputs, &saved)?;
            if !deferred.is_empty() {
                // A resumed v2 plan may have discovered late parents before this
                // gate existed. Keep every successful eligible partition intact.
                check_baseline(pool, run, source).await?;
                let cached: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id=ANY($3)")).bind(run).bind(source).bind(&deferred).fetch_one(pool).await?;
                ensure!(cached == 0, "Unaccepted parent already has a saved partition; cannot alter its scope automatically");
                for id in &deferred {
                    ids.remove(id);
                }
                sqlx::query(&crate::tenants::sql("UPDATE collection.plans SET inventory=$3,deferred_parent_ids=(SELECT coalesce(jsonb_agg(DISTINCT value),'[]') FROM jsonb_array_elements(deferred_parent_ids || $4::jsonb)) WHERE run_id=$1 AND source_id=$2")).bind(run).bind(source).bind(json!(ids)).bind(json!(deferred)).execute(pool).await?;
                progress(pool,run,source,"Dependencies",0,ids.len(),&format!("{} newly discovered parents are outside the accepted enterprise generation and deferred to the next enterprise delta. Saved eligible partitions are retained. Object IDs: {}",deferred.len(),deferred.join(", "))).await?;
            }
        }
        progress(
            pool,
            run,
            source,
            "Hydrating",
            0,
            ids.len(),
            "Retrieving changed details and current relationship evidence",
        )
        .await?;
        let mut current_keys = BTreeSet::new();
        // Rebuild uncommitted staging from verified partitions on every resume.
        // Only the finished, fsynced file receives a durable batch hash.
        let mut file = std::fs::File::create(&path)?;
        let activity = if source == "access" {
            crate::collection_activity::prepare(pool, graph, run, tenant, root, &inputs).await?
        } else {
            BTreeMap::new()
        };
        let enterprise_inputs = if source == "enterprise" {
            progress(
                pool,
                run,
                source,
                "Enriching",
                0,
                0,
                "Refreshing owned registrations and retained application audit evidence",
            )
            .await?;
            crate::collection_enrichment::enterprise_inputs(pool, graph, run, root).await?
        } else {
            Value::Null
        };
        let directory_audit =
            crate::collection_enrichment::directory_audit::prepare(pool, graph, run, source, root)
                .await?;
        let relationship_recipes = graph.graph_relationships.clone();
        let relationship_snapshots = match relationship_recipes.as_deref() {
            Some(recipes) if !recipes.is_empty() => {
                crate::collection_enrichment::relationship_snapshots(
                    pool, graph, run, source, root, recipes,
                )
                .await?
            }
            _ => Default::default(),
        };
        if source == "m365" {
            crate::m365_snapshots::prepare(pool, graph, run, root).await?;
            // Daily jobs capture D7; dated recovery is a separate explicit workflow.
        }
        let attribute_columns: Vec<Value> = if source == "users" {
            sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='users' AND collection='AttributeColumns'")).fetch_all(pool).await?
        } else {
            Vec::new()
        };
        let ids = ids.into_iter().collect::<Vec<_>>();
        let defender_plan: Value = if crate::defender::is_source(source) {
            serde_json::from_str(cursor.as_deref().context("Defender frozen plan missing")?)?
        } else {
            Value::Null
        };
        let chunk_size =
            if crate::defender::is_source(source) || source == crate::device_inventory::DEFENDER {
                1
            } else {
                8
            };
        for (chunk_index, chunk) in ids.chunks(chunk_size).enumerate() {
            if crate::defender::is_source(source) {
                let item = &defender_plan["Records"][&chunk[0]];
                progress(
                    pool,
                    run,
                    source,
                    "Hydrating",
                    chunk_index,
                    ids.len(),
                    &format!(
                        "{} {}: {} {}",
                        if item.get("_ReuseHash").is_some() {
                            "Reusing accepted"
                        } else {
                            "Reading"
                        },
                        source,
                        chunk[0],
                        contract::text(item, "DisplayName")
                    ),
                )
                .await?;
            }
            let id = &chunk[0];
            let reference = &defender_plan["Records"][id];
            if chunk.len() == 1 && reference.get("_ReuseHash").is_some() {
                crate::interval_reuse::checkpoint(
                    pool,
                    run,
                    source,
                    tenant,
                    id,
                    reference,
                    &root.join(format!("{source}-{id}.jsonl")),
                )
                .await?;
                ensure!(
                    current_keys.insert(id.clone()),
                    "Duplicate accepted interval identity"
                );
                progress(
                    pool,
                    run,
                    source,
                    "Hydrating",
                    chunk_index + 1,
                    ids.len(),
                    "Verified retained interval; no evidence replay",
                )
                .await?;
                continue;
            }
            graph.authenticate().await?;
            let work=chunk.iter().map(|id| {
                let defender_plan=&defender_plan;let inputs=&inputs;let activity=&activity;let enterprise_inputs=&enterprise_inputs;let directory_audit=&directory_audit;let relationship_recipes=relationship_recipes.as_deref();let relationship_snapshots=&relationship_snapshots;let mut client=graph.clone();let changed=changed.contains(id);let attribute_columns=&attribute_columns;
                async move {
                    let result: Result<BTreeMap<String,Value>> = async {
                    let filename=root.join(format!("{source}-{id}.jsonl"));
                    let cached:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT sha256 FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id=$3")).bind(run).bind(source).bind(id).fetch_optional(pool).await?;
                    let rows=if let Some(hash)=cached {
                        let bytes=std::fs::read(&filename)?;
                        ensure!(format!("{:x}",Sha256::digest(&bytes))==hash,"Hydration partition hash mismatch");
                        let cached: Value = serde_json::from_slice(&bytes)?;
                        if let Some(reference) = cached.get("_AcceptedPartition") {
                            ensure!(reference == &defender_plan["Records"][id] && reference.get("_ReuseHash").is_some(), "Accepted partition reference differs from the frozen plan");
                            BTreeMap::from([(id.clone(),crate::defender::partition(&mut client,pool,run,source,id,defender_plan).await?)])
                        } else { serde_json::from_value::<BTreeMap<String,Value>>(cached)? }
                    } else {
                        // Only a durable partition hash certifies completion. A
                        // killed worker may leave a partial or unpublished file;
                        // abandon it and restart this object's read from page one.
                        if discard_unfinished_partition(&filename)? {
                            let message=format!("Discarded unfinished partition {id}; restarting its read from the beginning. Completed partitions are retained.");
                            sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,'Hydrating',$3)"))
                                .bind(run).bind(source).bind(&message).execute(pool).await?;
                            println!("[{source}] {message}");
                        }
                        let mut previous = if crate::defender::is_source(source) || ["m365","access","governance","shadow_ai"].contains(&source) {
                            None // These collectors use prerequisite inputs, not the previous payload.
                        } else { retained_record(pool,source,id).await? };
                        if source=="users" {if let Some(previous)=&mut previous {previous["_SeedAttributeColumns"]=json!(attribute_columns.iter().filter_map(|v|v["Value"].as_str()).collect::<Vec<_>>());}}
                        let mut resource_notes = Vec::new();
                        let mut rows=if crate::defender::is_source(source) {BTreeMap::from([(id.clone(),crate::defender::partition(&mut client,pool,run,source,id,defender_plan).await?)])}else if crate::authority::is_source(source) {BTreeMap::from([(id.clone(),crate::authority::collect(source, &mut client, inputs, previous.as_ref(), pool, run).await?)])}else if source=="access" {BTreeMap::from([(id.clone(),activity.get(id).context("Activity application mapping missing")?.clone())])}else if source=="governance" {BTreeMap::from([(id.clone(),crate::collection_enrichment::governance(id,inputs)?)])}else if source=="shadow_ai" {BTreeMap::from([(id.clone(),crate::shadow_ai::collect(&mut client, &crate::shadow_ai::run_selection(pool,run).await?).await?)])}else if source=="m365" {BTreeMap::from([(id.clone(),crate::m365::collect(&mut client, inputs).await?)])}else{partition(&mut client,source,id,previous.as_ref(),changed,&mut resource_notes).await?};
                        if source=="m365" {if let Some(previous)=retained_record(pool,source,id).await? {for data in rows.values_mut(){crate::m365::preserve_unavailable(data,&previous);}}}
                        for data in rows.values_mut() { inputs.enrich(source,data)?; }
                        if source=="enterprise" {for data in rows.values_mut(){crate::collection_enrichment::enterprise(data,enterprise_inputs)?;}}
                        if !directory_audit.is_null() {
                            if let Some(data) = rows.get_mut(id) {
                                crate::collection_enrichment::directory_audit::project(data, previous.as_ref(), id, directory_audit);
                            }
                        }
                        if let Some(recipes) = relationship_recipes {
                            for (key, data) in &mut rows {
                                crate::collection_enrichment::relationships::project(data, key, recipes, relationship_snapshots);
                            }
                        }
                        for (key,data) in &rows {validate(&Change{version:VERSION,tenant_id:tenant.into(),source_id:source.into(),object_id:key.clone(),data:Some(data.clone())},source,tenant)?;}
                        // Accepted history already lives durably in PostgreSQL. Store
                        // only its frozen, verified reference instead of duplicating
                        // up to 180 days of payloads on the staging volume each run.
                        let mut bytes = if defender_plan["Records"][id].get("_ReuseHash").is_some() {
                            serde_json::to_vec(&json!({"_AcceptedPartition":defender_plan["Records"][id]}))?
                        } else { serde_json::to_vec(&rows)? };
                        bytes.push(b'\n');
                        let temporary=filename.with_extension("partial");
                        let mut file=std::fs::File::create(&temporary)?;file.write_all(&bytes)?;file.sync_all()?;
                        drop(file);
                        std::fs::rename(&temporary,&filename)?;
                        let mut checkpoint = pool.begin().await?;
                        for message in resource_notes {
                            sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,'Warning',$3)"))
                                .bind(run).bind(source).bind(&message).execute(&mut *checkpoint).await?;
                            println!("[{source}] Warning: {message}");
                        }
                        sqlx::query(&crate::tenants::sql("INSERT INTO collection.partitions(run_id,source_id,object_id,sha256) VALUES($1,$2,$3,$4)")).bind(run).bind(source).bind(id).bind(format!("{:x}",Sha256::digest(&bytes))).execute(&mut *checkpoint).await?;
                        checkpoint.commit().await?;
                        rows
                    };
                    Ok::<_,anyhow::Error>(rows)
                    }.await;
                    result.with_context(||format!("{source} object {id} failed; saved successful partitions will be reused on resume"))
                }
            });
            for rows in futures_util::future::try_join_all(work).await? {
                for (id, row) in rows {
                    ensure!(
                        current_keys.insert(id.clone()),
                        "Duplicate object ID across hydration partitions"
                    );
                    let mut previous = retained_record(pool, source, &id).await?;
                    if crate::device_inventory::is_source(source)
                        || source == crate::entra_devices::SOURCE
                    {
                        if let Some(previous) = &mut previous {
                            crate::device_inventory::canonicalize(previous);
                        }
                    }
                    if previous.as_ref() != Some(&row) {
                        let change = Change {
                            version: VERSION,
                            tenant_id: tenant.into(),
                            source_id: source.into(),
                            object_id: id,
                            data: Some(row),
                        };
                        write_change(&mut file, &change, source, tenant)?;
                    }
                }
            }
            progress(
                pool,
                run,
                source,
                "Hydrating",
                ((chunk_index + 1) * chunk_size).min(ids.len()),
                ids.len(),
                &format!(
                    "{} partition {} complete; successful reads are retained for resume",
                    source,
                    chunk.last().unwrap()
                ),
            )
            .await?;
        }
        progress(
            pool,
            run,
            source,
            "Staging",
            0,
            current_keys.len(),
            "Writing durable JSONL differences",
        )
        .await?;
        for key in saved.keys().filter(|key| {
            !current_keys.contains(*key)
                && !crate::defender::is_source(source)
                && source != "access"
        }) {
            let change = Change {
                version: VERSION,
                tenant_id: tenant.into(),
                source_id: source.into(),
                object_id: key.clone(),
                data: None,
            };
            write_change(&mut file, &change, source, tenant)?;
        }
        file.sync_all()?;
        let hash = staged_hash(&path)?;
        let publication_metadata = if directory_audit.is_null() {
            json!({})
        } else {
            json!({"DirectoryAuditCoverage":directory_audit["coverage"]})
        };
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO collection.batches(run_id,source_id,sha256,cursor,publication_metadata) VALUES($1,$2,$3,$4,$5)",
        ))
        .bind(run)
        .bind(source)
        .bind(hash)
        .bind(cursor)
        .bind(publication_metadata)
        .execute(pool)
        .await?;
    }
    progress(
        pool,
        run,
        source,
        "Validating",
        0,
        0,
        "Checking JSONL hash, schema, identities and dependency shapes",
    )
    .await?;
    let batch = sqlx::query(&crate::tenants::sql(
        "SELECT sha256,cursor FROM collection.batches WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_one(pool)
    .await?;
    let hash: String = batch.get("sha256");
    let record_count = StagedChanges::open(&path, &hash, source, tenant)?
        .try_fold(0usize, |count, change| change.map(|_| count + 1))?;
    let published: i64 = if crate::collection_publish::independent(source) {
        sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.batches b CROSS JOIN LATERAL jsonb_object_keys(b.publication_receipts) r WHERE b.run_id=$1 AND b.source_id=$2"))
            .bind(run).bind(source).fetch_one(pool).await?
    } else {
        0
    };
    progress(
        pool,
        run,
        source,
        "Committing",
        published as usize,
        record_count,
        "Saving collected evidence",
    )
    .await?;
    commit(
        pool,
        run,
        source,
        tenant,
        StagedChanges::open(&path, &hash, source, tenant)?,
        batch.get("cursor"),
        &batch.get::<String, _>("sha256"),
    )
    .await?;
    progress(
        pool,
        run,
        source,
        "Completed",
        record_count,
        record_count,
        "Accepted evidence and delta checkpoint committed",
    )
    .await?;
    Ok(())
}

/// Jamf's full read has no delta token. Persist each validated device and its
/// receipt together, and only advance source coverage after a complete scan.
async fn collect_jamf(
    pool: &PgPool,
    run: Uuid,
    tenant: &str,
    root: &std::path::Path,
    inputs: &Inputs,
) -> Result<()> {
    let config = crate::collector_scope::jamf_run_config(pool, run).await?;
    let client = crate::jamf::Client::new(pool, config).await?;
    collect_jamf_client(pool, run, tenant, root, inputs, client).await
}
async fn collect_jamf_client(
    pool: &PgPool,
    run: Uuid,
    tenant: &str,
    root: &std::path::Path,
    inputs: &Inputs,
    client: crate::jamf::Client,
) -> Result<()> {
    let source = crate::jamf::SOURCE;
    let config = client.config.clone();
    ensure!(
        config.enabled && config.tenant_id.to_string() == tenant,
        "Jamf is disabled or belongs to another directory"
    );
    crate::jamf_service::freeze(pool, run, &config).await?;
    let fingerprint = config.fingerprint();
    let saved_plan: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT inventory FROM collection.plans WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(pool)
    .await?;
    let ids: BTreeSet<String> = if let Some(plan) = saved_plan {
        serde_json::from_value(plan)?
    } else {
        progress(
            pool,
            run,
            source,
            "Enumerating",
            0,
            0,
            "Reading Jamf computer IDs",
        )
        .await?;
        let ids = client.inventory().await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,cursor,contract_version,dependencies,observed_removals) SELECT $1,$2,imported_at,$3,$3,$4,$5,$6,'[]' FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(json!(ids)).bind(&fingerprint).bind(VERSION).bind(&inputs.versions).execute(pool).await?;
        ids
    };
    check_baseline(pool, run, source).await?;
    let mut ordinal = crate::collection_store::max_ordinal(pool, source).await?;
    let mut missing = 0;
    for (position, id) in ids.iter().enumerate() {
        let received: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM jamf_receipts WHERE run_id=$1 AND object_id=$2)",
        ))
        .bind(run)
        .bind(id)
        .fetch_one(pool)
        .await?;
        if !received {
            let filename = root.join(format!("{source}-{id}.jsonl"));
            let cached:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT sha256 FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id=$3")).bind(run).bind(source).bind(id).fetch_optional(pool).await?;
            let mut data = if let Some(hash) = cached {
                let bytes = std::fs::read(&filename)?;
                ensure!(
                    format!("{:x}", Sha256::digest(&bytes)) == hash,
                    "Jamf saved partition hash mismatch"
                );
                serde_json::from_slice::<Value>(&bytes)?
            } else {
                let Some(mut data) = client.device(id).await? else {
                    missing += 1;
                    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,'Resource unavailable',$3)")).bind(run).bind(source).bind(format!("Jamf computer {id} returned 404; previous evidence retained and other computers continue. Resume to resolve this resource.")).execute(pool).await?;
                    continue;
                };
                inputs.enrich(source, &mut data)?;
                let bytes = serde_json::to_vec(&data)?;
                let mut file = std::fs::File::create(filename.with_extension("partial"))?;
                file.write_all(&bytes)?;
                file.sync_all()?;
                drop(file);
                std::fs::rename(filename.with_extension("partial"), &filename)?;
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.partitions(run_id,source_id,object_id,sha256) VALUES($1,$2,$3,$4)")).bind(run).bind(source).bind(id).bind(format!("{:x}",Sha256::digest(&bytes))).execute(pool).await?;
                data
            };
            if let Some(old) = retained_record(pool, source, id).await? {
                crate::jamf::retain_optional_health(&mut data, &old);
                if data["InstalledSoftware"] == old["InstalledSoftware"] {
                    data["SoftwareCollectedAt"] = old["SoftwareCollectedAt"].clone();
                }
            }
            let change = Change {
                version: VERSION,
                tenant_id: tenant.into(),
                source_id: source.into(),
                object_id: id.clone(),
                data: Some(data),
            };
            validate(&change, source, tenant)?;
            check_baseline(pool, run, source).await?;
            let mut tx = pool.begin().await?;
            let prefix = crate::tenants::current()
                .map(|t| format!("{}_", t.code.to_ascii_lowercase()))
                .unwrap_or_default();
            sqlx::query(&crate::tenants::sql(
                "SELECT public.begin_device_publication('public',$1)",
            ))
            .bind(&prefix)
            .execute(&mut *tx)
            .await?;
            apply_change(&mut tx, run, source, tenant, &change, &mut ordinal).await?;
            flush_device_publication(&mut tx, source).await?;
            sqlx::query(&crate::tenants::sql(
                "INSERT INTO jamf_receipts(run_id,object_id,digest) VALUES($1,$2,$3)",
            ))
            .bind(run)
            .bind(id)
            .bind(crate::software_inventory::key(&json!(change)))
            .execute(&mut *tx)
            .await?;
            sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=metadata || jsonb_build_object('collection_status','Partial','CollectionStatus','Partial','PublishingRun',$2::text) WHERE id=$1")).bind(source).bind(run.to_string()).execute(&mut *tx).await?;
            sqlx::query(&crate::tenants::sql("UPDATE source_connections SET observation=coalesce(observation,'{}')||jsonb_build_object('collection_status','Partial','publishing_run',$2::text),last_attempt_at=now() WHERE id=$1")).bind(source).bind(run.to_string()).execute(&mut *tx).await?;
            tx.commit().await?;
        }
        progress(
            pool,
            run,
            source,
            "Committing",
            position + 1,
            ids.len(),
            "Saving Jamf computers; completed devices have durable resume receipts",
        )
        .await?;
    }
    // Reconcile membership without discarding device receipts or changing the
    // frozen configuration/prerequisites. A changed scan never retires evidence.
    // Resume uses the revised complete ID set and again verifies completeness.
    let confirmed = client.inventory().await?;
    if confirmed != ids {
        let mut tx = pool.begin().await?;
        sqlx::query(&crate::tenants::sql("UPDATE collection.plans SET inventory=$3,changed_ids=$3 WHERE run_id=$1 AND source_id=$2")).bind(run).bind(source).bind(json!(confirmed)).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,'Membership changed','Complete membership read changed; resume will reconcile the new ID set while retaining committed receipts. No removals accepted.')")).bind(run).bind(source).execute(&mut *tx).await?;
        tx.commit().await?;
        anyhow::bail!("Jamf membership changed during collection; resume the revised membership plan. Devices and checkpoints retained; no removals accepted");
    }
    ensure!(missing==0,"{missing} Jamf computers were unavailable; other devices committed. Previous completed coverage retained; resume unresolved resources");
    let previous_cursor: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT cursor FROM collection.checkpoints WHERE source_id=$1 AND tenant_id=$2",
    ))
    .bind(source)
    .bind(tenant)
    .fetch_optional(pool)
    .await?
    .flatten();
    {
        let receipts: Vec<String> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT object_id FROM jamf_receipts WHERE run_id=$1",
        ))
        .bind(run)
        .fetch_all(pool)
        .await?;
        let receipts: BTreeSet<String> = receipts.into_iter().collect();
        let saved = retained_index(pool, source, tenant).await?;
        for id in saved.keys().filter(|id| {
            !ids.contains(*id)
                && (previous_cursor.as_deref() == Some(&fingerprint) || receipts.contains(*id))
        }) {
            let mut tx = pool.begin().await?;
            let prefix = crate::tenants::current()
                .map(|t| format!("{}_", t.code.to_ascii_lowercase()))
                .unwrap_or_default();
            sqlx::query(&crate::tenants::sql(
                "SELECT public.begin_device_publication('public',$1)",
            ))
            .bind(prefix)
            .execute(&mut *tx)
            .await?;
            apply_change(
                &mut tx,
                run,
                source,
                tenant,
                &Change {
                    version: VERSION,
                    tenant_id: tenant.into(),
                    source_id: source.into(),
                    object_id: id.clone(),
                    data: None,
                },
                &mut ordinal,
            )
            .await?;
            flush_device_publication(&mut tx, source).await?;
            tx.commit().await?;
        }
    }
    check_baseline(pool, run, source).await?;
    let hash = crate::software_inventory::key(&json!([fingerprint, ids]));
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256,cursor) VALUES($1,$2,$3,$4) ON CONFLICT(run_id,source_id) DO NOTHING")).bind(run).bind(source).bind(&hash).bind(&fingerprint).execute(pool).await?;
    finish_source(
        pool.begin().await?,
        run,
        source,
        tenant,
        Some(fingerprint),
        &hash,
    )
    .await?;
    progress(
        pool,
        run,
        source,
        "Completed",
        ids.len(),
        ids.len(),
        "Jamf inventory reconciled; net changes and coverage saved",
    )
    .await?;
    Ok(())
}

async fn partition(
    graph: &mut crate::graph::Graph,
    source: &str,
    id: &str,
    old: Option<&Value>,
    changed: bool,
    resource_notes: &mut Vec<String>,
) -> Result<BTreeMap<String, Value>> {
    let mut current = BTreeMap::new();
    if crate::device_inventory::is_source(source) || source == crate::entra_devices::SOURCE {
        let result = if source == crate::entra_devices::SOURCE {
            crate::entra_devices::collect(graph, id, old, changed)
                .await
                .map(Some)
        } else {
            crate::device_inventory::collect(graph, source, id).await
        };
        match result {
            Ok(Some(mut data)) => {
                crate::device_inventory::canonicalize(&mut data);
                if let Some(old)=old {
                    let mut canonical=old.clone();crate::device_inventory::canonicalize(&mut canonical);let old=&canonical;
                    if data["InstalledSoftware"]==old["InstalledSoftware"] && data["SoftwareInventory"]==old["SoftwareInventory"] && data.get("SoftwareCollectedAt").is_some() {data["SoftwareCollectedAt"]=old["SoftwareCollectedAt"].clone();}
                }
                current.insert(id.to_owned(), data);
            }
            Ok(None) => resource_notes.push(format!("Resource {id} was not found during hydration; recorded as absent using the shared removal flow. Collection continued.")),
            Err(error) if graph_object_not_found(&error) => {
                // An enrichment/child 404 does not prove that its parent was
                // deleted. Preserve accepted data with its original timestamps.
                if let Some(previous) = old { current.insert(id.to_owned(), previous.clone()); }
                resource_notes.push(format!("Resource {id}: {error:#}. This resource's refresh was skipped; {}. Collection continued.", if old.is_some() { "last accepted evidence retained" } else { "no prior evidence; resource remains uncollected" }));
            }
            Err(error) => return Err(error),
        }
    } else if source == "assignments" {
        let raw = graph
            .get(&format!(
                "servicePrincipals/{id}?$select=id,appId,displayName,appRoles"
            ))
            .await?;
        let rows = graph
            .pages(&format!("servicePrincipals/{id}/appRoleAssignedTo"))
            .await?
            .0;
        for assignment in rows {
            let mut record = normalized(&assignment);
            let key = assignment["id"]
                .as_str()
                .context("Assignment ID missing")?
                .to_owned();
            record["AppRoleAssignmentId"] = json!(key);
            record["ServicePrincipalId"] = json!(id);
            record["ApplicationObjectId"] = json!(id);
            record["ApplicationDisplayName"] = raw["displayName"].clone();
            record["AppId"] = raw["appId"].clone();
            record["AssignmentCreatedDateTime"] = assignment["createdDateTime"].clone();
            if assignment["principalType"] == "Group" {
                record["GroupObjectId"] = assignment["principalId"].clone();
                record["GroupDisplayName"] = assignment["principalDisplayName"].clone();
            }
            if let Some(role) = raw["appRoles"]
                .as_array()
                .and_then(|a| a.iter().find(|r| r["id"] == assignment["appRoleId"]))
            {
                record["AppRoleDisplayName"] = role["displayName"].clone();
                record["AppRoleValue"] = role["value"].clone();
            }
            ensure!(
                current.insert(key, record).is_none(),
                "Duplicate opaque assignment ID"
            );
        }
    } else {
        let data = hydrate(graph, source, id, old, changed).await?;
        if let Some(data) = data {
            current.insert(id.to_owned(), data);
        }
    }
    Ok(current)
}
async fn check_baseline(pool: &PgPool, run: Uuid, source: &str) -> Result<()> {
    let matches:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT p.base_imported_at=d.imported_at AND c.enabled AND (d.metadata->>'PublishingRun' IS NULL OR d.metadata->>'PublishingRun'=$1::text) FROM collection.plans p JOIN source_documents d ON d.id=p.source_id JOIN source_connections c ON c.id=d.id WHERE p.run_id=$1 AND p.source_id=$2")).bind(run).bind(source).fetch_one(pool).await?;
    ensure!(matches,"Source generation changed or another run has unfinished publication. Resume the owning run before starting a replacement");
    let plan=sqlx::query(&crate::tenants::sql("SELECT contract_version,dependencies FROM collection.plans WHERE run_id=$1 AND source_id=$2")).bind(run).bind(source).fetch_one(pool).await?;
    ensure!(
        plan.get::<i32, _>("contract_version") == VERSION,
        "Staged plan uses an older shaping contract; start a new run"
    );
    let dependencies: Value = plan.get("dependencies");
    // Jira records its own optional enrichment generations and validates them below.
    // Ignore generic snapshots left by the earlier scheduler for these sources.
    let frozen:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT inputs->'versions' FROM collection.input_snapshots WHERE run_id=$1 AND source_id=$2 AND source_id NOT IN ('svr','sdhc_guests')"))
        .bind(run).bind(source).fetch_optional(pool).await?;
    if let Some(versions) = frozen {
        ensure!(
            versions == dependencies,
            "Frozen prerequisite versions differ from the plan"
        );
        return Ok(());
    }
    for (dep, generation) in dependencies
        .as_object()
        .context("Invalid dependency manifest")?
    {
        let current:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT imported_at::text FROM source_documents d JOIN source_connections c ON c.id=d.id WHERE d.id=$1 AND c.enabled AND d.metadata->>'collection_status'='Complete'")).bind(dep).fetch_optional(pool).await?;
        ensure!(current.as_deref()==generation.as_str(),"Dependency {dep} changed or became unavailable; start a new run before publishing enrichment");
    }
    Ok(())
}
async fn hydrate(
    graph: &mut crate::graph::Graph,
    source: &str,
    id: &str,
    old: Option<&Value>,
    changed: bool,
) -> Result<Option<Value>> {
    let mut data = old.cloned().unwrap_or_else(|| json!({}));
    if changed || old.is_none() {
        let select = if source == "enterprise" {
            "?$select=id,appId,displayName,description,notes,appOwnerOrganizationId,servicePrincipalType,accountEnabled,publisherName,preferredSingleSignOnMode,signInAudience,tags,createdDateTime,homepage,loginUrl,logoutUrl,replyUrls,samlMetadataUrl,samlSingleSignOnSettings,servicePrincipalNames,appRoles"
        } else if source == "groups" {
            "?$select=id,displayName,description,mail,mailNickname,mailEnabled,securityEnabled,groupTypes,proxyAddresses,visibility,classification,createdDateTime,renewedDateTime,expirationDateTime,resourceProvisioningOptions,resourceBehaviorOptions,membershipRule,membershipRuleProcessingState,onPremisesSyncEnabled,onPremisesLastSyncDateTime,onPremisesSecurityIdentifier,onPremisesDomainName,onPremisesNetBiosName,onPremisesSamAccountName,preferredDataLocation,preferredLanguage,assignedLicenses,isAssignableToRole,securityIdentifier"
        } else {
            ""
        };
        let raw = match graph.get(&format!("{}/{id}{select}", entity(source))).await {
            Ok(raw) => raw,
            Err(error) if graph_object_not_found(&error) => return Ok(None),
            Err(error) => return Err(error),
        };
        ensure!(
            guid(&raw, "id")? == id,
            "Graph hydration returned another object"
        );
        data.as_object_mut()
            .unwrap()
            .extend(normalized(&raw).as_object().unwrap().clone());
    }
    match source {
        "users" => {
            // DSUS retains its custom-attribute contract; other workspaces use directory facts.
            let custom_attributes = crate::tenants::custom_attributes_enabled();
            let extra = if custom_attributes {
                ",customSecurityAttributes"
            } else {
                ""
            };
            let raw = match graph
                    .get(&format!("users/{id}?$select=id,createdDateTime,accountEnabled,displayName,userPrincipalName,department,jobTitle,mail,proxyAddresses,mailNickname,userType,usageLocation,assignedLicenses,onPremisesImmutableId,onPremisesLastSyncDateTime,onPremisesSecurityIdentifier,onPremisesSyncEnabled{extra}"))
                .await
            {
                Ok(raw) => raw,
                Err(error) if graph_object_not_found(&error) => return Ok(None),
                Err(error) => return Err(error),
            };
            ensure!(
                guid(&raw, "id")? == id,
                "User attribute response has a different identity"
            );
            if raw["accountEnabled"] == false {
                return Ok(None);
            }
            ensure!(
                raw["accountEnabled"].is_boolean(),
                "User enabled scope was not returned"
            );
            let prior_keys = data["_CustomAttributeNames"]
                .as_array()
                .or_else(|| data["_SeedAttributeColumns"].as_array())
                .cloned()
                .unwrap_or_default();
            for key in prior_keys.iter().filter_map(Value::as_str) {
                if !["Id", "DisplayName", "UserPrincipalName", "Department"].contains(&key) {
                    data.as_object_mut().unwrap().remove(key);
                }
            }
            data.as_object_mut()
                .unwrap()
                .remove("_SeedAttributeColumns");
            data.as_object_mut()
                .unwrap()
                .extend(normalized(&raw).as_object().unwrap().clone());
            if custom_attributes {
                let attrs = raw
                    .get("customSecurityAttributes")
                    .context("Custom attribute permission/shape gate failed")?;
                data["CustomSecurityAttributes"] = attrs.clone();
                let mut attribute_names = BTreeSet::new();
                for (_, set) in attrs.as_object().into_iter().flatten() {
                    for (key, value) in set.as_object().into_iter().flatten() {
                        if !key.contains('@')
                            && !["Id", "DisplayName", "UserPrincipalName", "ProxyAddresses"]
                                .contains(&key.as_str())
                        {
                            attribute_names.insert(key.clone());
                            let text = match value {
                                Value::Null => String::new(),
                                Value::String(s) => s.clone(),
                                Value::Array(a) => a
                                    .iter()
                                    .map(|v| {
                                        v.as_str()
                                            .map(str::to_owned)
                                            .unwrap_or_else(|| v.to_string())
                                    })
                                    .collect::<Vec<_>>()
                                    .join("; "),
                                _ => value.to_string(),
                            };
                            data[key] = json!(if text == "no-mgmt-chain" {
                                String::new()
                            } else {
                                text
                            });
                        }
                    }
                }
                data["_CustomAttributeNames"] = json!(attribute_names);
                crate::collection_enrichment::manager(&mut data);
            } else {
                data["CustomSecurityAttributes"] = Value::Null;
                data["CustomSecurityAttributeCollectionStatus"] =
                    json!("NotApplicable: DSUS-only enrichment");
                data["_CustomAttributeNames"] = json!([]);
                // Target tenants have no DSUS custom attributes. Manager is optional Graph
                // relationship evidence: a null or omitted expansion is a valid unassigned
                // manager, while an unreadable or malformed expansion must not discard the
                // already-hydrated directory user.
                let expansion = match graph
                    .pages(&format!("users?$filter=id%20eq%20'{id}'&$select=id&$expand=manager($select=id,displayName,userPrincipalName)"))
                    .await
                {
                    Ok((rows, _)) => rows
                        .into_iter()
                        .find(|row| {
                            row.get("id")
                                .and_then(Value::as_str)
                                .is_some_and(|returned| returned.eq_ignore_ascii_case(id))
                        })
                        .ok_or(())
                        .map(|row| row.get("manager").cloned()),
                    Err(_) => Err(()),
                };
                apply_target_manager(&mut data, expansion);
            }
            data["SourceOfAuthorityCollectionStatus"] =
                json!("Retained historical evidence; not refreshed by this v1.0 collector");
            data["SourceOfAuthorityRequiredPermission"] =
                json!("User-OnPremisesSyncBehavior.ReadWrite.All (optional entra_soa source)");
        }
        "groups" => {
            data["ResourceId"] = json!(id);
            data["ResourceType"] = json!("Group");
            data["OriginSystem"] = json!("AadGroup");
            data["SubType"] = json!(if data["GroupTypes"]
                .as_array()
                .is_some_and(|v| v.iter().any(|t| t == "Unified"))
            {
                "Microsoft 365"
            } else if data["SecurityEnabled"] == true && data["MailEnabled"] == true {
                "Mail-enabled security"
            } else if data["SecurityEnabled"] == true {
                "Security"
            } else if data["MailEnabled"] == true {
                "Distribution"
            } else {
                "Unknown"
            });
            let mut members=graph.pages(&format!("groups/{id}/transitiveMembers/microsoft.graph.user?$select=id,displayName,userPrincipalName,mail,accountEnabled,companyName,department,employeeId,givenName,jobTitle,officeLocation,surname,userType")).await?.0.iter().map(normalized).collect::<Vec<_>>();
            for member in &mut members {
                member["MemberType"] = json!("User");
                member["MemberId"] = member["Id"].clone();
                member["MemberDisplayName"] = member["DisplayName"].clone();
                member["GroupId"] = json!(id);
                member["GroupDisplayName"] = data["DisplayName"].clone();
            }
            members.sort_by(|a, b| a["Id"].as_str().cmp(&b["Id"].as_str()));
            data["MemberCount"] = json!(members.len());
            data["Members"] = json!(members);
            data["GovernedCount"] = Value::Null;
            data["UngovernedCount"] = Value::Null;
            data["AccessPackages"] = json!([]);
            data["MemberFetchNote"] =
                json!("Governance is not evaluated by this group/member export.");
        }
        "enterprise" => {
            data["ServicePrincipalId"] = json!(id);
            data["ResourceId"] = json!(id);
            data["ResourceType"] = json!("Application");
            let mut owners = graph
                .pages(&format!("servicePrincipals/{id}/owners"))
                .await?
                .0
                .iter()
                .map(normalized)
                .collect::<Vec<_>>();
            owners.sort_by(|a, b| a["Id"].as_str().cmp(&b["Id"].as_str()));
            crate::collection_enrichment::relationships::project_complete_owners(
                &mut data,
                "servicePrincipalOwners",
                Some(&owners),
            );
            data["OwnerCount"] = json!(owners.len());
            data["Owners"] = json!(owners);
            data["OwnerDisplayNames"] = json!(owners
                .iter()
                .filter_map(|o| o["DisplayName"].as_str())
                .collect::<Vec<_>>()
                .join("; "));
            data["OwnerUserPrincipalNames"] = json!(owners
                .iter()
                .filter_map(|o| o["UserPrincipalName"].as_str())
                .collect::<Vec<_>>()
                .join("; "));
            data["AppRoleCount"] = json!(data["AppRoles"].as_array().map_or(0, Vec::len));
            data["OwnerMails"] = json!(data["Owners"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(|o| o["Mail"].as_str())
                .collect::<Vec<_>>()
                .join("; "));
            data["OwnerSource"] = json!("Microsoft Graph servicePrincipal owners");
            data["OriginSystem"] = json!("AadApplication");
            if data["PreferredSingleSignOnMode"] == "saml" {
                let detail=graph.get(&format!("servicePrincipals/{id}?$select=id,appId,servicePrincipalNames,replyUrls,loginUrl,logoutUrl,samlMetadataUrl,samlSingleSignOnSettings,keyCredentials")).await?;
                crate::collection_enrichment::saml(&mut data, &detail)?;
            } else {
                for key in [
                    "SamlEntityIds",
                    "SamlReplyUrls",
                    "SamlSignOnUrl",
                    "SamlLogoutUrl",
                    "SamlRelayState",
                    "SamlMetadataUrl",
                    "SamlCertificateEarliestExpiryDateTime",
                ] {
                    data[key] = Value::Null;
                }
                data["SamlCertificates"] = json!([]);
                data["SamlCertificateCount"] = json!(0);
                data["SamlCertificateStatus"] = json!("Not applicable to current SSO mode");
                data["SamlConfigurationError"] = Value::Null;
            }
        }
        "provisioning" => {
            let mut jobs = Vec::new();
            for raw in graph
                .pages(&format!("servicePrincipals/{id}/synchronization/jobs"))
                .await?
                .0
            {
                let job_id = raw["id"].as_str().context("Provisioning job ID missing")?;
                let mut job = normalized(&raw);
                job["JobId"] = json!(job_id);
                job["Status"] = raw["status"]["code"].clone();
                job["ScheduleState"] = raw["schedule"]["state"].clone();
                let safe_id = reqwest::Url::parse("https://graph.microsoft.com/")?.join("v1.0/")?;
                let mut url = safe_id;
                url.path_segments_mut()
                    .map_err(|_| anyhow::anyhow!("Invalid Graph URL"))?
                    .extend([
                        "servicePrincipals",
                        id,
                        "synchronization",
                        "jobs",
                        job_id,
                        "schema",
                    ]);
                job["Schema"] = graph
                    .get(
                        url.as_str()
                            .strip_prefix("https://graph.microsoft.com/v1.0/")
                            .unwrap(),
                    )
                    .await?;
                crate::collection_enrichment::job_schema(&mut job)?;
                jobs.push(job);
            }
            jobs.sort_by(|a, b| a["JobId"].as_str().cmp(&b["JobId"].as_str()));
            data["ServicePrincipalId"] = json!(id);
            data["ResourceId"] = json!(id);
            data["Provisioning"] = json!({"ServicePrincipalId":id,"HasProvisioningJob":!jobs.is_empty(),"Status":jobs.first().map(|j|j["Status"].clone()).unwrap_or(json!("NotConfigured")),"LookupError":null,"Jobs":jobs,"JobCount":jobs.len()});
        }
        "packages" => {
            crate::collection_enrichment::package(graph, id, &mut data).await?;
        }
        _ => anyhow::bail!("Unsupported source"),
    }
    data["LiveCollectionCoverage"]=json!(match source {
        "users"=>"Enabled user profile, on-premises directory references and custom security attributes. Prior SOA behavior enrichment retains its original collection status.",
        "groups"=>"Group profile and transitive user members. Governance is not inferred.",
        "enterprise"=>"Service principal profile, owners, registration/SSO/certificate and bounded audit evidence. Sign-in activity is an independently committed source.",
        "provisioning"=>"Service principal profile, synchronization jobs and job schemas. Configuration is not proof of successful user provisioning.",
        "packages"=>"Package/catalog profile, resource role scopes, normalized policies and delivered user assignments. Resource members and package assignments are separate measures.",
        _=>"Core directory object"
    });
    Ok(Some(data))
}

async fn commit(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    tenant: &str,
    changes: impl Iterator<Item = Result<Change>> + Send,
    cursor: Option<String>,
    hash: &str,
) -> Result<()> {
    commit_with_step_timeout(
        pool,
        run,
        source,
        tenant,
        changes,
        cursor,
        hash,
        std::time::Duration::from_secs(600),
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn commit_with_step_timeout(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    tenant: &str,
    changes: impl Iterator<Item = Result<Change>> + Send,
    cursor: Option<String>,
    hash: &str,
    step_timeout: std::time::Duration,
) -> Result<()> {
    // Input capture shares this lock only briefly. Upstream reads can run in
    // parallel while another job freezes the last completed generation.
    // Bound individual publication waits, not the complete collection job. A
    // failed wait rolls back this source transaction; staged batches and earlier
    // independently committed partitions remain available for resume.
    let mut publication = tokio::time::timeout(step_timeout, pool.begin())
        .await
        .context("publication step timed out acquiring connection")??;
    tokio::time::timeout(
        step_timeout,
        sqlx::query(&crate::tenants::sql(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        ))
        .bind(crate::collection_schedule::key("publish", source))
        .execute(&mut *publication),
    )
    .await
    .context("publication step timed out waiting for source lock")??;
    tokio::time::timeout(step_timeout, check_baseline(pool, run, source))
        .await
        .context("publication step timed out checking source generation")??;
    if ["m365", "access"].contains(&source) {
        sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=metadata || jsonb_build_object('collection_status','Partial','CollectionStatus','Partial','PublishingRun',$2::text) WHERE id=$1")).bind(source).bind(run.to_string()).execute(pool).await?;
    }
    if source == "m365" {
        crate::m365_snapshots::publish(pool, run, tenant).await?;
        crate::m365_days::publish(pool, run, tenant).await?;
    }
    if source == "access" {
        let metadata = crate::collection_activity::publish_events(pool, run, tenant).await?;
        sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET publication_metadata=$2 WHERE run_id=$1 AND source_id='access'")).bind(run).bind(metadata).execute(pool).await?;
    }
    if crate::collection_publish::independent(source) {
        return commit_partitions(pool, run, source, tenant, changes, cursor, hash).await;
    }
    let mut tx = tokio::time::timeout(step_timeout, pool.begin())
        .await
        .context("publication step timed out acquiring transaction")??;
    let mut ordinal = tokio::time::timeout(
        step_timeout,
        crate::collection_store::max_ordinal(&mut *tx, source),
    )
    .await
    .context("publication step timed out reading ordinal")??;
    for change in changes {
        tokio::time::timeout(
            step_timeout,
            apply_change(&mut tx, run, source, tenant, &change?, &mut ordinal),
        )
        .await
        .context("publication step timed out saving record; resume the retained batch")??;
    }
    tokio::time::timeout(
        step_timeout,
        finish_source(tx, run, source, tenant, cursor, hash),
    )
    .await
    .context("publication step timed out finalizing source; check durable state before retry")?
}

async fn finish_source(
    mut tx: sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    source: &str,
    tenant: &str,
    cursor: Option<String>,
    hash: &str,
) -> Result<()> {
    crate::collection_publish::metadata(&mut tx, run, source, tenant, hash).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.checkpoints(source_id,tenant_id,version,cursor,run_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT(source_id) DO UPDATE SET tenant_id=EXCLUDED.tenant_id,version=EXCLUDED.version,cursor=EXCLUDED.cursor,run_id=EXCLUDED.run_id,committed_at=now()")).bind(source).bind(tenant).bind(VERSION).bind(cursor).bind(run).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.batches SET status='Committed' WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_current_records SET data=(SELECT metadata FROM source_documents WHERE id=$1) WHERE source_id=$1 AND collection='Metadata'")).bind(source).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(())
}

/// Each device or daily/device-bucket partition, its searchable evidence, audit and receipt
/// commit together. A retry skips those receipts; only final metadata is deferred.
async fn commit_partitions(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    tenant: &str,
    changes: impl Iterator<Item = Result<Change>> + Send,
    cursor: Option<String>,
    hash: &str,
) -> Result<()> {
    if source == crate::binary_evidence::SOURCE {
        return commit_binary_partitions(pool, run, tenant, changes, cursor, hash).await;
    }
    if crate::device_inventory::is_source(source) {
        return commit_device_partitions(pool, run, source, tenant, changes, cursor, hash).await;
    }
    let receipts: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT publication_receipts FROM collection.batches WHERE run_id=$1 AND source_id=$2 AND sha256=$3"))
        .bind(run).bind(source).bind(hash).fetch_one(pool).await?;
    let mut ordinal = crate::collection_store::max_ordinal(pool, source).await?;
    let endpoint_cutover =
        source == crate::defender::ENDPOINT && crate::tenants::current().is_none();
    let mut processed = receipts.as_object().map_or(0, |r| r.len() as i64);
    let mut endpoint_manifest = None;
    for change in changes {
        let change = change?;
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&change)?));
        if let Some(saved) = receipts.get(&change.object_id) {
            ensure!(
                saved.as_str() == Some(&digest),
                "Published partition differs from the frozen batch"
            );
            continue;
        }
        // The previous worker may already have committed a manifest. Its
        // receipt wins, and the legacy resume path above is unchanged.
        if endpoint_cutover && change.object_id == crate::defender::MANIFEST {
            ensure!(endpoint_manifest.is_none(), "Duplicate Endpoint manifest");
            endpoint_manifest = Some((change, digest));
            continue;
        }
        check_baseline(pool, run, source).await?;
        let day = endpoint_cutover
            && change
                .data
                .as_ref()
                .is_some_and(|data| data["Kind"] == "Day");
        if day {
            crate::endpoint_day::prepare(
                pool,
                run,
                tenant,
                &change.object_id,
                &digest,
                change.data.as_ref().unwrap(),
            )
            .await?;
            check_baseline(pool, run, source).await?;
        }
        let mut tx = if day {
            crate::endpoint_day::transaction(pool).await?
        } else {
            pool.begin().await?
        };
        if day {
            sqlx::query(&crate::tenants::sql(
                "SELECT set_config('sam.endpoint_day_run',$1,true)",
            ))
            .bind(run.to_string())
            .execute(&mut *tx)
            .await?;
        }
        // Keep the last completed generation timestamp until finalization, but
        // never present a partly published source as a complete refresh.
        sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=metadata || jsonb_build_object('collection_status','Partial','CollectionStatus','Partial','PublishingRun',$2::text) WHERE id=$1"))
            .bind(source).bind(run.to_string()).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_connections SET observation=coalesce(observation,'{}') || jsonb_build_object('collection_status','Partial') WHERE id=$1"))
            .bind(source).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_current_records SET data=(SELECT metadata FROM source_documents WHERE id=$1) WHERE source_id=$1 AND collection='Metadata'"))
            .bind(source).execute(&mut *tx).await?;
        apply_change(&mut tx, run, source, tenant, &change, &mut ordinal).await?;
        publish_partition_children(&mut tx, source, &change.object_id, &mut ordinal).await?;
        sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET status='Publishing',publication_receipts=publication_receipts || jsonb_build_object($3::text,$4::text) WHERE run_id=$1 AND source_id=$2"))
            .bind(run).bind(source).bind(&change.object_id).bind(digest).execute(&mut *tx).await?;
        if day {
            // Only private preparation is discarded, in the same transaction as
            // evidence, searchable summaries, audit and the durable receipt.
            sqlx::query(&crate::tenants::sql(
                "DELETE FROM collection.endpoint_day_work WHERE run_id=$1 AND object_id=$2",
            ))
            .bind(run)
            .bind(&change.object_id)
            .execute(&mut *tx)
            .await?;
        }
        processed += 1;
        sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET processed=$2,message='Saving collected evidence',updated_at=clock_timestamp() WHERE id=$1"))
            .bind(run).bind(processed).execute(&mut *tx).await?;
        tx.commit().await?;
        if endpoint_cutover {
            crate::collector_watchdog::progress();
        }
    }
    check_baseline(pool, run, source).await?;
    if let Some((manifest, digest)) = endpoint_manifest {
        prepare_endpoint_manifest(pool, run, tenant, &manifest).await?;
        check_baseline(pool, run, source).await?;
        let mut tx = endpoint_window_transaction(pool).await?;
        let mut after: Option<String> = None;
        loop {
            after = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT public.apply_endpoint_window_batch($1,$2,$3)",
            )).bind(run).bind(tenant).bind(after).fetch_one(&mut *tx).await
                .context("Endpoint cutover: applying prepared summary batch; transaction rolled back on failure")?;
            crate::collector_watchdog::progress();
            if after.is_none() {
                break;
            }
        }
        apply_change(&mut tx, run, source, tenant, &manifest, &mut ordinal)
            .await
            .context("Endpoint cutover: publishing manifest")?;
        publish_partition_children(&mut tx, source, &manifest.object_id, &mut ordinal)
            .await
            .context("Endpoint cutover: publishing manifest children")?;
        sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET status='Publishing',publication_receipts=publication_receipts || jsonb_build_object($3::text,$4::text) WHERE run_id=$1 AND source_id=$2"))
            .bind(run).bind(source).bind(&manifest.object_id).bind(digest).execute(&mut *tx).await?;
        let mut cleanup_after = String::new();
        loop {
            let removed: Vec<String> = sqlx::query_scalar(&crate::tenants::sql(
                "DELETE FROM collection.endpoint_window_keys k USING (SELECT identity_key FROM collection.endpoint_window_keys WHERE run_id=$1 AND identity_key>$2 ORDER BY identity_key LIMIT 500) page WHERE k.run_id=$1 AND k.identity_key=page.identity_key RETURNING k.identity_key",
            )).bind(run).bind(&cleanup_after).fetch_all(&mut *tx).await.context("Endpoint cutover: cleaning private preparation batch")?;
            crate::collector_watchdog::progress();
            match removed.into_iter().max() {
                Some(last) => cleanup_after = last,
                None => break,
            }
        }
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.endpoint_window_work WHERE run_id=$1",
        ))
        .bind(run)
        .execute(&mut *tx)
        .await?;
        return finish_source(tx, run, source, tenant, cursor, hash)
            .await
            .context("Endpoint cutover: finalizing metadata and checkpoint");
    }
    sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET message='Updating collection summary',updated_at=clock_timestamp() WHERE id=$1"))
        .bind(run).execute(pool).await?;
    finish_source(pool.begin().await?, run, source, tenant, cursor, hash).await
}

async fn endpoint_window_transaction(
    pool: &PgPool,
) -> Result<sqlx::Transaction<'_, sqlx::Postgres>> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='10min'"))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn prepare_endpoint_manifest(
    pool: &PgPool,
    run: Uuid,
    tenant: &str,
    manifest: &Change,
) -> Result<()> {
    let data = manifest
        .data
        .as_ref()
        .context("Endpoint manifest is missing")?;
    ensure!(
        data["Kind"] == "Manifest" && manifest.tenant_id == tenant,
        "Unexpected Endpoint manifest kind or tenant"
    );
    let start = data["WindowStart"]
        .as_str()
        .context("Endpoint manifest lacks WindowStart")?;
    let start = chrono::DateTime::parse_from_rfc3339(start)?.with_timezone(&Utc);
    let mut tx = endpoint_window_transaction(pool).await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT public.init_endpoint_window($1,$2,$3)",
    ))
    .bind(run)
    .bind(tenant)
    .bind(start)
    .execute(&mut *tx)
    .await?;
    let mut prepared: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT count(*) FROM collection.endpoint_window_keys WHERE run_id=$1 AND prepared",
    ))
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    tx.commit().await?;
    crate::collector_watchdog::progress();

    loop {
        let mut tx = endpoint_window_transaction(pool).await?;
        let count: i32 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT public.prepare_endpoint_window($1)",
        ))
        .bind(run)
        .fetch_one(&mut *tx)
        .await?;
        if count != 0 {
            prepared += i64::from(count);
            sqlx::query(&crate::tenants::sql(
                "UPDATE collection.runs SET message=$2,updated_at=clock_timestamp() WHERE id=$1",
            ))
            .bind(run)
            .bind(format!(
                "Prepared {prepared} Endpoint reporting-window summaries"
            ))
            .execute(&mut *tx)
            .await?;
        }
        tx.commit().await?;
        crate::collector_watchdog::progress();
        if count == 0 {
            return Ok(());
        }
    }
}

/// Bounded publication workers share one source owner and freeze/checkpoint.
/// Project children before acquiring shared source/audit counter rows, so those
/// short bookkeeping locks do not serialize all expensive index maintenance.
/// A bucket lock keeps the same devices' hardware summaries on one worker.
async fn commit_binary_partitions(
    pool: &PgPool,
    run: Uuid,
    tenant: &str,
    changes: impl Iterator<Item = Result<Change>> + Send,
    cursor: Option<String>,
    hash: &str,
) -> Result<()> {
    use futures_util::TryStreamExt;
    let source = crate::binary_evidence::SOURCE;
    let workers = std::env::var("BINARY_PUBLICATION_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, 4);
    let receipts:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT publication_receipts FROM collection.batches WHERE run_id=$1 AND source_id=$2 AND sha256=$3"))
        .bind(run).bind(source).bind(hash).fetch_one(pool).await?;
    check_baseline(pool, run, source).await?;
    let mut preparation = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=metadata || jsonb_build_object('collection_status','Partial','CollectionStatus','Partial','PublishingRun',$2::text) WHERE id=$1"))
        .bind(source).bind(run.to_string()).execute(&mut *preparation).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_connections SET observation=coalesce(observation,'{}') || '{\"collection_status\":\"Partial\"}'::jsonb WHERE id=$1"))
        .bind(source).execute(&mut *preparation).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_current_records SET data=(SELECT metadata FROM source_documents WHERE id=$1) WHERE source_id=$1 AND collection='Metadata'"))
        .bind(source).execute(&mut *preparation).await?;
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET processed=$2,message=$3,updated_at=clock_timestamp() WHERE id=$1",
    ))
    .bind(run)
    .bind(receipts.as_object().map_or(0, |m| m.len()) as i64)
    .bind(format!("Saving binary evidence with {workers} workers"))
    .execute(&mut *preparation)
    .await?;
    preparation.commit().await?;
    let buckets: Vec<_> = (0..16).map(|_| tokio::sync::Mutex::new(())).collect();
    let mut ordinal = crate::collection_store::max_ordinal(pool, source).await?;
    let pending = changes.map(|change| {
        let change = change?;
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&change)?));
        if let Some(saved) = receipts.get(&change.object_id) {
            ensure!(
                saved.as_str() == Some(&digest),
                "Published partition differs from the frozen batch"
            );
            return Ok(None);
        }
        let bucket = match change.data.as_ref().filter(|data| data["Kind"] == "Day") {
            Some(data) => data["Bucket"]
                .as_u64()
                .filter(|b| *b < 16)
                .context("Binary publication bucket missing")? as usize,
            None => 0,
        };
        let children = change
            .data
            .as_ref()
            .and_then(|d| d["Binaries"].as_array())
            .map_or(0, Vec::len);
        let start = ordinal;
        // Reserve disjoint ranges in stream order, including possible duplicates.
        // Gaps are harmless; no two newly published rows receive the same ordinal.
        ordinal = ordinal
            .checked_add(children as i64 + 1)
            .context("Publication ordinal overflow")?;
        Ok(Some((change, digest, bucket, start)))
    });
    futures_util::stream::iter(pending).try_for_each_concurrent(workers, |item| {
        let buckets=&buckets;
        async move {
            let Some((change,digest,bucket,start))=item else {return Ok(());};
            let _bucket=buckets[bucket].lock().await;
            check_baseline(pool,run,source).await?;
            let mut tx=pool.begin().await?;
            let prefix=crate::tenants::current().map(|t|format!("{}_",t.code.to_ascii_lowercase())).unwrap_or_default();
            sqlx::query(&crate::tenants::sql("SELECT public.lock_binary_bucket('public',$1,$2)"))
                .bind(prefix).bind(bucket as i32).execute(&mut *tx).await?;
            if let Some(data)=&change.data {
                crate::binary_evidence::publish_payload(&mut tx,tenant,&change.object_id,data,start+1).await?;
            }
            let mut parent_ordinal=start;
            apply_change(&mut tx,run,source,tenant,&change,&mut parent_ordinal).await?;
            sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET status='Publishing',publication_receipts=publication_receipts || jsonb_build_object($3::text,$4::text) WHERE run_id=$1 AND source_id=$2"))
                .bind(run).bind(source).bind(&change.object_id).bind(digest).execute(&mut *tx).await?;
            sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET processed=processed+1,updated_at=clock_timestamp() WHERE id=$1"))
                .bind(run).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok::<_,anyhow::Error>(())
        }
    }).await?;
    check_baseline(pool, run, source).await?;
    finish_source(pool.begin().await?, run, source, tenant, cursor, hash).await
}

/// Independent devices perform heavy evidence writes concurrently; shared index
/// and audit bookkeeping is flushed at the end of each atomic device save.
async fn commit_device_partitions(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    tenant: &str,
    changes: impl Iterator<Item = Result<Change>> + Send,
    cursor: Option<String>,
    hash: &str,
) -> Result<()> {
    use futures_util::TryStreamExt;
    let workers = std::env::var("DEVICE_PUBLICATION_WORKERS")
        .ok()
        .and_then(|v| v.parse::<usize>().ok())
        .unwrap_or(4)
        .clamp(1, 4);
    let receipts:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT publication_receipts FROM collection.batches WHERE run_id=$1 AND source_id=$2 AND sha256=$3"))
        .bind(run).bind(source).bind(hash).fetch_one(pool).await?;
    check_baseline(pool, run, source).await?;
    let mut preparation = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=metadata || jsonb_build_object('collection_status','Partial','CollectionStatus','Partial','PublishingRun',$2::text) WHERE id=$1"))
        .bind(source).bind(run.to_string()).execute(&mut *preparation).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_connections SET observation=coalesce(observation,'{}') || '{\"collection_status\":\"Partial\"}'::jsonb WHERE id=$1"))
        .bind(source).execute(&mut *preparation).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_current_records SET data=(SELECT metadata FROM source_documents WHERE id=$1) WHERE source_id=$1 AND collection='Metadata'"))
        .bind(source).execute(&mut *preparation).await?;
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET processed=$2,message=$3,updated_at=clock_timestamp() WHERE id=$1",
    ))
    .bind(run)
    .bind(receipts.as_object().map_or(0, |m| m.len()) as i64)
    .bind(format!("Saving device evidence with {workers} workers"))
    .execute(&mut *preparation)
    .await?;
    preparation.commit().await?;
    let mut ordinal = crate::collection_store::max_ordinal(pool, source).await?;
    let pending = changes.map(|change| {
        let change = change?;
        let digest = format!("{:x}", Sha256::digest(serde_json::to_vec(&change)?));
        if let Some(saved) = receipts.get(&change.object_id) {
            ensure!(
                saved.as_str() == Some(&digest),
                "Published partition differs from the frozen batch"
            );
            return Ok(None);
        }
        let children = if let Some(data) = &change.data {
            // Upper bound without shaping/serializing every software row twice:
            // release + installation + evidence, plus each reported path.
            ["InstalledSoftware", "SoftwareInventory"]
                .iter()
                .flat_map(|key| data[*key].as_array().into_iter().flatten())
                .map(|row| {
                    3 + ["RegistryPaths", "DiskPaths"]
                        .iter()
                        .map(|key| row[*key].as_array().map_or(0, Vec::len))
                        .sum::<usize>()
                })
                .sum::<usize>()
                + data["InstalledSoftware"].as_array().map_or(0, Vec::len)
                + [
                    "/Members",
                    "/Provisioning/Jobs",
                    "/ResourceRoles",
                    "/AssignmentPolicies",
                    "/Assignments",
                    "/DailyActivity",
                    "/UserActivity",
                    "/Users",
                    "/Subscriptions",
                ]
                .iter()
                .map(|path| {
                    data.pointer(path)
                        .and_then(Value::as_array)
                        .map_or(0, Vec::len)
                })
                .sum::<usize>()
        } else {
            0
        };
        let start = ordinal;
        // Reserve disjoint ranges in stream order, including possible duplicates.
        // Gaps are harmless; no two newly published rows receive the same ordinal.
        ordinal = ordinal
            .checked_add(children as i64 + 1)
            .context("Publication ordinal overflow")?;
        Ok(Some((change, digest, start, ordinal)))
    });
    futures_util::stream::iter(pending).try_for_each_concurrent(workers, |item| {
        async move {
            let Some((change,digest,start,end))=item else {return Ok(());};
            check_baseline(pool,run,source).await?;
            let mut tx=pool.begin().await?;
            let prefix=crate::tenants::current().map(|t|format!("{}_",t.code.to_ascii_lowercase())).unwrap_or_default();
            sqlx::query(&crate::tenants::sql("SELECT public.begin_device_publication('public',$1)"))
                .bind(&prefix).execute(&mut *tx).await?;
            let mut ordinal=start;
            apply_change(&mut tx,run,source,tenant,&change,&mut ordinal).await?;
            ensure!(ordinal<=end,"Device publication exceeded its reserved ordinal range");
            // An unchanged or removed parent can return before normal flush.
            let pending:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(current_setting('sam.device_publication_scope',true),'')<>''"))
                .fetch_one(&mut *tx).await?;
            if pending {
                sqlx::query(&crate::tenants::sql("SELECT public.finish_device_publication('public',$1)"))
                    .bind(&prefix).execute(&mut *tx).await?;
            }
            sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET status='Publishing',publication_receipts=publication_receipts || jsonb_build_object($3::text,$4::text) WHERE run_id=$1 AND source_id=$2"))
                .bind(run).bind(source).bind(&change.object_id).bind(digest).execute(&mut *tx).await?;
            sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET processed=processed+1,updated_at=clock_timestamp() WHERE id=$1"))
                .bind(run).execute(&mut *tx).await?;
            tx.commit().await?;
            Ok::<_,anyhow::Error>(())
        }
    }).await?;
    check_baseline(pool, run, source).await?;
    finish_source(pool.begin().await?, run, source, tenant, cursor, hash).await
}

async fn publish_partition_children(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    source: &str,
    partition: &str,
    ordinal: &mut i64,
) -> Result<()> {
    // Materialize shared fields before expanding children. Reading the toasted
    // parent JSON for every child otherwise decompresses megabytes per entry.
    if source == crate::binary_evidence::SOURCE {
        *ordinal +=
            crate::binary_evidence::publish_partition(tx, partition, *ordinal).await? as i64;
    } else if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
    {
        *ordinal += crate::identity_logons::publish(tx, source, partition, *ordinal).await? as i64;
    } else if source == crate::peripherals::SOURCE {
        let inserted = sqlx::query(&crate::tenants::sql("WITH partition AS MATERIALIZED (SELECT object_id,tenant_id,data->'Peripherals' AS entries,jsonb_build_object('WindowStart',data->'WindowStart','WindowEnd',data->'WindowEnd') AS context FROM source_current_records WHERE source_id=$1 AND collection='Resources' AND object_id=$2 AND data->>'Kind'='Day') INSERT INTO source_current_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) SELECT $1,'Peripherals',$3+a.ordinality,r.tenant_id,md5(r.object_id||'/'||a.ordinality::text),r.object_id,a.value || r.context FROM partition r CROSS JOIN LATERAL jsonb_array_elements(r.entries) WITH ORDINALITY a(value,ordinality) WHERE NOT EXISTS(SELECT 1 FROM source_current_records old WHERE old.source_id=$1 AND old.collection='Peripherals' AND old.tenant_id=r.tenant_id AND old.parent_id=r.object_id AND old.object_id=md5(r.object_id||'/'||a.ordinality::text))"))
            .bind(source).bind(partition).bind(*ordinal).execute(&mut **tx).await?;
        *ordinal += inserted.rows_affected() as i64;
    }
    Ok(())
}

async fn apply_change(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    source: &str,
    tenant: &str,
    change: &Change,
    ordinal: &mut i64,
) -> Result<()> {
    let normalized;
    let change = if source == crate::peripherals::SOURCE {
        normalized = Change {
            version: change.version,
            tenant_id: change.tenant_id.clone(),
            source_id: change.source_id.clone(),
            object_id: change.object_id.clone(),
            data: match &change.data {
                Some(data) => Some(crate::peripherals::store_payloads(tx, tenant, data).await?),
                None => None,
            },
        };
        &normalized
    } else {
        change
    };
    let before: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND object_id=$3",
    ))
    .bind(source)
    .bind(collection(source))
    .bind(&change.object_id)
    .fetch_optional(&mut **tx)
    .await?;
    let kind = match (&before, &change.data) {
        (None, Some(_)) => "Added",
        (Some(_), Some(_)) => "Changed",
        (Some(_), None) => "NotObserved",
        (None, None) => return Ok(()),
    };
    if before.as_ref() == change.data.as_ref() {
        return Ok(());
    }
    let Some(data) = &change.data else {
        // Time-series history falling outside a planning/report window is not a
        // deletion. Directory absence is retained as a non-current observation.
        if !crate::defender::is_source(source) && source != "access" {
            let removed:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT observed_removals ? $3 FROM collection.plans WHERE run_id=$1 AND source_id=$2")).bind(run).bind(source).bind(&change.object_id).fetch_one(&mut **tx).await?;
            crate::collection_store::retire_object(
                tx,
                run,
                source,
                collection(source),
                tenant,
                &change.object_id,
                if removed {
                    "RemovedUpstream"
                } else {
                    "NotObservedInCompleteRead"
                },
            )
            .await?;
        }
        flush_device_publication(tx, source).await?;
        audit_change(tx, run, source, change, &before, kind).await?;
        return Ok(());
    };
    *ordinal += 1;
    let parent = if source == "assignments" {
        contract::text(data, "ServicePrincipalId")
    } else {
        ""
    };
    crate::collection_store::put(
        tx,
        run,
        source,
        collection(source),
        tenant,
        &[crate::collection_store::row(
            &change.object_id,
            parent,
            *ordinal,
            data,
        )],
    )
    .await?;
    for (name, path, key) in [
        ("Members", "/Members", "Id"),
        ("Jobs", "/Provisioning/Jobs", "JobId"),
        ("ResourceRoles", "/ResourceRoles", "Id"),
        ("AssignmentPolicies", "/AssignmentPolicies", "Id"),
        ("Assignments", "/Assignments", "Id"),
        ("DailyActivity", "/DailyActivity", "LastAccessedUserId"),
        ("UserActivity", "/UserActivity", "UserId"),
        ("UserMetrics", "/Users", "UserPrincipalName"),
        ("Subscriptions", "/Subscriptions", "skuId"),
    ] {
        let Some(children) = data.pointer(path).and_then(Value::as_array) else {
            continue;
        };
        let child_parent = if source == "access" {
            contract::text(data, "AppId")
        } else {
            &change.object_id
        };
        let mut rows = Vec::new();
        let mut ids = Vec::new();
        for child in children {
            let id = crate::collection_store::identity(name, child, contract::text(child, key));
            *ordinal += 1;
            rows.push(crate::collection_store::row(
                &id,
                child_parent,
                *ordinal,
                child,
            ));
            ids.push(id);
        }
        crate::collection_store::put(tx, run, source, name, tenant, &rows).await?;
        if !["DailyActivity", "UserActivity"].contains(&name) {
            crate::collection_store::retire_missing(
                tx,
                run,
                source,
                name,
                tenant,
                child_parent,
                &ids,
            )
            .await?;
        }
    }
    if crate::device_inventory::is_source(source) {
        crate::device_inventory::publish_device(
            tx,
            run,
            source,
            tenant,
            &change.object_id,
            data,
            ordinal,
        )
        .await?;
    }

    flush_device_publication(tx, source).await?;
    audit_change(tx, run, source, change, &before, kind).await?;
    Ok(())
}

async fn flush_device_publication(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    source: &str,
) -> Result<()> {
    if crate::device_inventory::is_source(source)
        && sqlx::query_scalar::<_, bool>(&crate::tenants::sql(
            "SELECT coalesce(current_setting('sam.device_publication_scope',true),'')<>''",
        ))
        .fetch_one(&mut **tx)
        .await?
    {
        let prefix = crate::tenants::current()
            .map(|t| format!("{}_", t.code.to_ascii_lowercase()))
            .unwrap_or_default();
        sqlx::query(&crate::tenants::sql(
            "SELECT public.finish_device_publication('public',$1)",
        ))
        .bind(prefix)
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

async fn audit_change(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: Uuid,
    source: &str,
    change: &Change,
    before: &Option<Value>,
    kind: &str,
) -> Result<()> {
    if crate::authority::is_source(source) {
        for record in crate::authority::changes(before.as_ref(), change.data.as_ref()) {
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.changes(run_id,source_id,object_id,change_type,before_data,after_data) VALUES($1,$2,$3,$4,$5,$6)"))
                .bind(run).bind(source).bind(record["object_id"].as_str().unwrap())
                .bind(record["change_type"].as_str().unwrap()).bind(record.get("before_data").filter(|v|!v.is_null())).bind(record.get("after_data").filter(|v|!v.is_null()))
                .execute(&mut **tx).await?;
        }
    } else if (!crate::defender::is_source(source) && source != "shadow_ai")
        || crate::shadow_ai::evidence_changed(before.as_ref(), change.data.as_ref())
    {
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.changes(run_id,source_id,object_id,change_type,before_data,after_data) VALUES($1,$2,$3,$4,$5,$6)"))
            .bind(run).bind(source).bind(&change.object_id).bind(kind).bind(before).bind(&change.data).execute(&mut **tx).await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn jamf_atomic_resume_net_changes_and_compact_indexes() -> anyhow::Result<()> {
        use axum::{
            extract::Path,
            http::StatusCode,
            response::IntoResponse,
            routing::{get, post},
            Json, Router,
        };
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        };
        crate::schema_bootstrap::test_database(|pool|async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let failed=Arc::new(AtomicBool::new(true));let first_reads=Arc::new(AtomicUsize::new(0));let f=failed.clone();let reads=first_reads.clone();
            let member_count=Arc::new(AtomicUsize::new(2)); let grow=Arc::new(AtomicBool::new(false));let members=member_count.clone();let growing=grow.clone();
            let server=Router::new().route("/oauth/token",post(||async{Json(json!({"access_token":"synthetic","expires_in":300}))})).route("/v4/computers-inventory",get(move||{let members=members.clone();let growing=growing.clone();async move{let count=members.load(Ordering::SeqCst);if growing.swap(false,Ordering::SeqCst){members.store(count+1,Ordering::SeqCst);}Json(json!({"totalCount":count,"results":(1..=count).map(|i|json!({"id":i.to_string()})).collect::<Vec<_>>()}))}})).route("/v4/computers-inventory/:id",get(move|Path(id):Path<String>|{let f=f.clone();let reads=reads.clone();async move{if id=="1" {reads.fetch_add(1,Ordering::SeqCst);}
if id=="2" && f.load(Ordering::SeqCst){StatusCode::NOT_FOUND.into_response()}else{Json(crate::jamf::tests::computer(&id)).into_response()}}}));
            let listener=tokio::net::TcpListener::bind("127.0.0.1:0").await?;let client=crate::jamf::tests::fixture_client(format!("http://{}",listener.local_addr()?)).with_test_budget(&pool);let task=tokio::spawn(async move{axum::serve(listener,server).await.unwrap()});
            let tenant=client.config.tenant_id.to_string();let run=Uuid::new_v4();let source=crate::jamf::SOURCE;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES('jamf_devices','Jamf','jamf_devices',24)")).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('jamf_devices','Jamf','jamf_devices','',$1)")).bind(json!({"tenant_id":tenant})).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture','[\"jamf_devices\"]','Running')")).bind(run).execute(&pool).await?;
            let inputs=Inputs{versions:json!({}),..Default::default()};let root=std::env::temp_dir().join(format!("jamf-{run}"));std::fs::create_dir(&root)?;
            let result=async {
                let error=collect_jamf_client(&pool,run,&tenant,&root,&inputs,client.clone()).await.unwrap_err();ensure!(error.to_string().contains("unavailable"),"Unexpected error: {error:#}");
                let receipts:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM jamf_receipts WHERE run_id=$1")).bind(run).fetch_one(&pool).await?;assert_eq!(receipts,1);
                let checkpoints:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.checkpoints WHERE source_id='jamf_devices'")).fetch_one(&pool).await?;assert_eq!(checkpoints,0);
                let profile:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_device_profiles WHERE source_id='jamf_devices'")).fetch_one(&pool).await?;assert!(profile.get("InstalledSoftware").is_none());assert!(profile.get("Storage").is_none());assert!(profile["EntraObjectId"].is_null());
                let software:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_entity_current WHERE source_id='jamf_devices' AND collection='SoftwareInstallations'")).fetch_one(&pool).await?;assert_eq!(software,1);
                failed.store(false,Ordering::SeqCst);collect_jamf_client(&pool,run,&tenant,&root,&inputs,client.clone()).await?;assert_eq!(first_reads.load(Ordering::SeqCst),1);
                let changes:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.changes WHERE run_id=$1")).bind(run).fetch_one(&pool).await?;assert_eq!(changes,2);
                let next=Uuid::new_v4();sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture','[\"jamf_devices\"]','Running')")).bind(next).execute(&pool).await?;
                // New run uses a separate owned staging directory, with no replay writes.
                let next_root=root.join("next");std::fs::create_dir(&next_root)?;collect_jamf_client(&pool,next,&tenant,&next_root,&inputs,client.clone()).await?;
                let changes:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.changes WHERE run_id=$1")).bind(next).fetch_one(&pool).await?;assert_eq!(changes,0);
                let count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count FROM source_collections WHERE source_id=$1 AND name='Resources'")).bind(source).fetch_one(&pool).await?;assert_eq!(count,2);
                // Membership growth revises only the ID plan; accepted receipts remain reusable.
                let growing_run=Uuid::new_v4();sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture','[\"jamf_devices\"]','Running')")).bind(growing_run).execute(&pool).await?;
                let growing_root=root.join("growing");std::fs::create_dir(&growing_root)?;grow.store(true,Ordering::SeqCst);
                let error=collect_jamf_client(&pool,growing_run,&tenant,&growing_root,&inputs,client.clone()).await.unwrap_err();ensure!(error.to_string().contains("membership changed"),"{error:#}");
                let reads=first_reads.load(Ordering::SeqCst);
                // Fail after the parent write, proving the whole device publication rolls back.
                sqlx::raw_sql(&crate::tenants::sql("CREATE FUNCTION fail_jamf_fixture() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.source_id='jamf_devices' AND NEW.collection='SoftwareInstallations' AND NEW.data->>'inventory_id' LIKE '%-3' THEN RAISE EXCEPTION 'fixture child failure'; END IF; RETURN NEW; END $$; CREATE TRIGGER fail_jamf_fixture AFTER INSERT ON source_records FOR EACH ROW EXECUTE FUNCTION fail_jamf_fixture();")).execute(&pool).await?;
                assert!(collect_jamf_client(&pool,growing_run,&tenant,&growing_root,&inputs,client.clone()).await.is_err());
                let count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_device_profiles WHERE source_id='jamf_devices' AND retired_at IS NULL")).fetch_one(&pool).await?;assert_eq!(count,2);
                sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER fail_jamf_fixture ON source_records; DROP FUNCTION fail_jamf_fixture();")).execute(&pool).await?;
                collect_jamf_client(&pool,growing_run,&tenant,&growing_root,&inputs,client.clone()).await?;assert_eq!(first_reads.load(Ordering::SeqCst),reads);
                let count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_device_profiles WHERE source_id='jamf_devices' AND retired_at IS NULL")).fetch_one(&pool).await?;assert_eq!(count,3);
                let mut policy=client.config.clone();policy.readiness.version=1;policy.readiness.applications.insert("com.example.app".into(),"2.9".into());
                sqlx::query(&crate::tenants::sql("INSERT INTO jamf_configuration(id,config,updated_by) VALUES(true,$1,'fixture')")).bind(json!(policy)).execute(&pool).await?;
                let app=crate::App{pool:pool.clone(),auth:"proxy".into(),read_only:false,source_root:None};
                let read=crate::collector_editor::tests::http(&app,crate::collector_editor::tests::headers(true),"GET","/api/jamf/devices?limit=2",Value::Null).await;
                assert_eq!(read.0,StatusCode::OK,"{}",read.1);assert_eq!(read.1["items"].as_array().unwrap().len(),2);assert_eq!(read.1["items"][0]["ReadinessStatus"],"Ready");assert_eq!(read.1["has_more"],true);
                policy.readiness.applications.insert("com.example.app".into(),"3.0".into());
                sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET config=$1")).bind(json!(policy)).execute(&pool).await?;
                let read=crate::collector_editor::tests::http(&app,crate::collector_editor::tests::headers(true),"GET","/api/jamf/devices?sort=ReadinessStatus",Value::Null).await;
                assert_eq!(read.0,StatusCode::OK,"{}",read.1);assert_eq!(read.1["items"][0]["ReadinessStatus"],"Needs attention");
                let mut filter_url=reqwest::Url::parse("https://fixture.invalid/")?;filter_url.query_pairs_mut().append_pair("filters",&json!([{"column":"ReadinessStatus","type":"text","op":"eq","value":"Ready"}]).to_string());let filter=filter_url.query().unwrap();
                let read=crate::collector_editor::tests::http(&app,crate::collector_editor::tests::headers(true),"GET",&format!("/api/jamf/devices?{filter}"),Value::Null).await;assert_eq!(read.0,StatusCode::OK,"{}",read.1);assert_eq!(read.1["items"],json!([]));
                // Complete same-scope empty inventory retires current associations, retaining history.
                member_count.store(0,Ordering::SeqCst);let empty=Uuid::new_v4();sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture','[\"jamf_devices\"]','Running')")).bind(empty).execute(&pool).await?;
                let empty_root=root.join("empty");std::fs::create_dir(&empty_root)?;
                collect_jamf_client(&pool,empty,&tenant,&empty_root,&inputs,client.clone()).await?;
                let counts:(i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_device_profiles WHERE source_id='jamf_devices' AND retired_at IS NULL),(SELECT count(*) FROM source_records WHERE source_id='jamf_devices' AND collection='Resources')")).fetch_one(&pool).await?;assert_eq!(counts,(0,3));
                let schema:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT columns FROM source_collections WHERE source_id='jamf_devices' AND name='Resources'")).fetch_one(&pool).await?;assert!(schema.as_array().unwrap().contains(&json!("BatteryHealth")));
                Ok::<_,anyhow::Error>(())
            }.await;
            task.abort();std::fs::remove_dir_all(&root)?;result
        }).await
    }
    #[test]
    fn unfinished_partition_discards_only_its_own_unpublished_files() -> anyhow::Result<()> {
        let root = std::env::temp_dir().join(format!("sam-unfinished-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir(&root)?;
        let unfinished = root.join("defender_endpoint-day-22.jsonl");
        let completed = root.join("defender_endpoint-day-21.jsonl");
        std::fs::write(&unfinished, b"unpublished previous attempt")?;
        std::fs::write(unfinished.with_extension("partial"), b"partial write")?;
        std::fs::write(&completed, b"completed checkpoint")?;
        assert!(super::discard_unfinished_partition(&unfinished)?);
        assert!(!unfinished.exists());
        assert!(!unfinished.with_extension("partial").exists());
        assert_eq!(std::fs::read(&completed)?, b"completed checkpoint");
        assert!(!super::discard_unfinished_partition(&unfinished)?);
        std::fs::remove_file(completed)?;
        std::fs::remove_dir(root)?;
        Ok(())
    }
    use super::*;

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn identity_publication_reporting_and_resume() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source=crate::identity_logons::SOURCE;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Identity','Fixture','fixture','{\"tenant_id\":\"identity-fixture\"}')")).bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,'Identity','Fixture',24)")).bind(source).execute(&pool).await?;
            let run=Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')")).bind(run).bind(json!([source])).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,'{}' FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,$2,'fixture')")).bind(run).bind(source).execute(&pool).await?;
            let change=|day| {
                let events:Vec<_>=(0..60).map(|n|json!({"Id":format!("{day:02}{n:062}"),"SourceTable":"IdentityLogonEvents","Timestamp":format!("2026-12-{day:02}T01:00:00Z"),"EventCount":10,"Protocol":if n<40{"LDAP"}else{"Kerberos"},"AccountDomain":"example","AccountName":format!("account-{n}"),"DestinationDeviceName":if n<30{"dc.example.com"}else{"proxy.example.com"},"ActionType":"LogonSuccess","UnknownNestedField":{"retained":true},"AdditionalFields":{"Count":10,"Future":{"retained":true}}})).collect();
                Change{version:VERSION,tenant_id:"identity-fixture".into(),source_id:source.into(),object_id:format!("day-{day}"),data:Some(json!({"Id":format!("day-{day}"),"Kind":"Day","Source":source,"WindowStart":format!("2026-12-{day:02}T00:00:00Z"),"WindowEnd":format!("2026-12-{:02}T00:00:00Z",day+1),"Events":events,"PhysicalRows":60,"Occurrences":600}))}
            };
            sqlx::raw_sql(&crate::tenants::sql("CREATE FUNCTION fixture_identity_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.parent_id='day-2' THEN RAISE EXCEPTION 'identity interrupted'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_identity_failure BEFORE INSERT ON source_records FOR EACH ROW EXECUTE FUNCTION fixture_identity_failure();")).execute(&pool).await?;
            ensure!(commit(&pool,run,source,"identity-fixture",vec![Ok(change(1)),Ok(change(2))].into_iter(),Some("next".into()),"fixture").await.is_err());
            let partial:(i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_identity_events),(SELECT count(*) FROM collection.checkpoints)")).fetch_one(&pool).await?;
            ensure!(partial==(60,0),"Partial identity publication/checkpoint failure");
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_identity_failure ON source_records")).execute(&pool).await?;
            commit(&pool,run,source,"identity-fixture",vec![Ok(change(1)),Ok(change(2))].into_iter(),Some("next".into()),"fixture").await?;
            let count:(i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT count(*),sum(event_count)::bigint FROM source_identity_events")).fetch_one(&pool).await?;
            ensure!(count==(120,1200),"Resume lost counts or duplicated records");
            let retained=crate::collection_contract::retained_status(&pool).await?;
            let status=retained.iter().find(|r|r["id"]==source).unwrap();
            ensure!(status["record_count"]==120 && status["report_summary"]["occurrences"]==1200,"Collector counts lost: {status}");
            let compact:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT NOT EXISTS(SELECT 1 FROM source_interval_index WHERE metadata ? 'Events') AND NOT EXISTS(SELECT 1 FROM source_identity_events WHERE data ? 'AdditionalFields' OR data ? 'UnknownNestedField')")).fetch_one(&pool).await?;
            ensure!(compact,"Reporting/reuse index copied raw payloads");
            let request=|view:&str,page|crate::identity_reports::Request{dataset:"authentication".into(),destinations:Some("[\"DC.EXAMPLE.COM.\"]".into()),from:"2026-12-01".into(),to:"2026-12-02".into(),ldap_only:true,view:Some(view.into()),filters:None,sort:None,direction:None,page:Some(page),page_size:Some(25)};
            let report=crate::identity_reports::data(&pool,request("events",1)).await.map_err(|e|anyhow::anyhow!("{}",e.1))?;
            ensure!(report["total"]==60 && report["occurrences"]==600 && report["has_more"]==true && report["coverage"]["complete"]==true,"Wrong filtered totals/coverage: {report}");
            ensure!(report["rows"][0]["AdditionalFields"]["Future"]["retained"]==true && report["rows"][0]["UnknownNestedField"]["retained"]==true,"Raw payload lost");
            let second=crate::identity_reports::data(&pool,request("events",2)).await.map_err(|e|anyhow::anyhow!("{}",e.1))?;
            let ids:std::collections::BTreeSet<_>=report["rows"].as_array().unwrap().iter().map(|v|v["Id"].as_str().unwrap()).collect();
            ensure!(second["rows"].as_array().unwrap().iter().all(|v|!ids.contains(v["Id"].as_str().unwrap())),"Paging duplicated events");
            let daily=crate::identity_reports::data(&pool,request("daily",1)).await.map_err(|e|anyhow::anyhow!("{}",e.1))?;
            ensure!(daily["total"]==2 && daily["rows"][0]["Occurrences"]==300 && daily["rows"][0]["PhysicalRows"]==30 && daily["rows"][0]["UniqueAccounts"]==30 && daily["rows"][0]["MissingDeviceRows"]==30 && daily["rows"][0]["FailureRate"].as_f64()==Some(0.0),"Aggregation did not filter before summing");
            let mut unknown=request("daily",1);unknown.dataset="queries".into();
            let unknown=crate::identity_reports::data(&pool,unknown).await.map_err(|e|anyhow::anyhow!("{}",e.1))?;
            ensure!(unknown["occurrences"].is_null() && unknown["coverage"]["complete"]==false && unknown["collection"]["status"]=="Not collected","Unknown became zero");
            let mut tx=pool.begin().await?;
            sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=clock_timestamp() WHERE source_id=$1 AND collection='IdentityEvents'")).bind(source).execute(&mut *tx).await?;
            let active:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_identity_events WHERE retired_at IS NULL")).fetch_one(&mut *tx).await?;
            ensure!(active==0,"Index ignored retirement");tx.rollback().await?;
            // Different directory IDs cannot leak into the authorized source generation.
            sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,tenant_id,object_id,ordinal,data) VALUES($1,'IdentityEvents','other-tenant','other',9000,'{\"Timestamp\":\"2026-12-01T01:00:00Z\",\"EventCount\":9999,\"Protocol\":\"LDAP\",\"DestinationDeviceName\":\"dc.example.com\"}')")).bind(source).execute(&pool).await?;
            let isolated=crate::identity_reports::data(&pool,request("daily",1)).await.map_err(|e|anyhow::anyhow!("{}",e.1))?;
            ensure!(isolated["occurrences"]==600,"Cross-tenant identity disclosure");
            Ok(())
        }).await
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn stalled_publication_rolls_back_and_retains_staging_for_retry() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source = "groups";
            let run = Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES('groups','Fixture','Fixture',24)")).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('groups','Fixture','Fixture','old','{}')")).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture','[\"groups\"]','Running')")).bind(run).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$2,'{}' FROM source_documents WHERE id='groups'")).bind(run).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256,cursor) VALUES($1,'groups','fixture','next')")).bind(run).execute(&pool).await?;
            sqlx::raw_sql(&crate::tenants::sql("CREATE FUNCTION fixture_publication_wait() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN PERFORM pg_advisory_xact_lock(918274); RETURN NEW; END $$; CREATE TRIGGER fixture_publication_wait BEFORE INSERT ON collection.changes FOR EACH ROW EXECUTE FUNCTION fixture_publication_wait();")).execute(&pool).await?;
            let mut blocker = pool.begin().await?;
            sqlx::query(&crate::tenants::sql("SELECT pg_advisory_xact_lock(918274)")).execute(&mut *blocker).await?;
            let change = || Change { version: VERSION, tenant_id: "fixture".into(), source_id: source.into(), object_id: "group-a".into(), data: Some(json!({"Id":"group-a","DisplayName":"Fixture","Members":[]})) };
            let result = tokio::time::timeout(std::time::Duration::from_secs(2),
                commit_with_step_timeout(&pool,run,source,"fixture",vec![Ok(change())].into_iter(),Some("next".into()),"fixture",std::time::Duration::from_millis(100))).await;
            blocker.rollback().await?;
            // Releasing the blocker also lets cancellation finish on the SQLx connection.
            ensure!(result.is_ok(), "Stalled publication never returned an actionable failure");
            let error = result.unwrap().unwrap_err();
            ensure!(error.to_string().contains("publication step timed out"), "Unexpected failure: {error:#}");
            let retained: (i64,i64,i64) = sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.batches WHERE run_id=$1 AND sha256='fixture' AND cursor='next'),(SELECT count(*) FROM collection.checkpoints WHERE run_id=$1),(SELECT count(*) FROM collection.changes WHERE run_id=$1)")).bind(run).fetch_one(&pool).await?;
            ensure!(retained == (1,0,0), "Timeout lost staging or leaked uncommitted work: {retained:?}");
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_publication_wait ON collection.changes")).execute(&pool).await?;
            commit(&pool,run,source,"fixture",vec![Ok(change())].into_iter(),Some("next".into()),"fixture").await?;
            let saved: (i64,i64) = sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.checkpoints WHERE run_id=$1 AND cursor='next'),(SELECT count(*) FROM collection.changes WHERE run_id=$1)")).bind(run).fetch_one(&pool).await?;
            ensure!(saved == (1,1), "Retry did not publish exactly once: {saved:?}");
            Ok(())
        }).await
    }

    #[tokio::test]
    async fn relationships_use_accepted_parents_and_frozen_recipes() -> Result<()> {
        use axum::{extract::OriginalUri, routing::get, Json, Router};
        use std::sync::Arc;
        let id = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let mut inputs = Inputs::default();
        ensure!(accepted_parent_inventory("assignments", &inputs).is_err());
        inputs.rows.insert("enterprise".into(), BTreeMap::new());
        ensure!(accepted_parent_inventory("assignments", &inputs)? == Some(vec![]));
        inputs
            .rows
            .get_mut("enterprise")
            .unwrap()
            .insert(id.into(), json!({"ServicePrincipalId":id}));
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/", listener.local_addr()?);
        // No broad servicePrincipals route exists. Every emitted request must be
        // a supported detail/relationship read for the accepted parent.
        let app=Router::new().route("/servicePrincipals/:id",get(move |OriginalUri(uri):OriginalUri| {
            let record=record.clone();async move {
                record.lock().await.push(uri.to_string());
                Json(json!({"id":id,"appId":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","displayName":"Fixture","appRoles":[]}))
            }
        })).route("/servicePrincipals/:id/appRoleAssignedTo",get(||async{Json(json!({"value":[]}))}))
          .route("/servicePrincipals/:id/synchronization/jobs",get(||async{Json(json!({"value":[]}))}));
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result: Result<()> = async {
            for source in ["assignments", "provisioning"] {
                let profile = json!(crate::collector_scope::defaults(source));
                let mut graph = crate::graph::Graph::fixture(base.clone())?;
                graph.bind_calls(source, &profile)?;
                let parents = accepted_parent_inventory(source, &inputs)?.unwrap();
                ensure!(parents == vec![json!({"id":id})]);
                for parent in parents {
                    partition(
                        &mut graph,
                        source,
                        parent["id"].as_str().unwrap(),
                        None,
                        true,
                        &mut Vec::new(),
                    )
                    .await?;
                }
                ensure!(
                    profile == json!(crate::collector_scope::defaults(source)),
                    "Frozen recipe changed"
                );
            }
            ensure!(seen.lock().await.len() == 2, "Parent detail reads missing");
            ensure!(accepted_parent_inventory("packages", &inputs)?.is_none());
            inputs
                .rows
                .get_mut("enterprise")
                .unwrap()
                .insert("bad".into(), json!({"ServicePrincipalId":"not-a-guid"}));
            ensure!(
                accepted_parent_inventory("provisioning", &inputs).is_err(),
                "Invalid accepted identity silently discarded"
            );
            Ok(())
        }
        .await;
        task.abort();
        result
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    #[rustfmt::skip]
    async fn endpoint_day_resumes_and_publishes_atomically() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source=crate::defender::ENDPOINT;
            let tenant="endpoint-day-fixture";
            let run=Uuid::new_v4();
            sqlx::raw_sql(&crate::tenants::sql(r#"
                INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('defender_endpoint','Fixture','Fixture','fixture','{}');
                INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES('defender_endpoint','Fixture','Fixture',24);
                INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
                 ('defender_endpoint','Resources',1,'endpoint-day-fixture','000-manifest','','{"Kind":"Manifest","WindowStart":"2026-11-01T00:00:00Z","WindowEnd":"2026-11-04T00:00:00Z"}'),
                 ('defender_endpoint','Resources',2,'endpoint-day-fixture','day-0','','{"Kind":"Day","WindowStart":"2026-11-01T00:00:00Z","WindowEnd":"2026-11-02T00:00:00Z","Endpoint":[{"DeviceId":"device-1","Connections":3}]}');
                INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
                SELECT 'defender_endpoint','Resources',3,'endpoint-day-fixture','day-1','',
                 jsonb_build_object('Kind','Day','WindowStart','2026-11-02T00:00:00Z','WindowEnd','2026-11-03T00:00:00Z',
                  'Endpoint',jsonb_agg(jsonb_build_object('DeviceId','device-'||n,'Connections',2))) FROM generate_series(1,520) n;
                CREATE FUNCTION fixture_day_interrupt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF NEW.object_id='day-1' AND EXISTS(SELECT 1 FROM collection.endpoint_day_work WHERE run_id=NEW.run_id AND object_id=NEW.object_id AND prepared_count=500)
                  THEN RAISE EXCEPTION 'interrupted daily preparation'; END IF; RETURN NEW; END $$;
                CREATE TRIGGER fixture_day_interrupt BEFORE UPDATE ON collection.endpoint_day_keys FOR EACH ROW EXECUTE FUNCTION fixture_day_interrupt();
            "#)).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')")).bind(run).bind(json!([source])).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,'{}' FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,$2,'fixture')")).bind(run).bind(source).execute(&pool).await?;
            let change=|obj:&str, rows:Value| Change{version:VERSION,tenant_id:tenant.into(),source_id:source.into(),object_id:obj.into(),data:Some(json!({"Id":obj,"Kind":"Day","WindowStart":"2026-11-02T00:00:00Z","WindowEnd":"2026-11-03T00:00:00Z","Endpoint":rows}))};
            let rows:Vec<_>=(2..=521).map(|n|json!({"DeviceId":format!("device-{n}"),"Connections":5,"FirstSeen":"2026-11-02T01:00:00Z","LastSeen":"2026-11-02T02:00:00Z"})).chain(std::iter::once(json!({"DeviceId":"device-2","Connections":7,"FirstSeen":"2026-11-02T00:00:00Z","LastSeen":"2026-11-02T03:00:00Z"}))).collect();
            let changes=||vec![Ok(change("day-small",json!([{"DeviceId":"device-0","Connections":1}]))),Ok(change("day-1",json!(rows)))].into_iter();
            let error=commit(&pool,run,source,tenant,changes(),Some("next".into()),"fixture").await.unwrap_err();
            ensure!(format!("{error:#}").contains("interrupted daily preparation"),"{error:#}");
            let partial:(i64,bool,bool,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.endpoint_day_keys WHERE prepared),(SELECT publication_receipts ? 'day-small' FROM collection.batches WHERE run_id=$1),(SELECT publication_receipts ? 'day-1' FROM collection.batches WHERE run_id=$1),(SELECT count(*) FROM collection.checkpoints),(SELECT count(*) FROM collection.changes WHERE run_id=$1)")).bind(run).fetch_one(&pool).await?;
            ensure!(partial==(500,true,false,0,1),"Lost receipt or leaked publication: {partial:?}");
            let snapshot:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(jsonb_build_array(identity_key,identity,data,active) ORDER BY identity_key) FROM source_endpoint_summaries")).fetch_one(&pool).await?;
            let mut tampered=rows.clone();tampered[0]["Connections"]=json!(999);
            let error=commit(&pool,run,source,tenant,vec![Ok(change("day-1",json!(tampered)))].into_iter(),None,"fixture").await.unwrap_err();
            ensure!(format!("{error:#}").contains("frozen evidence"),"{error:#}");
            // A changed accepted generation must fail closed, even with retained private work.
            let mut tx=pool.begin().await?;
            sqlx::query(&crate::tenants::sql("UPDATE source_endpoint_partitions SET active=false WHERE object_id='day-0'")).execute(&mut *tx).await?;
            ensure!(sqlx::query(&crate::tenants::sql("SELECT public.prepare_endpoint_day($1,'day-1')")).bind(run).execute(&mut *tx).await.is_err());
            tx.rollback().await?;
            sqlx::raw_sql(&crate::tenants::sql(r#"
                DROP TRIGGER fixture_day_interrupt ON collection.endpoint_day_keys;
                CREATE FUNCTION fixture_day_no_replay() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF OLD.prepared THEN RAISE EXCEPTION 'Replayed prepared daily key'; END IF; RETURN NEW; END $$;
                CREATE TRIGGER fixture_day_no_replay BEFORE UPDATE ON collection.endpoint_day_keys FOR EACH ROW EXECUTE FUNCTION fixture_day_no_replay();
                CREATE FUNCTION fixture_day_publication_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF NEW.object_id='day-1' THEN RAISE EXCEPTION 'interrupted final daily publication'; END IF; RETURN NEW; END $$;
                CREATE TRIGGER fixture_day_publication_failure BEFORE INSERT ON collection.changes FOR EACH ROW EXECUTE FUNCTION fixture_day_publication_failure();
            "#)).execute(&pool).await?;
            let error=commit(&pool,run,source,tenant,changes(),Some("next".into()),"fixture").await.unwrap_err();
            ensure!(format!("{error:#}").contains("interrupted final daily publication"),"{error:#}");
            let after:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(jsonb_build_array(identity_key,identity,data,active) ORDER BY identity_key) FROM source_endpoint_summaries")).fetch_one(&pool).await?;
            ensure!(after==snapshot,"Uncommitted summaries escaped rollback");
            let retained:(i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.endpoint_day_keys WHERE prepared),(SELECT jsonb_array_length(data->'Endpoint')::bigint FROM source_records WHERE object_id='day-1'),(SELECT count(*) FROM collection.checkpoints)")).fetch_one(&pool).await?;
            ensure!(retained==(521,520,0),"Private progress or accepted evidence changed: {retained:?}");
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_day_publication_failure ON collection.changes")).execute(&pool).await?;
            commit(&pool,run,source,tenant,changes(),Some("next".into()),"fixture").await?;
            let published:(i64,i64,i64,bool,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_endpoint_summaries WHERE active),(SELECT count(*) FROM collection.endpoint_day_work),(SELECT count(*) FROM collection.changes WHERE run_id=$1),(SELECT publication_receipts ? 'day-1' FROM collection.batches WHERE run_id=$1),(SELECT count(*) FROM collection.checkpoints WHERE run_id=$1 AND cursor='next')")).bind(run).fetch_one(&pool).await?;
            ensure!(published==(522,0,2,true,1),"Unexpected daily publication: {published:?}");
            let prepared:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(jsonb_build_array(identity_key,identity,data,active) ORDER BY identity_key) FROM source_endpoint_summaries")).fetch_one(&pool).await?;
            // The resumable path must produce exactly the legacy projection, including corrections and shared identities.
            sqlx::query(&crate::tenants::sql("SELECT public.refresh_endpoint_summaries('public','','defender_endpoint',$1,NULL)")).bind(tenant).execute(&pool).await?;
            let legacy:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(jsonb_build_array(identity_key,identity,data,active) ORDER BY identity_key) FROM source_endpoint_summaries")).fetch_one(&pool).await?;
            ensure!(prepared==legacy,"Resumable daily summaries differ from canonical projection");
            Ok(())
        }).await
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    #[rustfmt::skip]
    async fn endpoint_window_resumes_after_an_interrupted_chunk() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source = crate::defender::ENDPOINT;
            let tenant = "endpoint-window-fixture";
            let run = Uuid::new_v4();
            sqlx::raw_sql(&crate::tenants::sql(r#"
                INSERT INTO source_documents(id,label,kind,sha256,metadata)
                VALUES('defender_endpoint','Fixture','Fixture','fixture','{"collection_status":"Complete"}');
                INSERT INTO source_connections(id,label,kind,freshness_hours)
                VALUES('defender_endpoint','Fixture','Fixture',24);
                INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES
                 ('defender_endpoint','Resources',1,'endpoint-window-fixture','000-manifest','','{"Id":"000-manifest","Kind":"Manifest","WindowStart":"2026-11-01T00:00:00Z","WindowEnd":"2026-11-02T00:00:00Z"}');
                INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
                SELECT 'defender_endpoint','Resources',2,'endpoint-window-fixture','day-1','',
                 jsonb_build_object('Kind','Day','WindowStart','2026-11-01T00:00:00Z','WindowEnd','2026-11-02T00:00:00Z',
                  'Endpoint',jsonb_agg(jsonb_build_object('DeviceId','device-'||n,'Connections',2)))
                FROM generate_series(1,520) n;
                CREATE FUNCTION fixture_endpoint_interrupt() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                 IF EXISTS(SELECT 1 FROM collection.runs WHERE id=NEW.run_id AND message LIKE 'Prepared 500 Endpoint%') THEN
                  RAISE EXCEPTION 'interrupted Endpoint window';
                 END IF;
                 RETURN NEW;
                END $$;
                CREATE TRIGGER fixture_endpoint_interrupt BEFORE UPDATE ON collection.endpoint_window_keys
                FOR EACH ROW EXECUTE FUNCTION fixture_endpoint_interrupt();
            "#)).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')"))
                .bind(run).bind(json!([source])).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,'{}' FROM source_documents WHERE id=$2"))
                .bind(run).bind(source).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,$2,'fixture')"))
                .bind(run).bind(source).execute(&pool).await?;
            let changes = || {
                let manifest = Change {
                    version: VERSION,
                    tenant_id: tenant.into(),
                    source_id: source.into(),
                    object_id: crate::defender::MANIFEST.into(),
                    data: Some(json!({
                        "Id":"000-manifest","Source":source,"Kind":"Manifest",
                        "WindowStart":"2026-11-02T00:00:00Z","WindowEnd":"2026-11-03T00:00:00Z"
                    })),
                };
                let day = Change {
                    object_id: "day-2".into(),
                    data: Some(json!({
                        "Id":"day-2","Source":source,"Kind":"Day",
                        "WindowStart":"2026-11-02T00:00:00Z","WindowEnd":"2026-11-03T00:00:00Z",
                        "Endpoint":[{"DeviceId":"device-1","Connections":5}]
                    })),
                    version: VERSION,
                    tenant_id: tenant.into(),
                    source_id: source.into(),
                };
                [Ok(manifest), Ok(day)].into_iter()
            };
            let error = commit(&pool, run, source, tenant, changes(), Some("next".into()), "fixture")
                .await
                .unwrap_err();
            ensure!(format!("{error:#}").contains("interrupted Endpoint window"));
            let partial: (i64, bool, bool, bool, i64) = sqlx::query_as(
                &crate::tenants::sql("SELECT (SELECT count(*) FROM collection.endpoint_window_keys WHERE prepared),
                 (SELECT publication_receipts ? 'day-2' FROM collection.batches WHERE run_id=$1),
                 (SELECT publication_receipts ? '000-manifest' FROM collection.batches WHERE run_id=$1),
                 EXISTS(SELECT 1 FROM collection.checkpoints),
                 (SELECT count(*) FROM source_endpoint_summaries WHERE active)",
                ),
            ).bind(run).fetch_one(&pool).await?;
            ensure!(partial == (500, true, false, false, 520), "Unexpected partial state: {partial:?}");
            // Guard against silently recomputing a retained prepared chunk.
            sqlx::raw_sql(&crate::tenants::sql(r#"
                DROP TRIGGER fixture_endpoint_interrupt ON collection.endpoint_window_keys;
                CREATE FUNCTION fixture_endpoint_no_replay() RETURNS trigger LANGUAGE plpgsql AS $$
                BEGIN
                 IF OLD.prepared THEN RAISE EXCEPTION 'Replayed a prepared summary'; END IF;
                 RETURN NEW;
                END $$;
                CREATE TRIGGER fixture_endpoint_no_replay BEFORE UPDATE ON collection.endpoint_window_keys
                FOR EACH ROW EXECUTE FUNCTION fixture_endpoint_no_replay();
            "#)).execute(&pool).await?;
            // Fail in a later cutover batch: no partial visibility or checkpoint,
            // but all private preparation and previous day receipts survive.
            sqlx::raw_sql(&crate::tenants::sql(r#"
                CREATE SEQUENCE fixture_cutover_count;
                CREATE FUNCTION fixture_cutover_interrupt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN
                 IF nextval('fixture_cutover_count')=501 THEN RAISE EXCEPTION 'interrupted cutover batch'; END IF;
                 RETURN NEW; END $$;
                CREATE TRIGGER fixture_cutover_interrupt BEFORE UPDATE ON source_endpoint_summaries
                FOR EACH ROW EXECUTE FUNCTION fixture_cutover_interrupt();
            "#)).execute(&pool).await?;
            let error=commit(&pool,run,source,tenant,changes(),Some("next".into()),"fixture").await.unwrap_err();
            ensure!(format!("{error:#}").contains("interrupted cutover batch"),"{error:#}");
            let rolled_back:(i64,i64,bool,bool)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_endpoint_summaries WHERE active),(SELECT count(*) FROM collection.endpoint_window_keys WHERE prepared),EXISTS(SELECT 1 FROM collection.checkpoints),(SELECT publication_receipts ? '000-manifest' FROM collection.batches WHERE run_id=$1)"))
                .bind(run).fetch_one(&pool).await?;
            ensure!(rolled_back==(520,520,false,false),"Partial cutover leaked: {rolled_back:?}");
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_cutover_interrupt ON source_endpoint_summaries")).execute(&pool).await?;
            commit(&pool, run, source, tenant, changes(), Some("next".into()), "fixture").await?;
            let published: (i64, Option<String>, bool, bool, i64) = sqlx::query_as(
                &crate::tenants::sql("SELECT (SELECT count(*) FROM source_endpoint_summaries WHERE active),
                 (SELECT data->>'Connections' FROM source_endpoint_summaries WHERE active),
                 EXISTS(SELECT 1 FROM collection.checkpoints WHERE run_id=$1 AND cursor='next'),
                 (SELECT publication_receipts ? '000-manifest' FROM collection.batches WHERE run_id=$1),
                 (SELECT count(*) FROM collection.endpoint_window_work)",
                ),
            ).bind(run).fetch_one(&pool).await?;
            ensure!(published == (1, Some("5".into()), true, true, 0), "Unexpected cutover: {published:?}");
            Ok(())
        }).await
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn usb_payloads_commit_once_and_resume() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source=crate::peripherals::SOURCE;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture','Fixture','fixture','{}')")).bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,'Fixture','Fixture',24)")).bind(source).execute(&pool).await?;
            let run=Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')")).bind(run).bind(json!([source])).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,'{}' FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,$2,'fixture')")).bind(run).bind(source).execute(&pool).await?;
            let change=|day| {
                let rows:Vec<_>=(0..100).map(|n|json!({"DeviceId":"device-1","PeripheralId":format!("IOUSB:/Hub/Storage-{n}"),"MediaName":"SSD Media","SerialNumber":format!("serial-{n}"),"BusType":"USB","VendorId":"174c","ProductId":"235c","ActionType":"RemovableStoragePolicyTriggered","FirstSeen":format!("2026-11-{day:02}T01:00:00Z"),"LastSeen":format!("2026-11-{day:02}T02:00:00Z"),"ObservationCount":100,"AdditionalFields":{"DeviceId":format!("IOUSB:/Hub/Storage-{n}"),"MediaName":"SSD Media","SerialNumber":format!("serial-{n}"),"VendorId":"174c","ProductId":"235c","BusType":"USB","RemovableStoragePolicy":"Allow and audit full access to removable media devices","UnknownNestedField":{"flags":[true,false],"value":"preserved"}}})).collect();
                Change{version:VERSION,tenant_id:"usb-fixture".into(),source_id:source.into(),object_id:format!("day-{day}"),data:Some(json!({"Id":format!("day-{day}"),"Kind":"Day","Source":source,"WindowStart":format!("2026-11-{day:02}T00:00:00Z"),"WindowEnd":format!("2026-11-{:02}T00:00:00Z",day+1),"Peripherals":rows}))}
            };
            // A failure after payload insertion must roll back both the dictionary
            // and evidence; earlier daily receipts must survive without a checkpoint.
            sqlx::raw_sql(&crate::tenants::sql("CREATE FUNCTION fixture_usb_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.object_id='day-3' THEN RAISE EXCEPTION 'interrupted USB fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_usb_failure BEFORE INSERT ON source_records FOR EACH ROW EXECUTE FUNCTION fixture_usb_failure();")).execute(&pool).await?;
            let mut failing=change(3);failing.data.as_mut().unwrap()["Peripherals"][0]["AdditionalFields"]["Uncommitted"]=json!(true);
            let error=commit(&pool,run,source,"usb-fixture",vec![Ok(change(1)),Ok(change(2)),Ok(failing)].into_iter(),Some("next".into()),"fixture").await.unwrap_err();
            ensure!(format!("{error:#}").contains("interrupted USB fixture"));
            let partial:(i64,i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_usb_payloads),(SELECT count(*) FROM source_records WHERE collection='Peripherals'),(SELECT count(*) FROM collection.checkpoints),(SELECT count(*) FROM source_usb_payloads WHERE payload ? 'Uncommitted')")).fetch_one(&pool).await?;
            ensure!(partial==(100,200,0,0),"USB rollback/partial publication failed: {partial:?}");
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_usb_failure ON source_records")).execute(&pool).await?;
            let mut tampered=change(1);tampered.data.as_mut().unwrap()["Peripherals"][0]["ObservationCount"]=json!(101);
            ensure!(commit(&pool,run,source,"usb-fixture",vec![Ok(tampered)].into_iter(),None,"fixture").await.unwrap_err().to_string().contains("differs from the frozen batch"));
            let started=std::time::Instant::now();
            commit(&pool,run,source,"usb-fixture",(1..=10).map(|day|Ok(change(day))),Some("next".into()),"fixture").await?;
            let elapsed=started.elapsed();
            let counts:(i64,i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_usb_payloads),(SELECT count(*) FROM source_records WHERE collection='Peripherals'),(SELECT count(*) FROM collection.changes WHERE run_id=$1),(SELECT count(*) FROM collection.checkpoints WHERE run_id=$1)")).bind(run).fetch_one(&pool).await?;
            ensure!(counts==(100,1000,10,1),"USB resume duplicated data or lost checkpoints: {counts:?}");
            let columns:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT columns FROM source_collections WHERE source_id=$1 AND name='Peripherals'")).bind(source).fetch_one(&pool).await?;
            for field in ["MediaName","VendorIds","VendorId","ProductId","Manufacturer","BusType","ClassGuid","ActionType","PayloadHash"] {
                ensure!(columns.as_array().unwrap().contains(&json!(field)),"Missing Explorer/Insights column {field}");
                crate::catalog_index::fields(source,"Peripherals",&[field]).map_err(|e|anyhow::anyhow!("{}",e.1))?;
            }
            let rolled_up:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT sum((data->>'ObservationCount')::bigint)::bigint FROM source_hardware_summaries WHERE source_id=$1")).bind(source).fetch_one(&pool).await?;
            ensure!(rolled_up==100000,"USB event count lost: {rolled_up}");
            let inline:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_records WHERE source_id=$1 AND data::text LIKE '%AdditionalFields%'")).bind(source).fetch_one(&pool).await?;
            ensure!(inline==0,"Full payload duplicated into parent or child inventory");
            let bytes:(i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT sum(octet_length(payload::text))::bigint,pg_total_relation_size('source_usb_payloads'),(SELECT sum(octet_length(data::text))::bigint FROM source_records WHERE source_id='defender_peripherals') FROM source_usb_payloads")).fetch_one(&pool).await?;
            println!("USB synthetic fixture: 100,000 observations / 1,000 daily rows / 100 distinct payloads; 800 new rows + 2 skipped receipts in {elapsed:?}; payload JSON {} bytes, dictionary table+indexes {} bytes, normalized inventory JSON {} bytes (excludes WAL/backups/staging).",bytes.0,bytes.1,bytes.2);
            let mut tx=pool.begin().await?;
            let first=change(1).data.unwrap();
            let manifest=json!({"Id":"000-manifest","Kind":"Manifest","Source":source});
            ensure!(crate::peripherals::store_payloads(&mut tx,"another-tenant",&manifest).await?==manifest,"Payload storage altered manifest shape");
            let normalized=crate::peripherals::store_payloads(&mut tx,"another-tenant",&first).await?;
            let again=crate::peripherals::store_payloads(&mut tx,"another-tenant",&normalized).await?;
            ensure!(normalized==again,"Reference-only resume changed stored data");
            let tenant_count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_usb_payloads WHERE tenant_id='another-tenant'")).fetch_one(&mut *tx).await?;
            ensure!(tenant_count==100,"Tenant payload isolation failed");
            tx.rollback().await?;
            Ok(())
        }).await
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn binary_workers_publish_independently_and_resume() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source=crate::binary_evidence::SOURCE;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture','Fixture','fixture','{\"collection_status\":\"Complete\"}')")).bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,'Fixture','Fixture',24)")).bind(source).execute(&pool).await?;
            let run=Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')")).bind(run).bind(json!([source])).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,'{}' FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,$2,'fixture')")).bind(run).bind(source).execute(&pool).await?;
            let change=|bucket| Change {version:VERSION,tenant_id:"binary-workers".into(),source_id:source.into(),object_id:format!("bucket-{bucket}"),data:Some(json!({"Id":format!("bucket-{bucket}"),"Source":source,"Kind":"Day","Bucket":bucket,"WindowStart":"2026-11-19T00:00:00Z","WindowEnd":"2026-11-20T00:00:00Z","Binaries":[{"DeviceId":format!("device-{bucket}"),"FileName":format!("file-{bucket}"),"FirstSeen":"2026-11-19T01:00:00Z","LastSeen":"2026-11-19T02:00:00Z","ObservationCount":1}]}))};
            let base_change=change;
            let change=|bucket| {
                let mut item=base_change(bucket);
                let entry=item.data.as_ref().unwrap()["Binaries"][0].clone();
                let entries:Vec<Value>=(0..64).map(|n| {
                    let mut row=entry.clone();
                    if n>0 {row["FileName"]=json!(format!("file-{bucket}-{n}"));}
                    row
                }).collect();
                item.data.as_mut().unwrap()["Binaries"]=json!(entries);
                item
            };
            // Block one partition while another commits: actual PostgreSQL
            // concurrency, not a task-count assertion. Then interrupt that one.
            sqlx::raw_sql(&crate::tenants::sql("CREATE FUNCTION fixture_binary_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.collection='Resources' AND NEW.source_id='defender_software_evidence' AND (SELECT count(*) FROM pg_locks WHERE pid=pg_backend_pid() AND locktype='advisory')>8 THEN RAISE EXCEPTION 'unbounded binary advisory locks'; END IF; IF NEW.collection='BinaryEvidence' AND NEW.data->>'FileName'='file-0' THEN PERFORM pg_advisory_xact_lock(918273); RAISE EXCEPTION 'interrupted binary fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_binary_failure BEFORE INSERT ON source_records FOR EACH ROW EXECUTE FUNCTION fixture_binary_failure();")).execute(&pool).await?;
            let mut blocker=pool.begin().await?;
            sqlx::query(&crate::tenants::sql("SELECT pg_advisory_xact_lock(918273)")).execute(&mut *blocker).await?;
            let publishing_pool=pool.clone();
            let changes=vec![Ok(change(0)),Ok(change(1))];
            let publishing=tokio::spawn(async move {commit(&publishing_pool,run,source,"binary-workers",changes.into_iter(),Some("next".into()),"fixture").await});
            let concurrent=tokio::time::timeout(std::time::Duration::from_secs(20),async {
                loop {
                    let saved:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT publication_receipts ? 'bucket-1' FROM collection.batches WHERE run_id=$1")).bind(run).fetch_one(&pool).await?;
                    if saved {break Ok::<_,anyhow::Error>(());}
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
            }).await;
            blocker.rollback().await?;
            let error=publishing.await?.err();
            // The worker must fail; committed work must remain independently visible.
            ensure!(concurrent.is_ok(),"Independent binary worker could not commit while another bucket waited");
            ensure!(error.is_some(),"Fixture failure was not propagated");
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_binary_failure ON source_records")).execute(&pool).await?;
            let partial:(i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_records WHERE source_id=$1 AND collection='BinaryEvidence'),(SELECT count(*) FROM collection.checkpoints WHERE run_id=$2)")).bind(source).bind(run).fetch_one(&pool).await?;
            ensure!(partial==(64,0),"Partial commit advanced checkpoint or leaked rolled-back evidence: {partial:?}");
            let mut tampered=change(1);
            tampered.data.as_mut().unwrap()["Binaries"][0]["FileName"]=json!("tampered");
            let mismatch=commit(&pool,run,source,"binary-workers",vec![Ok(tampered)].into_iter(),None,"fixture").await.unwrap_err();
            ensure!(mismatch.to_string().contains("differs from the frozen batch"),"Published receipt accepted a changed payload");
            commit(&pool,run,source,"binary-workers",vec![Ok(change(0)),Ok(change(1))].into_iter(),Some("next".into()),"fixture").await?;
            let counts:(i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_records WHERE source_id=$1 AND collection='BinaryEvidence'),(SELECT count(*) FROM collection.changes WHERE run_id=$2),(SELECT count(*) FROM collection.checkpoints WHERE run_id=$2)")).bind(source).bind(run).fetch_one(&pool).await?;
            ensure!(counts==(128,2,1),"Resume duplicated or lost binary evidence: {counts:?}");
            Ok(())
        }).await
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn device_publication_resumes_committed_records() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA IF NOT EXISTS collection"))
            .execute(&pool)
            .await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        for source in ["entra_devices", "intune_devices", "defender_devices"] {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture','Fixture','fixture','{\"collection_status\":\"Complete\"}')")).bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,'Fixture','Fixture',24)")).bind(source).execute(&pool).await?;
            let run = Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')")).bind(run).bind(json!([source])).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,'{}' FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(VERSION).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,$2,'fixture')"))
            .bind(run)
            .bind(source)
            .execute(&pool)
            .await?;
            let device = |id: &str| Change {
                version: VERSION,
                tenant_id: "device-resume".into(),
                source_id: source.into(),
                object_id: id.into(),
                data: Some(
                    json!({"Id":id,"DeviceId":if id=="one" {"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}else{"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"},"DisplayName":id,"AzureADDeviceId":if id=="one" {"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}else{"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"},"AadDeviceId":if id=="one" {"aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"}else{"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb"},"DeviceName":id,"ComputerDnsName":id,"InstalledSoftware":[{"id":"app","name":"app","displayName":"App","version":"1","vendor":"vendor","publisher":"vendor","platform":"Windows"}],"SoftwareInventory":[]}),
                ),
            };
            sqlx::raw_sql(&crate::tenants::sql("CREATE OR REPLACE FUNCTION public.fixture_device_failure() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.object_id='two' AND NEW.collection='Resources' THEN FOR i IN 1..500 LOOP EXIT WHEN EXISTS(SELECT 1 FROM collection.batches WHERE source_id=NEW.source_id AND publication_receipts ? 'one'); PERFORM pg_sleep(0.01); END LOOP; RAISE EXCEPTION 'interrupted fixture'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_device_failure BEFORE INSERT ON source_records FOR EACH ROW EXECUTE FUNCTION public.fixture_device_failure();")).execute(&pool).await?;
            let failure = commit(
                &pool,
                run,
                source,
                "device-resume",
                if source=="entra_devices" {vec![Ok(device("one")), Ok(device("two"))]} else {vec![Ok(device("two")),Ok(device("one"))]}.into_iter(),
                Some("next-cursor".into()),
                "fixture",
            )
            .await
            .unwrap_err();
            ensure!(
                failure.to_string().contains("interrupted fixture"),
                "Unexpected failure: {failure}"
            );
            sqlx::query(&crate::tenants::sql("DROP TRIGGER fixture_device_failure ON source_records")).execute(&pool).await?;
            let state: Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('receipts',publication_receipts,'status',status,'checkpoint',EXISTS(SELECT 1 FROM collection.checkpoints WHERE run_id=$1),'records',(SELECT count(*) FROM source_current_records WHERE source_id=$2 AND collection='Resources'),'partial',(SELECT metadata->>'collection_status' FROM source_documents WHERE id=$2)) FROM collection.batches WHERE run_id=$1 AND source_id=$2")).bind(run).bind(source).fetch_one(&pool).await?;
            ensure!(
                state["receipts"].get("one").is_some()
                    && state["status"] == "Publishing"
                    && state["checkpoint"] == false
                    && state["records"] == 1
                    && state["partial"] == "Partial",
                "Interrupted publication lost its receipt or advanced checkpoint: {state}"
            );
            // A changed payload may not silently replace an already committed receipt.
            let mut altered = device("one");
            altered.data.as_mut().unwrap()["DisplayName"] = json!("tampered");
            let mismatch = commit(
                &pool,
                run,
                source,
                "device-resume",
                vec![Ok(altered)].into_iter(),
                None,
                "fixture",
            )
            .await
            .unwrap_err();
            ensure!(
                mismatch
                    .to_string()
                    .contains("differs from the frozen batch"),
                "Changed receipt was accepted"
            );
            commit(
                &pool,
                run,
                source,
                "device-resume",
                vec![Ok(device("one")), Ok(device("two"))].into_iter(),
                Some("next-cursor".into()),
                "fixture",
            )
            .await?;
            let counts:(i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_current_records WHERE source_id=$2 AND collection='Resources'),(SELECT count(*) FROM collection.changes WHERE run_id=$1),(SELECT count(*) FROM collection.record_versions WHERE run_id=$1)")).bind(run).bind(source).fetch_one(&pool).await?;
            ensure!(
                counts == (2, 2, 0),
                "Resume duplicated data, changes or versions: {counts:?}"
            );
            if crate::device_inventory::is_source(source) {
                let installations:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM endpoint_installations WHERE source_id=$1"))
                    .bind(source).fetch_one(&pool).await?;
                ensure!(installations==2,"Device receipts committed without their searchable installations: {installations}");
                let mismatch:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_collections c WHERE source_id=$1 AND count<>(SELECT count(*) FROM source_records r WHERE r.source_id=c.source_id AND r.collection=c.name AND r.retired_at IS NULL))"))
                    .bind(source).fetch_one(&pool).await?;
                ensure!(!mismatch,"Deferred source counters disagree with accepted records");
                let snapshot_sql=crate::tenants::sql("SELECT jsonb_build_object('records',(SELECT jsonb_agg(to_jsonb(r) ORDER BY row_id) FROM source_records r WHERE source_id=$1),'installations',(SELECT jsonb_agg(to_jsonb(i) ORDER BY installation_id) FROM endpoint_installations i WHERE source_id=$1),'releases',(SELECT jsonb_agg(to_jsonb(r) ORDER BY release_id) FROM endpoint_releases r),'versions',(SELECT count(*) FROM collection.record_versions),'changes',(SELECT count(*) FROM collection.changes),'counts',(SELECT jsonb_agg(to_jsonb(c) ORDER BY name) FROM source_collections c WHERE source_id=$1))");
                let original:Value=sqlx::query_scalar(&crate::tenants::sql(&snapshot_sql)).bind(source).fetch_one(&pool).await?;
                let mut interrupted=device("one");
                interrupted.data.as_mut().unwrap()["InstalledSoftware"]=json!([]);
                let mut tx=pool.begin().await?;
                sqlx::query(&crate::tenants::sql("SELECT public.begin_device_publication('public','')")).execute(&mut *tx).await?;
                let mut ordinal=crate::collection_store::max_ordinal(&mut *tx,source).await?;
                apply_change(&mut tx,run,source,"device-resume",&interrupted,&mut ordinal).await?;
                let pending:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM endpoint_installations WHERE source_id=$1"))
                    .bind(source).fetch_one(&mut *tx).await?;
                ensure!(pending==1,"Net removal did not update searchable installation in the device transaction");
                tx.rollback().await?;
                let restored:Value=sqlx::query_scalar(&crate::tenants::sql(&snapshot_sql)).bind(source).fetch_one(&pool).await?;
                ensure!(restored==original,"Rollback changed evidence, projections, counters, revisions or audit");
            }
            let cursor: String = sqlx::query_scalar(&crate::tenants::sql("SELECT cursor FROM collection.checkpoints WHERE run_id=$1 AND source_id=$2"))
            .bind(run)
            .bind(source)
            .fetch_one(&pool)
            .await?;
            ensure!(cursor == "next-cursor", "Final checkpoint missing");
            let state: String = sqlx::query_scalar(&crate::tenants::sql("SELECT metadata->>'collection_status' FROM source_documents WHERE id=$1"))
            .bind(source)
            .fetch_one(&pool)
            .await?;
            ensure!(state == "Complete", "Resumed source remains partial");
            sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Complete' WHERE id=$1"))
                .bind(run)
                .execute(&pool)
                .await?;
        }
        Ok(())
        }).await
    }

    #[tokio::test]
    #[ignore = "requires isolated SAM_COLLECTOR_TEST_DATABASE_URL with directory fixtures"]
    async fn jira_manifest_and_scheduler_fixture() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_COLLECTOR_TEST_DATABASE_URL")?).await?;
        let tenant: String = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT metadata->>'tenant_id' FROM source_documents WHERE id='users'",
        ))
        .fetch_one(&pool)
        .await?;
        let manifest:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_object_agg(id,imported_at::text) FROM source_documents WHERE id IN ('enterprise','users')")).fetch_one(&pool).await?;
        for source in ["svr", "sdhc_guests"] {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,'Fixture',$1,24)")).bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture',$1,'fixture',$2)")).bind(source).bind(json!({"tenant_id":tenant,"collection_status":"Complete"})).execute(&pool).await?;
            let run = Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')")).bind(run).bind(json!([source])).execute(&pool).await?;
            let dependencies = if source == "svr" {
                manifest.clone()
            } else {
                json!({})
            };
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$3,$4 FROM source_documents WHERE id=$2")).bind(run).bind(source).bind(VERSION).bind(&dependencies).execute(&pool).await?;
            let guard = crate::collection_schedule::source(&pool, run, source, &tenant).await?;
            assert!(matches!(
                guard,
                crate::collection_schedule::Source::Ready(_)
            ));
            let snapshots: i64 = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT count(*) FROM collection.input_snapshots WHERE run_id=$1",
            ))
            .bind(run)
            .fetch_one(&pool)
            .await?;
            assert_eq!(snapshots, 0, "Jira must use its own enrichment manifest");
            if source == "svr" {
                for dep in ["enterprise", "users"] {
                    let free: bool = sqlx::query_scalar(&crate::tenants::sql(
                        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
                    ))
                    .bind(crate::collection_schedule::key("publish", dep))
                    .fetch_one(&pool)
                    .await?;
                    assert!(
                        !free,
                        "Optional enrichment input must stay stable while SVR runs"
                    );
                }
            }
            // Previously failed jobs retain incompatible generic snapshots. Resume
            // must validate Jira's real manifest instead of that unrelated snapshot.
            let old_versions = if source == "svr" {
                json!({})
            } else {
                manifest.clone()
            };
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.input_snapshots(run_id,source_id,tenant_id,inputs) VALUES($1,$2,$3,$4)")).bind(run).bind(source).bind(&tenant).bind(json!({"versions":old_versions})).execute(&pool).await?;
            check_baseline(&pool, run, source).await?;
            sqlx::query(&crate::tenants::sql(
                "UPDATE collection.plans SET dependencies=$2 WHERE run_id=$1",
            ))
            .bind(run)
            .bind(json!({"users":"outdated-generation"}))
            .execute(&pool)
            .await?;
            assert!(check_baseline(&pool, run, source)
                .await
                .unwrap_err()
                .to_string()
                .contains("Dependency users changed"));
            drop(guard);
            crate::collection_schedule::release(&pool, run, source).await?;
            sqlx::query(&crate::tenants::sql(
                "DELETE FROM collection.input_snapshots WHERE run_id=$1",
            ))
            .bind(run)
            .execute(&pool)
            .await?;
            sqlx::query(&crate::tenants::sql(
                "DELETE FROM collection.plans WHERE run_id=$1",
            ))
            .bind(run)
            .execute(&pool)
            .await?;
            sqlx::query(&crate::tenants::sql(
                "DELETE FROM collection.runs WHERE id=$1",
            ))
            .bind(run)
            .execute(&pool)
            .await?;
            sqlx::query(&crate::tenants::sql(
                "DELETE FROM source_documents WHERE id=$1",
            ))
            .bind(source)
            .execute(&pool)
            .await?;
            sqlx::query(&crate::tenants::sql(
                "DELETE FROM source_connections WHERE id=$1",
            ))
            .bind(source)
            .execute(&pool)
            .await?;
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires isolated SAM_COLLECTOR_TEST_DATABASE_URL with users fixture"]
    async fn streamed_publication_rolls_back_on_final_hash_failure() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_COLLECTOR_TEST_DATABASE_URL")?).await?;
        let (id,tenant,before):(String,String,Value)=sqlx::query_as(&crate::tenants::sql("SELECT object_id,tenant_id,data FROM source_current_records WHERE source_id='users' AND collection='Users' ORDER BY object_id LIMIT 1")).fetch_one(&pool).await?;
        let run = Uuid::new_v4();
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture','[\"users\"]','Running')")).bind(run).execute(&pool).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$2,'{}' FROM source_documents WHERE id='users'"))
            .bind(run).bind(VERSION).execute(&pool).await?;
        let path = std::env::temp_dir().join(format!("sam-atomic-{run}.jsonl"));
        let mut file = std::fs::File::create(&path)?;
        // A valid removal is applied inside the transaction BEFORE the iterator
        // discovers the wrong hash at EOF. It must never become visible.
        write_change(
            &mut file,
            &Change {
                version: VERSION,
                tenant_id: tenant.clone(),
                source_id: "users".into(),
                object_id: id.clone(),
                data: None,
            },
            "users",
            &tenant,
        )?;
        let result = commit(
            &pool,
            run,
            "users",
            &tenant,
            StagedChanges::open(&path, "incorrect-hash", "users", &tenant)?,
            None,
            "incorrect-hash",
        )
        .await;
        assert!(result.unwrap_err().to_string().contains("hash mismatch"));
        assert_eq!(retained_record(&pool, "users", &id).await?, Some(before));
        let changes: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.changes WHERE run_id=$1",
        ))
        .bind(run)
        .fetch_one(&pool)
        .await?;
        assert_eq!(changes, 0);
        let checkpoints: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.checkpoints WHERE run_id=$1",
        ))
        .bind(run)
        .fetch_one(&pool)
        .await?;
        assert_eq!(checkpoints, 0);
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.plans WHERE run_id=$1",
        ))
        .bind(run)
        .execute(&pool)
        .await?;
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.runs WHERE id=$1",
        ))
        .bind(run)
        .execute(&pool)
        .await?;
        std::fs::remove_file(path)?;
        Ok(())
    }

    #[test]
    fn streamed_batches_reject_corruption_duplicates_and_wrong_scope() -> Result<()> {
        let path = std::env::temp_dir().join(format!("sam-stream-{}.jsonl", Uuid::new_v4()));
        let tenant = Uuid::new_v4().to_string();
        let change = Change {
            version: VERSION,
            tenant_id: tenant.clone(),
            source_id: "users".into(),
            object_id: Uuid::new_v4().to_string(),
            data: None,
        };
        let mut file = std::fs::File::create(&path)?;
        write_change(&mut file, &change, "users", &tenant)?;
        let hash = staged_hash(&path)?;
        assert_eq!(
            StagedChanges::open(&path, &hash, "users", &tenant)?
                .collect::<Result<Vec<_>>>()?
                .len(),
            1
        );
        assert!(StagedChanges::open(&path, &hash, "groups", &tenant)?
            .collect::<Result<Vec<_>>>()
            .is_err());
        assert!(StagedChanges::open(&path, &hash, "users", "foreign")?
            .collect::<Result<Vec<_>>>()
            .is_err());
        // A change after the preflight pass must still fail at publication EOF.
        file.write_all(b" ")?;
        assert!(StagedChanges::open(&path, &hash, "users", &tenant)?
            .collect::<Result<Vec<_>>>()
            .is_err());
        let mut file = std::fs::File::create(&path)?;
        write_change(&mut file, &change, "users", &tenant)?;
        write_change(&mut file, &change, "users", &tenant)?;
        let hash = staged_hash(&path)?;
        assert!(StagedChanges::open(&path, &hash, "users", &tenant)?
            .collect::<Result<Vec<_>>>()
            .is_err());
        std::fs::write(&path, b"")?;
        assert_eq!(
            StagedChanges::open(&path, &staged_hash(&path)?, "users", &tenant)?.count(),
            0
        );
        std::fs::remove_file(path)?;
        Ok(())
    }
    #[test]
    fn graph_not_found_is_a_removal_but_other_graph_errors_are_not() {
        assert!(graph_object_not_found(&anyhow::anyhow!(
            "Graph returned HTTP 404"
        )));
        assert!(!graph_object_not_found(&anyhow::anyhow!(
            "Graph returned HTTP 429"
        )));
    }
    #[test]
    fn target_manager_is_optional_and_never_rejects_the_user() {
        let mut user = json!({});
        apply_target_manager(&mut user, Ok(None));
        assert_eq!(user["ManagerCollectionStatus"], "NotAssigned");
        assert!(user["ManagerId"].is_null());

        apply_target_manager(&mut user, Ok(Some(json!({"displayName":"Malformed"}))));
        assert_eq!(user["ManagerCollectionStatus"], "Unavailable");
        assert!(user["ManagerId"].is_null());

        apply_target_manager(&mut user, Err(()));
        assert_eq!(user["ManagerCollectionStatus"], "Unavailable");

        apply_target_manager(
            &mut user,
            Ok(Some(
                json!({"id":"manager-id","displayName":"Manager","userPrincipalName":"manager@example.test"}),
            )),
        );
        assert_eq!(user["ManagerCollectionStatus"], "Complete");
        assert_eq!(user["ManagerId"], "manager-id");
    }
    #[test]
    fn opaque_assignment_keys_and_scopes() {
        let id = "11111111-1111-4111-8111-111111111111";
        let mut c = Change {
            version: VERSION,
            tenant_id: id.into(),
            source_id: "assignments".into(),
            object_id: "AbC_opaque".into(),
            data: Some(
                json!({"AppRoleAssignmentId":"AbC_opaque","PrincipalId":id,"PrincipalType":"User","AppRoleId":"00000000-0000-0000-0000-000000000000","ServicePrincipalId":id,"ResourceId":id}),
            ),
        };
        assert!(validate(&c, "assignments", id).is_ok());
        c.data.as_mut().unwrap()["ResourceId"] = json!("bad");
        assert!(validate(&c, "assignments", id).is_err());
    }
    #[test]
    fn incomplete_group_blocks_promotion() {
        let id = "11111111-1111-4111-8111-111111111111";
        let c = Change {
            version: VERSION,
            tenant_id: id.into(),
            source_id: "groups".into(),
            object_id: id.into(),
            data: Some(json!({"ResourceId":id,"MemberCount":1,"Members":[]})),
        };
        assert!(validate(&c, "groups", id).is_err());
        assert!(validate(&c, "groups", "other-tenant").is_err());
    }
}

#[cfg(test)]
#[path = "collector_incremental_tests.rs"]
mod incremental_tests;
