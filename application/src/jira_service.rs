//! DSUS-only configuration and durable readiness. The controller never sees the token.
use crate::{
    jira::{Config, Jira},
    ApiError, ApiResult, App,
};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

async fn authorize(app: &App, headers: &HeaderMap, write: bool) -> ApiResult<String> {
    if !write {
        let user = crate::permissions::require(app, headers, "collection.read").await?;
        return Ok(user.name);
    }
    let user = if write {
        crate::authorize_write(app, headers)?
    } else {
        crate::identity(app, headers)?
    };
    if user.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Jira SVR configuration requires a DSUS administrator.".into(),
        ));
    }
    Ok(user.name)
}
fn invalid(e: anyhow::Error) -> ApiError {
    ApiError(StatusCode::UNPROCESSABLE_ENTITY, e.to_string())
}
pub async fn configuration(pool: &PgPool) -> Result<(Config, i64)> {
    ensure!(
        crate::tenants::current().is_none(),
        "Jira connector is available only in DSUS"
    );
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT configuration,version FROM jira_connector WHERE id='DSUS'",
    ))
    .fetch_optional(pool)
    .await?
    .context("Configure Jira SVR connectivity first")?;
    let c: Config = serde_json::from_value(row.get("configuration"))?;
    c.validate()?;
    Ok((c, row.get("version")))
}
pub async fn ready(pool: &PgPool, version: i64) -> Result<()> {
    let passed:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM jira_checks WHERE config_version=$1 AND status='Passed' AND completed_at>now()-interval '24 hours' AND NOT EXISTS(SELECT 1 FROM jira_checks n WHERE n.config_version=$1 AND n.created_at>jira_checks.created_at))")).bind(version).fetch_one(pool).await?;
    ensure!(
        passed,
        "Validate Jira readiness for the current configuration before collection"
    );
    Ok(())
}
pub async fn status(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    authorize(&app, &headers, false).await?;
    let config:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('configuration',configuration,'version',version,'updated_at',updated_at,'actor',actor) FROM jira_connector WHERE id='DSUS'")).fetch_optional(&app.pool).await?;
    // A killed readiness Job must not leave the UI permanently queued.
    sqlx::query(&crate::tenants::sql("UPDATE jira_checks SET status='Failed',completed_at=now(),result=jsonb_build_object('message','Readiness worker timed out; retry validation') WHERE status IN ('Queued','Running') AND created_at<now()-interval '30 minutes'")).execute(&app.pool).await?;
    let checks: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(c) FROM jira_checks c ORDER BY created_at DESC LIMIT 10",
    ))
    .fetch_all(&app.pool)
    .await?;
    let observation:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('last_attempt_at',last_attempt_at,'last_success_at',last_success_at,'last_error',last_error,'observation',observation) FROM source_connections WHERE id='svr'")).fetch_optional(&app.pool).await?;
    let runs:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(r) FROM collection.runs r WHERE (sources ? 'svr' OR sources ? 'sdhc_guests') ORDER BY created_at DESC LIMIT 10")).fetch_all(&app.pool).await?;
    let version = config
        .as_ref()
        .and_then(|c| c["version"].as_i64())
        .unwrap_or(0);
    Ok(Json(
        json!({"can_manage":crate::identity(&app, &headers).is_ok_and(|u| u.role == "admin"),"configured":config.is_some(),"connection":config,"checks":checks,"ready":ready(&app.pool,version).await.is_ok(),"source":observation,"runs":runs,"job_configured":std::env::var("DELTA_JOB_IMAGE").is_ok(),"scope":"DSUS","scheduled":crate::nightly_collection::status(&app.pool).await?["enabled"].as_bool().unwrap_or(false)}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    configuration: Config,
    version: i64,
}
pub async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Save>,
) -> ApiResult<Json<Value>> {
    let actor = authorize(&app, &headers, true).await?;
    input.configuration.validate().map_err(invalid)?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key("configuration", "jira"))
    .execute(&mut *tx)
    .await?;
    let previous: Option<i64> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT version FROM jira_connector WHERE id='DSUS' FOR UPDATE",
    ))
    .fetch_optional(&mut *tx)
    .await?;
    let active:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM jira_checks WHERE status IN ('Queued','Running') AND created_at>now()-interval '30 minutes')")).fetch_one(&mut *tx).await?;
    if active {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Finish the active Jira readiness check before changing configuration.".into(),
        ));
    }
    if previous.unwrap_or(0) != input.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Jira configuration changed; refresh before saving.".into(),
        ));
    }
    let version = input.version + 1;
    let config = json!(input.configuration);
    sqlx::query(&crate::tenants::sql("INSERT INTO jira_connector(id,configuration,version,actor) VALUES('DSUS',$1,$2,$3) ON CONFLICT(id) DO UPDATE SET configuration=EXCLUDED.configuration,version=EXCLUDED.version,actor=EXCLUDED.actor,updated_at=now()")).bind(&config).bind(version).bind(&actor).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO jira_config_history(version,configuration,actor) VALUES($1,$2,$3)",
    ))
    .bind(version)
    .bind(config)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Json(json!({"version":version,"ready":false})))
}
pub async fn test(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let actor = authorize(&app, &headers, true).await?;
    let (_, version) = configuration(&app.pool).await.map_err(invalid)?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT version FROM jira_connector WHERE id='DSUS' FOR UPDATE",
    ))
    .fetch_one(&mut *tx)
    .await?;
    let existing:Option<Uuid>=sqlx::query_scalar(&crate::tenants::sql("SELECT id FROM jira_checks WHERE config_version=$1 AND status IN ('Queued','Running') AND created_at>now()-interval '30 minutes' ORDER BY created_at DESC LIMIT 1")).bind(version).fetch_optional(&mut *tx).await?;
    if let Some(id) = existing {
        return Ok(Json(json!({"id":id,"status":"Queued"})));
    }
    let id = Uuid::new_v4();
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO jira_checks(id,config_version,status,actor) VALUES($1,$2,'Queued',$3)",
    ))
    .bind(id)
    .bind(version)
    .bind(actor)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    if std::env::var("DELTA_JOB_IMAGE").is_ok() {
        if let Err(e) = crate::delta_job::launch_command(
            id,
            vec!["jira-check".into(), "--id".into(), id.to_string()],
            None,
        )
        .await
        {
            sqlx::query(&crate::tenants::sql(
                "UPDATE jira_checks SET status='Failed',completed_at=now(),result=$2 WHERE id=$1",
            ))
            .bind(id)
            .bind(json!({"message":"Readiness Job launch failed; inspect controller logs"}))
            .execute(&app.pool)
            .await?;
            eprintln!("Jira readiness job launch: {e:#}");
            return Err(ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "Jira readiness Job could not start.".into(),
            ));
        }
    }
    Ok(Json(json!({"id":id,"status":"Queued"})))
}
pub async fn check(pool: &PgPool, id: Uuid) -> Result<()> {
    let version:i64=sqlx::query_scalar(&crate::tenants::sql("UPDATE jira_checks SET status='Running' WHERE id=$1 AND status='Queued' RETURNING config_version")).bind(id).fetch_optional(pool).await?.context("Readiness check is missing or not queued")?;
    let outcome:Result<Value>=async {
        let (config,current)=configuration(pool).await?;ensure!(current==version,"Jira configuration changed; start a new readiness check");
        let jira=Jira::new(&config).await?;let (jql,fields)=jira.scope(&config).await?;
        let page=jira.page(&jql,&fields,None,1).await?;
        let issues=page["issues"].as_array().context("Jira search returned no issues array")?;
        ensure!(page["isLast"].is_boolean(),"Jira search returned no completion marker");
        let sample=issues.iter().take(1).map(|r|crate::jira::shape(r,&config,&fields)).collect::<Result<Vec<_>>>()?;
        Ok(json!({"message":"Key Vault, Jira account, filter, required fields and sample shape verified","resolved_jql":jql,"fields":fields,"sample":sample,"sample_count":sample.len(),"secret_version":jira.secret_version,"empty":issues.is_empty()}))
    }.await;
    let (status, result) = match &outcome {
        Ok(v) => ("Passed", v.clone()),
        Err(e) => ("Failed", json!({"message":e.to_string()})),
    };
    sqlx::query(&crate::tenants::sql("UPDATE jira_checks SET status=$2,result=$3,completed_at=now() WHERE id=$1 AND status='Running'")).bind(id).bind(status).bind(result).execute(pool).await?;
    outcome.map(|_| ())
}
pub async fn prepare(pool: &PgPool, source: &str) -> Result<(Config, i64)> {
    anyhow::ensure!(
        ["svr", "sdhc_guests"].contains(&source) && crate::tenants::current().is_none(),
        "Unsupported Jira workspace/source"
    );
    let label = if source == "svr" {
        "Jira software vendor requests"
    } else {
        "SDHC guest access requests"
    };
    let (config, version) = configuration(pool).await?;

    let directory: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT metadata->>'tenant_id' FROM source_documents WHERE id='users'",
    ))
    .fetch_optional(pool)
    .await?
    .flatten();
    let directory =
        Uuid::parse_str(&directory.context("Collect DSUS directory users before Jira SVR")?)
            .context("DSUS directory provenance is invalid")?
            .to_string();
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$2,$1,24) ON CONFLICT(id) DO NOTHING")).bind(source).bind(label).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($2,$3,$2,'',$1) ON CONFLICT(id) DO NOTHING")).bind(json!({"tenant_id":directory,"collection_status":"Pending"})).bind(source).bind(label).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok((config, version))
}
