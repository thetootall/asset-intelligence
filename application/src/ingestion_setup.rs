//! Observed setup, explicit schedule management, and fixed AKS scheduled workers.
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use chrono::{DateTime, Duration, Timelike, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub fn routes() -> axum::Router<App> {
    use axum::http::header;
    use axum::routing::{get, post};
    axum::Router::new()
        .merge(crate::collector_editor::routes())
        .route("/service/api/collector-scopes/:id", get(crate::collector_scope::get).put(crate::collector_scope::save))
        .route("/service/api/configuration-profiles/:id", get(crate::collector_profiles::get))
        .route("/service/api/configuration-profiles/:id/preview", post(crate::collector_profiles::preview).layer(axum::extract::DefaultBodyLimit::max(768*1024)))
        .merge(crate::jamf_service::routes())
        .route("/service/assets/jamf.js",get(||async{([(header::CONTENT_TYPE,"text/javascript")],include_str!("../web/jamf.js"))}))
        .route("/service/api/portfolio-assessments/:id/files/:name",get(crate::portfolio_intake::file))
        .route("/service/api/setup",get(status))
        .route("/service/api/portfolio-schema/preview",post(crate::portfolio_schema::preview).layer(axum::extract::DefaultBodyLimit::max(256*1024)))
        .route("/service/api/portfolio-settings",get(crate::portfolio_settings::get).post(crate::portfolio_settings::save).layer(axum::extract::DefaultBodyLimit::max(768*1024)))
        .route("/service/api/setup-definitions",post(add_definition))
        .route("/service/api/setup/:id",post(save))
        .route("/service/api/sharepoint/config",get(crate::sharepoint::config))
        .route("/service/api/sharepoint/browse",post(crate::sharepoint::browse))
        .route("/service/api/portfolio-assessments",get(crate::portfolio_intake::list).post(crate::portfolio_intake::assess).layer(axum::extract::DefaultBodyLimit::max(768*1024)))
        .route("/service/api/portfolio-assessments/:id",get(crate::portfolio_intake::detail))
        .route("/service/api/portfolio-assessments/:id/report",get(crate::portfolio_intake::report))
        .route("/service/api/portfolio-assessments/:id/artifact",get(crate::portfolio_intake::artifact))
        .route("/service/api/portfolio-assessments/:id/publish",post(crate::portfolio_intake::publish))
        .route("/service/assets/ingestion-setup.js",get(||async{([(header::CONTENT_TYPE,"text/javascript")],include_str!("../web/ingestion-setup.js"))}))
        .route("/service/assets/ingestion-setup.css",get(||async{([(header::CONTENT_TYPE,"text/css")],include_str!("../web/ingestion-setup.css"))}))
        .route("/service/assets/sharepoint-picker.js",get(||async{([(header::CONTENT_TYPE,"text/javascript")],include_str!("../web/sharepoint-picker.js"))}))
        .route("/service/assets/sharepoint-callback.js",get(||async{([(header::CONTENT_TYPE,"text/javascript")],include_str!("../web/sharepoint-callback.js"))}))
        .route("/service/sharepoint-callback.html",get(||async{([(header::CONTENT_TYPE,"text/html; charset=utf-8"),(header::REFERRER_POLICY,"no-referrer")],"<!doctype html><html lang='en'><meta charset='utf-8'><title>SharePoint connection</title><script src='/service/assets/sharepoint-callback.js' defer></script><p>Completing SharePoint sign-in. You can close this window.</p></html>")}))
        .route("/service/assets/portfolio-intake.js",get(||async{([(header::CONTENT_TYPE,"text/javascript")],include_str!("../web/portfolio-intake.js"))}))
}

#[derive(Default, Deserialize)]
pub struct Scope {
    pub tenant: Option<String>,
}
pub fn workspace() -> String {
    crate::tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into())
}
pub fn error(e: impl std::fmt::Display) -> ApiError {
    ApiError(
        StatusCode::BAD_GATEWAY,
        format!("Setup operation failed: {e}"),
    )
}
pub fn admin(app: &App, headers: &HeaderMap) -> ApiResult<crate::User> {
    let user = crate::authorize_write(app, headers)?;
    if user.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Collection setup requires a platform administrator.".into(),
        ));
    }
    Ok(user)
}
pub async fn target(
    app: &App,
    headers: &HeaderMap,
    scope: &Scope,
) -> ApiResult<Option<crate::tenants::Tenant>> {
    match scope.tenant.as_deref() {
        None | Some("DSUS") => Ok(None),
        Some(code) => Ok(Some(
            crate::tenants::accessible(app, headers, code, false).await?,
        )),
    }
}
pub async fn status(
    State(app): State<App>,
    headers: HeaderMap,
    Query(scope): Query<Scope>,
) -> ApiResult<Json<Value>> {
    let user = crate::permissions::require(&app, &headers, "collection.read").await?;
    let target = target(&app, &headers, &scope).await?;
    let future = observed(&app, user.role == "admin" && !app.read_only);
    let result = if let Some(t) = target {
        crate::tenants::in_scope(t, future).await
    } else {
        future.await
    };
    let mut result = result?;
    result["can_edit_sources"] = json!(
        !app.read_only
            && crate::tenants::current().is_none()
            && scope.tenant.as_deref().is_none_or(|s| s == "DSUS")
            && crate::permissions::require(&app, &headers, "collection.sources.edit")
                .await
                .is_ok()
    );
    result["can_import_ad"] = json!(
        !app.read_only
            && scope.tenant.as_deref().is_none_or(|s| s == "DSUS")
            && crate::permissions::require(&app, &headers, "ad.ingest")
                .await
                .is_ok()
    );
    Ok(Json(result))
}
pub async fn observed(app: &App, can_manage: bool) -> ApiResult<Value> {
    let workspace = workspace();
    let settings: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(s) FROM platform_ingestion_setups s WHERE workspace=$1",
    ))
    .bind(&workspace)
    .fetch_all(&app.pool)
    .await?;
    let retained = crate::collection_contract::retained_status(&app.pool).await?;
    let mut contracts = crate::service::contracts();
    if workspace == "DSUS" {
        contracts.push(json!({"id":"ad","collection":"Records / CloudEvidence","key":"id","upstream":"Classic AD normalized snapshot","shaping":"Stage-ADInventory.py preserves original attributes, group membership and collection timestamps. Initial import validates tenant and schema; an existing snapshot cannot be replaced by this control.","graph_endpoints":[],"dependencies":[],"rows":"/api/ad/bootstrap","export":"/api/ad/export.csv"}));
    }
    let connections:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'label',label,'enabled',enabled,'last_success_at',last_success_at,'last_attempt_at',last_attempt_at,'last_error',last_error) FROM source_connections")).fetch_all(&app.pool).await?;
    let definitions = match &app.source_root {
        Some(root) => crate::sources::registry(&app.pool, root)
            .await
            .map(|m| m.sources)
            .unwrap_or_default(),
        None => vec![],
    };
    let kube = kube("GET", "", None).await;
    let cronjobs = kube
        .as_ref()
        .ok()
        .and_then(|v| v["items"].as_array())
        .cloned()
        .unwrap_or_default();
    let mut ids: Vec<String> = contracts
        .iter()
        .filter_map(|v| v["id"].as_str().map(str::to_owned))
        .collect();
    ids.extend(
        retained
            .iter()
            .filter_map(|v| v["id"].as_str().map(str::to_owned)),
    );
    if workspace == "DSUS" {
        ids.extend(definitions.iter().map(|d| d.id.clone()));
    }
    if workspace != "DSUS" {
        ids.retain(|id| {
            crate::delta::SOURCES.contains(&id.as_str())
                || (crate::defender::is_source(id)
                    || crate::device_inventory::is_source(id)
                    || id == crate::entra_devices::SOURCE)
                || crate::authority::is_source(id)
        });
    }
    ids.sort();
    ids.dedup();
    ids.retain(|id| crate::sources::collector_source(id));
    let runs:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'sources',sources,'status',status,'created_at',created_at,'completed_at',completed_at,'message',message) FROM collection.runs ORDER BY created_at DESC LIMIT 100")).fetch_all(&app.pool).await?;
    let ad: Option<Value> = if workspace == "DSUS" {
        sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('imported_at',imported_at,'metadata',metadata,'sha256',sha256) FROM platform_ad_snapshot WHERE singleton")).fetch_optional(&app.pool).await?
    } else {
        None
    };
    let ad_count: i64 = if workspace == "DSUS" {
        sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM platform_ad_records WHERE collection='Records'",
        ))
        .fetch_one(&app.pool)
        .await?
    } else {
        0
    };
    // Publication is committed atomically with the portfolio import. Validation attempts
    // must never advance freshness, nor replace the legacy JSON source provenance.
    let portfolio_import: Option<Value> = if workspace == "DSUS" {
        sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('assessment_id',id,'published_at',published_at,'workbook_name',workbook->>'name','workbook_modified_at',workbook->>'modified_at') FROM platform_portfolio_assessments WHERE status='Published' AND published_at IS NOT NULL ORDER BY published_at DESC,id DESC LIMIT 1"))
            .fetch_optional(&app.pool).await?
    } else {
        None
    };
    let portfolio_count: Option<i64> = if portfolio_import.is_some() {
        Some(
            sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM assets"))
                .fetch_one(&app.pool)
                .await?,
        )
    } else {
        None
    };
    let sources=ids.into_iter().map(|id| {
        let connection=connections.iter().find(|r|r["id"]==id);
        let setting=settings.iter().find(|r|r["source_id"]==id);
        let retained=retained.iter().find(|r|r["id"]==id);
        let contract=contracts.iter().find(|r|r["id"]==id);
        let definition=definitions.iter().find(|d|d.id==id);
        let name=cron_name(&workspace,&id);
        let cron=cronjobs.iter().find(|j|j["metadata"]["name"]==name);
        let latest=runs.iter().find(|r|r["sources"].as_array().is_some_and(|s|s.iter().any(|s|s==&id)));
        let live=crate::delta::SOURCES.contains(&id.as_str()) || crate::authority::is_source(&id) || ["svr","sdhc_guests","defender_cloud_apps","defender_endpoint","defender_identity_logons","defender_identity_queries","defender_peripherals","defender_software_evidence","entra_devices","intune_devices","defender_devices"].contains(&id.as_str());
        let mode=setting.map(|s|s["mode"].clone()).unwrap_or_else(||json!(if live {"manual"} else {"static"}));
        let schedule=cron.and_then(|c|c["spec"]["schedule"].as_str());
        let suspended=cron.and_then(|c|c["spec"]["suspend"].as_bool()).unwrap_or(false);
        json!({"id":id,"label":connection.and_then(|c|c["label"].as_str()).or_else(||definition.map(|d|d.label.as_str())).unwrap_or(match id.as_str() {"ad"=>"Classic AD","defender_identity_logons"=>"Defender identity authentication","defender_identity_queries"=>"Defender directory queries (LDAP)","defender_peripherals"=>"Observed USB peripherals","defender_software_evidence"=>"Binary execution evidence","intune_devices"=>"Intune devices","defender_devices"=>"Defender devices",_=>&id}),"connection":connection,"mode":mode,"version":setting.map(|s|s["version"].clone()).unwrap_or(json!(0)),"configured":setting,"live_available":live,"contract":contract,"retained":retained,"last_run":latest,
            "portfolio_import":if id=="sam" {portfolio_import.clone()}else{None},
            "ownership":ownership(&id),"ad_snapshot":if id=="ad" {ad.clone()}else{None},
            "static_import":if workspace=="DSUS" {serde_json::to_value(definition).unwrap_or(Value::Null)} else {Value::Null},
            "cron":cron.map(|c|json!({"name":name,"schedule":c["spec"]["schedule"],"timezone":c["spec"]["timeZone"],"suspended":suspended,"last_scheduled_at":c["status"]["lastScheduleTime"],"last_successful_at":c["status"]["lastSuccessfulTime"],"active":c["status"]["active"],"next_sync_at":if suspended {None}else{schedule.and_then(|s|next_sync(s,Utc::now()))}})),
            "schedule_observed":kube.is_ok(),"record_count":if id=="ad" && ad.is_some() {json!(ad_count)}else if id=="sam" && portfolio_count.is_some() {json!(portfolio_count)}else{retained.map(|r|r["record_count"].clone()).unwrap_or(Value::Null)}})
    }).collect::<Vec<_>>();
    Ok(
        json!({"workspace":workspace,"can_manage":can_manage,"observed_at":Utc::now(),"schedule_error":kube.err().map(|e|e.to_string()),"sources":sources,"history_window":"Latest 100 collection runs"}),
    )
}

fn ownership(source: &str) -> Value {
    let tables = match source {
        "ad" => vec!["platform_ad_snapshot", "platform_ad_records"],
        "sam" | "dashboard" | "workbook" => vec![
            "assets",
            "snapshots",
            "findings",
            "source_documents",
            "source_collections",
            "source_current_records",
        ],
        "it_landscape" => vec![
            "it_applications",
            "it_snapshots",
            "source_documents",
            "source_collections",
            "source_current_records",
        ],
        _ => vec![
            "source_documents",
            "source_collections",
            "source_current_records",
            "collection.runs",
            "collection.events",
            "collection.plans",
            "collection.partitions",
            "collection.enrichment_partitions",
            "collection.activity_days",
            "collection.batches",
            "collection.checkpoints",
            "collection.changes",
        ],
    };
    json!({"workspace":workspace(),"tables":tables,"control_tables":["source_connections","source_ingestion_runs","platform_ingestion_setups","platform_source_definitions","audit"],"note":"Accepted evidence and collection controls are separate from platform management. Additional tenants use their own prefixed domain tables; central setup records are workspace scoped."})
}

pub async fn add_definition(
    State(app): State<App>,
    headers: HeaderMap,
    Json(definition): Json<crate::sources::SourceDefinition>,
) -> ApiResult<Json<Value>> {
    let user = crate::collector_editor::authorize(&app, &headers).await?;
    crate::sources::validate_definition(&definition).map_err(|e| crate::invalid(&e.to_string()))?;
    if !crate::sources::collector_source(&definition.id) {
        return Err(crate::invalid(
            "Derived dashboards are not collector sources.",
        ));
    }
    let root = app
        .source_root
        .as_ref()
        .ok_or_else(|| crate::invalid("The collector staging directory is not configured."))?;
    if root.join("connections.json").exists() {
        let registry = crate::sources::read_manifest(root).map_err(error)?;
        if registry.sources.iter().any(|d| d.id == definition.id) {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "This source already has a staged definition. Open its source settings.".into(),
            ));
        }
    }
    // Existing source readers enforce regular-file/path, size and shape checks.
    let observation =
        crate::sources::observe(root, &definition).map_err(|e| crate::invalid(&e.to_string()))?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("source-definition:{}", definition.id))
    .execute(&mut *tx)
    .await?;
    let saved=sqlx::query(&crate::tenants::sql("INSERT INTO platform_source_definitions(workspace,source_id,definition,actor) VALUES('DSUS',$1,$2,$3) ON CONFLICT DO NOTHING"))
        .bind(&definition.id).bind(json!(definition)).bind(&user.name).execute(&mut *tx).await?;
    if saved.rows_affected() != 1 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Source definition already exists. Refresh setup.".into(),
        ));
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('source-setup',$1,$2,'Define staged source',$3)"))
        .bind(&definition.id).bind(&user.name).bind(json!(definition)).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"saved":true,"source_id":definition.id,"observation":observation,"message":"Source defined and validated. No evidence imported."}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    version: i64,
    mode: String,
    schedule: Option<String>,
    suspended: bool,
}
pub fn valid_schedule(s: &str) -> bool {
    if s == "*/15 * * * *" {
        return true;
    }
    let f = s.split_whitespace().collect::<Vec<_>>();
    f.len() == 5
        && f[0].parse::<u32>().is_ok_and(|v| v < 60)
        && (f[1] == "*" || f[1].parse::<u32>().is_ok_and(|v| v < 24))
        && f[2..] == ["*", "*", "*"]
}
pub fn next_sync(s: &str, now: DateTime<Utc>) -> Option<DateTime<Utc>> {
    if !valid_schedule(s) {
        return None;
    }
    let f = s.split_whitespace().collect::<Vec<_>>();
    let start = now.with_second(0)?.with_nanosecond(0)?;
    (1..=1440).map(|m| start + Duration::minutes(m)).find(|t| {
        (if f[0] == "*/15" {
            t.minute() % 15 == 0
        } else {
            f[0].parse::<u32>().ok() == Some(t.minute())
        }) && (f[1] == "*" || f[1].parse::<u32>().ok() == Some(t.hour()))
    })
}
fn cron_name(workspace: &str, source: &str) -> String {
    format!(
        "sam-sync-{}-{}",
        workspace.to_lowercase(),
        source.replace('_', "-")
    )
}
pub async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Path(source): Path<String>,
    Query(scope): Query<Scope>,
    Json(change): Json<Change>,
) -> ApiResult<Json<Value>> {
    let user = admin(&app, &headers)?;
    let target = target(&app, &headers, &scope).await?;
    let future = save_scoped(&app, &source, &change, &user.name);
    let result = if let Some(t) = target {
        crate::tenants::in_scope(t, future).await
    } else {
        future.await
    };
    result.map(Json)
}
async fn save_scoped(app: &App, source: &str, c: &Change, actor: &str) -> ApiResult<Value> {
    if source != "ad"
        && !crate::service::contracts()
            .iter()
            .any(|v| v["id"] == source)
    {
        return Err(crate::invalid("Unknown source."));
    }
    if !["static", "manual", "scheduled"].contains(&c.mode.as_str()) {
        return Err(crate::invalid("Unknown ingestion mode."));
    }
    if crate::tenants::current().is_some()
        && !(crate::delta::SOURCES.contains(&source)
            || (crate::defender::is_source(source)
                || crate::device_inventory::is_source(source)
                || source == crate::entra_devices::SOURCE)
            || crate::authority::is_source(source))
    {
        return Err(crate::invalid("This source is available only in DSUS."));
    }
    if !crate::sources::collector_source(source) {
        return Err(crate::invalid(
            "Derived dashboards are available in Insights, not collection sources.",
        ));
    }
    let live = crate::delta::SOURCES.contains(&source)
        || [
            "svr",
            "sdhc_guests",
            "defender_cloud_apps",
            "defender_endpoint",
            "defender_identity_logons",
            "defender_identity_queries",
            "defender_peripherals",
            "defender_software_evidence",
            "entra_devices",
            "intune_devices",
            "defender_devices",
        ]
        .contains(&source)
        || crate::authority::is_source(source);
    if c.mode != "static" && !live {
        return Err(crate::invalid("This source supports static import only."));
    }
    if c.mode == "scheduled" && !c.schedule.as_deref().is_some_and(valid_schedule) {
        return Err(crate::invalid(
            "Select a supported UTC schedule: every 15 minutes, hourly or daily.",
        ));
    }
    if c.mode == "static" && live {
        return Err(crate::invalid("Live sources retain their collector and checkpoint. Use initial seed imports only before live collection."));
    }
    let workspace = workspace();
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("ingestion-setup:{workspace}:{source}"))
    .execute(&mut *tx)
    .await?;
    let before:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(s) FROM platform_ingestion_setups s WHERE workspace=$1 AND source_id=$2 FOR UPDATE")).bind(&workspace).bind(source).fetch_optional(&mut *tx).await?;
    if before
        .as_ref()
        .and_then(|v| v["version"].as_i64())
        .unwrap_or(0)
        != c.version
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Setup changed. Refresh before saving.".into(),
        ));
    }
    let name = cron_name(&workspace, source);
    if c.mode == "scheduled" {
        let tenant = crate::tenants::current();
        let mut job = crate::delta_job::template(
            Uuid::new_v4(),
            vec!["scheduled-sync".into(), "--source".into(), source.into()],
            tenant.as_ref().map(|t| t.code.as_str()),
        )
        .map_err(error)?;
        // The scheduled pod is a dispatcher. Actual collection keeps the normal
        // run-id Job identity, worker account and recovery path.
        job["spec"]["template"]["metadata"]["labels"] =
            json!({"app.kubernetes.io/name":"software-asset-manager-scheduler"});
        job["spec"]["activeDeadlineSeconds"] = json!(120);
        let spec = &mut job["spec"]["template"]["spec"];
        spec["serviceAccountName"] = json!("software-asset-manager-service");
        spec["automountServiceAccountToken"] = json!(true);
        spec["containers"][0]["volumeMounts"] = json!([]);
        spec["volumes"] = json!([]);
        let cron = json!({"apiVersion":"batch/v1","kind":"CronJob","metadata":{"name":name,"labels":{"app.kubernetes.io/managed-by":"sam-ingestion-setup"}},"spec":{"schedule":c.schedule,"timeZone":"Etc/UTC","suspend":c.suspended,"concurrencyPolicy":"Forbid","startingDeadlineSeconds":300,"successfulJobsHistoryLimit":2,"failedJobsHistoryLimit":3,"jobTemplate":{"spec":job["spec"]}}});
        kube("PATCH", &name, Some(&cron)).await.map_err(error)?;
    } else if before.as_ref().is_some_and(|v| v["mode"] == "scheduled") {
        kube("DELETE", &name, None).await.map_err(error)?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO platform_ingestion_setups(workspace,source_id,mode,schedule,suspended,actor) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(workspace,source_id) DO UPDATE SET mode=EXCLUDED.mode,schedule=EXCLUDED.schedule,suspended=EXCLUDED.suspended,actor=EXCLUDED.actor,updated_at=now(),version=platform_ingestion_setups.version+1")).bind(&workspace).bind(source).bind(&c.mode).bind(&c.schedule).bind(c.suspended).bind(actor).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('source-setup',$1,$2,'Configure ingestion',$3,$4)")).bind(source).bind(actor).bind(before).bind(json!({"mode":c.mode,"schedule":c.schedule,"suspended":c.suspended,"workspace":workspace})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(json!({"saved":true,"version":c.version+1}))
}
pub async fn scheduled(pool: &PgPool, source: &str) -> anyhow::Result<()> {
    let enabled:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM platform_ingestion_setups WHERE workspace=$1 AND source_id=$2 AND mode='scheduled' AND NOT suspended)")).bind(workspace()).bind(source).fetch_one(pool).await?;
    anyhow::ensure!(enabled, "Schedule disabled or configuration missing");
    let mut sources = vec![source.to_owned()];
    if crate::authority::is_source(source) {
        sources.insert(0, "users".into());
    }
    // Read the current controller image pin so retained schedules never launch
    // an old collection image after a GitOps rollout.
    let deployment=kube_request("GET", "/apis/apps/v1/namespaces/software-asset-manager/deployments/software-asset-manager-service", None).await?;
    let image = deployment["spec"]["template"]["spec"]["containers"]
        .as_array()
        .and_then(|cs| cs.iter().find(|c| c["name"] == "web"))
        .and_then(|c| c["env"].as_array())
        .and_then(|es| es.iter().find(|e| e["name"] == "DELTA_JOB_IMAGE"))
        .and_then(|e| e["value"].as_str())
        .ok_or_else(|| anyhow::anyhow!("Current worker image unavailable"))?;
    std::env::set_var("DELTA_JOB_IMAGE", image);
    let id = crate::delta::enqueue(pool, &sources, "AKS scheduled sync").await?;
    crate::delta::dispatch(pool, id)
        .await
        .map_err(|e| anyhow::anyhow!(e.1))
}
pub async fn kube(method: &str, name: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    kube_request(
        method,
        &format!(
            "/apis/batch/v1/namespaces/software-asset-manager/cronjobs{}{}",
            if name.is_empty() { "" } else { "/" },
            name
        ),
        body,
    )
    .await
}
async fn kube_request(method: &str, path: &str, body: Option<&Value>) -> anyhow::Result<Value> {
    let (client, url, token) = if let Some(base) = fixture_endpoint("SAM_KUBE_TEST_URL")? {
        (
            reqwest::Client::builder()
                .timeout(std::time::Duration::from_secs(10))
                .build()?,
            format!("{}{path}", base.trim_end_matches('/')),
            String::new(),
        )
    } else {
        let token =
            tokio::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/token")
                .await
                .map_err(|_| {
                    anyhow::anyhow!("AKS schedule observation unavailable on this backend")
                })?;
        let ca = tokio::fs::read("/var/run/secrets/kubernetes.io/serviceaccount/ca.crt").await?;
        let client = reqwest::Client::builder()
            .add_root_certificate(reqwest::Certificate::from_pem(&ca)?)
            .timeout(std::time::Duration::from_secs(10))
            .build()?;
        (
            client,
            format!(
                "https://{}:443{path}",
                std::env::var("KUBERNETES_SERVICE_HOST")?
            ),
            token,
        )
    };
    let mut request = client
        .request(method.parse()?, url)
        .bearer_auth(token.trim());
    if let Some(body) = body {
        request = request
            .header("Content-Type", "application/apply-patch+yaml")
            .query(&[("fieldManager", "sam-ingestion-setup")])
            .body(serde_json::to_string(body)?);
    }
    let response = request.send().await?;
    if method == "DELETE" && response.status() == reqwest::StatusCode::NOT_FOUND {
        return Ok(json!({}));
    }
    anyhow::ensure!(
        response.status().is_success(),
        "AKS schedule request returned HTTP {}",
        response.status()
    );
    Ok(response.json().await?)
}
pub fn fixture_endpoint(name: &str) -> anyhow::Result<Option<String>> {
    match std::env::var(name) {
        Ok(value) => {
            anyhow::ensure!(
                std::env::var("APP_ENV").as_deref() == Ok("development"),
                "Fixture transport is forbidden outside development"
            );
            let url = reqwest::Url::parse(&value)?;
            anyhow::ensure!(
                url.scheme() == "http"
                    && matches!(
                        url.host_str(),
                        Some("127.0.0.1" | "localhost" | "host.docker.internal")
                    )
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.query().is_none()
                    && url.fragment().is_none()
                    && url.path() == "/",
                "Fixture transport must be a local HTTP origin"
            );
            Ok(Some(value))
        }
        Err(_) => Ok(None),
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schedules_are_bounded_and_utc() {
        for s in ["*/15 * * * *", "0 * * * *", "59 23 * * *"] {
            assert!(valid_schedule(s));
        }
        for s in [
            "* * * * *",
            "60 1 * * *",
            "0 24 * * *",
            "@reboot",
            "0 1 * * * evil",
        ] {
            assert!(!valid_schedule(s));
        }
        let now = DateTime::parse_from_rfc3339("2026-11-04T23:59:59Z")
            .unwrap()
            .with_timezone(&Utc);
        assert_eq!(
            next_sync("*/15 * * * *", now).unwrap().to_rfc3339(),
            "2026-11-05T00:00:00+00:00"
        );
    }
}
