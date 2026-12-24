//! SharePoint portfolio review. Assessment never publishes; publication is explicit.
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::{path::PathBuf, time::Duration};
use uuid::Uuid;

pub const FINGERPRINT_SQL:&str="SELECT md5(COALESCE(jsonb_agg(jsonb_build_object('id',id,'source',source) ORDER BY id)::text,'[]')) FROM assets";
fn hash(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}
fn temp(id: Uuid) -> PathBuf {
    std::env::temp_dir().join(format!("sam-quality-{id}"))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Assess {
    drive_id: String,
    item_id: String,
    etag: String,
    sheet: String,
    skip_blocked_rows: bool,
    group_contracts: bool,
    date_order: Option<String>,
    overrides: Option<Value>,
    currency_policy: Option<Value>,
    rules: Option<Value>,
    settings_version: Option<i64>,
}
pub(crate) fn validate_overrides(value: Option<&Value>) -> ApiResult<()> {
    if let Some(value) = value {
        if value.get("Rules").is_some() {
            return Err(crate::invalid("Import a rules catalog in Rules & policies. For reviewed corrections, download overrides-template.json from an assessment and upload the completed template."));
        }
        if !value["Cells"].is_array()
            || !value["WorkbookSha256"]
                .as_str()
                .is_some_and(|s| s.len() == 64 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            || value.get("NewEntries").is_some_and(|v| !v.is_array())
        {
            return Err(crate::invalid("Reviewed corrections require an overrides-template.json document with WorkbookSha256 and a Cells array."));
        }
    }
    Ok(())
}
pub async fn assess(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Assess>,
) -> ApiResult<(StatusCode, Json<Value>)> {
    let user = crate::ingestion_setup::admin(&app, &headers)?;
    validate_overrides(input.overrides.as_ref())?;
    let saved = crate::portfolio_settings::read(&app).await?;
    if input
        .settings_version
        .is_some_and(|v| saved["version"] != v)
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Portfolio settings changed. Reload before assessing.".into(),
        ));
    }
    let builtin = crate::portfolio_settings::builtin_rules().await?;
    let rules = input.rules.unwrap_or_else(|| builtin.clone());
    crate::portfolio_settings::validate_rules(&rules, &builtin)?;
    if input.sheet.trim().is_empty()
        || input.sheet.len() > 100
        || input
            .date_order
            .as_deref()
            .is_some_and(|s| !["MDY", "DMY"].contains(&s))
    {
        return Err(crate::invalid("Choose a worksheet and valid date order."));
    }
    let graph = crate::sharepoint::Delegated::new(&app, &headers).await?;
    let (bytes, mut provenance) = graph
        .workbook(&input.drive_id, &input.item_id, &input.etag)
        .await?;
    provenance["sha256"] = json!(hash(&bytes));
    let options = json!({"sheet":input.sheet,"skip_blocked_rows":input.skip_blocked_rows,"group_contracts":input.group_contracts,"date_order":input.date_order,"overrides":input.overrides,"currency_policy":input.currency_policy,"rules":rules,"input_schema":saved["active_schema"],"schema_settings_version":saved["version"]});
    let (baseline, fingerprint) = baseline(&app.pool).await?;
    let id = Uuid::new_v4();
    // Serialize submissions across administrators; never allow an unbounded subprocess queue.
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind("portfolio-assessment")
    .execute(&mut *tx)
    .await?;
    let active:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM platform_portfolio_assessments WHERE status='Running' AND updated_at>now()-interval '6 minutes'")).fetch_one(&mut *tx).await?;
    if active >= 2 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Two workbook assessments are running. Wait for completion.".into(),
        ));
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO platform_portfolio_assessments(id,actor,status,workbook,options,baseline_hash) VALUES($1,$2,'Running',$3,$4,$5)")).bind(id).bind(&user.name).bind(&provenance).bind(&options).bind(fingerprint).execute(&mut *tx).await?;
    tx.commit().await?;
    tokio::spawn(async move {
        let result = evaluate(&app.pool, id, bytes, baseline, options).await;
        match result {
            Ok((report, html, artifact)) => {
                let artifact_hash = artifact.as_ref().map(|v| hash(v.to_string().as_bytes()));
                let status = if artifact.is_some() {
                    "Ready"
                } else {
                    "Blocked"
                };
                let _=sqlx::query(&crate::tenants::sql("UPDATE platform_portfolio_assessments SET status=$2,report=$3,report_html=$4,artifact=$5,artifact_hash=$6,updated_at=now(),message='Assessment complete. No portfolio data changed.' WHERE id=$1")).bind(id).bind(status).bind(report).bind(html).bind(artifact).bind(artifact_hash).execute(&app.pool).await;
            }
            Err(e) => {
                eprintln!("Portfolio assessment {id} failed: {e:#}");
                let _=sqlx::query(&crate::tenants::sql("UPDATE platform_portfolio_assessments SET status='Failed',updated_at=now(),message='Quality assessment failed. No portfolio data changed; inspect the service log.' WHERE id=$1")).bind(id).execute(&app.pool).await;
            }
        }
        let _ = tokio::fs::remove_dir_all(temp(id)).await;
    });
    Ok((
        StatusCode::ACCEPTED,
        Json(json!({"id":id,"status":"Running"})),
    ))
}
async fn baseline(pool: &PgPool) -> ApiResult<(Value, String)> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ",
    ))
    .execute(&mut *tx)
    .await?;
    let fingerprint: String = sqlx::query_scalar(&crate::tenants::sql(FINGERPRINT_SQL))
        .fetch_one(&mut *tx)
        .await?;
    let sources:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT source FROM assets WHERE source->>'source_asset_id' IS NOT NULL AND source->>'source_record_id' IS NOT NULL ORDER BY id")).fetch_all(&mut *tx).await?;
    if sources.is_empty() {
        return Err(crate::invalid(
            "Import an initial portfolio baseline before reconciling SharePoint workbooks.",
        ));
    }
    let mut records = Vec::new();
    let mut assets = Vec::new();
    for source in sources {
        if ![
            "DSUS",
            "UnknownTenant",
            "617c6097-e5ba-42f8-b131-11b4d05a73ca",
        ]
        .contains(&source["tenant"].as_str().unwrap_or(""))
        {
            return Err(crate::invalid(
                "Portfolio baseline contains an unexpected tenant.",
            ));
        }
        records.push(json!({"SourceRecordId":source["source_record_id"],"SourceRowNumber":source["source_row"],"SourceFields":source["source_fields"]}));
        assets.push(json!({"SoftwareAssetId":source["source_asset_id"],"SourceRecordId":source["source_record_id"]}));
    }
    tx.commit().await?;
    Ok((
        json!({"ArtifactType":"SoftwareAssetManagementInventory","SchemaVersion":"1.0","TenantCode":"DSUS","RecordCount":records.len(),"SourceRecords":records,"SoftwareAssets":assets}),
        fingerprint,
    ))
}
async fn evaluate(
    pool: &PgPool,
    id: Uuid,
    bytes: Vec<u8>,
    baseline: Value,
    options: Value,
) -> anyhow::Result<(Value, String, Option<Value>)> {
    let dir = temp(id);
    tokio::fs::create_dir(&dir).await?;
    for (name, bytes) in [
        ("workbook.xlsx", bytes),
        ("baseline.json", serde_json::to_vec(&baseline)?),
        ("options.json", serde_json::to_vec(&options)?),
    ] {
        tokio::fs::write(dir.join(name), bytes).await?;
    }
    let runtime = PathBuf::from(
        std::env::var("SAM_QUALITY_RUNTIME").unwrap_or_else(|_| "/opt/sam-quality".into()),
    );
    let mut command = tokio::process::Command::new("python3");
    command
        .arg(runtime.join("scripts/Run-PortfolioPortalQuality.py"))
        .arg(&dir)
        .kill_on_drop(true)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    let mut child = command.spawn()?;
    let deadline = tokio::time::sleep(Duration::from_secs(300));
    tokio::pin!(deadline);
    let mut tick = tokio::time::interval(Duration::from_secs(1));
    let mut previous = Vec::new();
    let status = loop {
        tokio::select! {
            result = child.wait() => break result?,
            _ = &mut deadline => anyhow::bail!("Quality assessment timed out after 300 seconds"),
            _ = tick.tick() => {
                if let Ok(bytes) = tokio::fs::read(dir.join("progress.json")).await {
                    if bytes != previous && bytes.len() <= 16384 {
                        let progress: Value = serde_json::from_slice(&bytes)?;
                        sqlx::query(&crate::tenants::sql("UPDATE platform_portfolio_assessments SET report=jsonb_build_object('Progress',$2::jsonb),updated_at=now() WHERE id=$1 AND status='Running'"))
                            .bind(id).bind(progress).execute(pool).await?;
                        previous = bytes;
                    }
                }
            }
        }
    };
    anyhow::ensure!(
        matches!(status.code(), Some(0 | 2)),
        "Shared quality runtime failed"
    );
    let result = dir.join("result");
    let mut report: Value =
        serde_json::from_slice(&tokio::fs::read(result.join("quality-report.json")).await?)?;
    let mut html = tokio::fs::read_to_string(result.join("quality-report.html")).await?;
    let mut files = serde_json::Map::new();
    for name in [
        "contract-groups.json",
        "review-plan.json",
        "quality-rules.json",
        "resolution-plan.json",
        "quality-report.json",
        "input-schema.json",
        "overrides-template.json",
        "currency-policy.json",
        "skipped-rows.json",
    ] {
        if let Ok(bytes) = tokio::fs::read(result.join(name)).await {
            files.insert(name.into(), serde_json::from_slice(&bytes)?);
        }
        html = html.replace(
            &format!("href=\"{name}\""),
            &format!("href=\"/service/api/portfolio-assessments/{id}/files/{name}\""),
        );
    }
    html = html.replace(
        "href=\"Entra_SoftwareAssetManagementInventory_DSUS_quality.json\"",
        &format!("href=\"/service/api/portfolio-assessments/{id}/artifact\""),
    );
    report["_Files"] = Value::Object(files);
    // Never trust a path from a generated document; select the one fixed output.
    let artifact = if report["PreparedArtifact"].is_string() {
        Some(serde_json::from_slice(
            &tokio::fs::read(
                result.join("Entra_SoftwareAssetManagementInventory_DSUS_quality.json"),
            )
            .await?,
        )?)
    } else {
        None
    };
    Ok((report, html, artifact))
}
async fn row(app: &App, headers: &HeaderMap, id: Uuid) -> ApiResult<sqlx::postgres::PgRow> {
    crate::permissions::require(app, headers, "collection.read").await?;
    if crate::identity(app, headers)?.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Portfolio intake requires a platform administrator.".into(),
        ));
    }
    sqlx::query(&crate::tenants::sql(
        "SELECT * FROM platform_portfolio_assessments WHERE id=$1",
    ))
    .bind(id)
    .fetch_optional(&app.pool)
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Assessment not found.".into()))
}
pub async fn list(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "collection.read").await?;
    if crate::identity(&app, &headers)?.role != "admin" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Portfolio intake requires a platform administrator.".into(),
        ));
    }
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'actor',actor,'created_at',created_at,'status',CASE WHEN status='Running' AND updated_at<now()-interval '6 minutes' THEN 'Interrupted' ELSE status END,'workbook',workbook,'summary',report->'Summary','message',message) FROM platform_portfolio_assessments ORDER BY created_at DESC LIMIT 25")).fetch_all(&app.pool).await?;
    Ok(Json(json!({"rows":rows})))
}
pub async fn detail(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Json<Value>> {
    let row = row(&app, &headers, id).await?;
    let status: String = row.get("status");
    let updated: chrono::DateTime<chrono::Utc> = row.get("updated_at");
    Ok(Json(
        json!({"id":id,"status":if status=="Running" && chrono::Utc::now()-updated>chrono::Duration::minutes(6){"Interrupted"}else{&status},"updated_at":updated,"workbook":row.get::<Value,_>("workbook"),"report":row.get::<Option<Value>,_>("report"),"artifact_hash":row.get::<Option<String>,_>("artifact_hash"),"message":row.get::<String,_>("message"),"created_at":row.get::<chrono::DateTime<chrono::Utc>,_>("created_at"),"actor":row.get::<String,_>("actor"),"options":row.get::<Value,_>("options")}),
    ))
}
pub async fn report(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let row = row(&app, &headers, id).await?;
    let mut html = row
        .get::<Option<String>, _>("report_html")
        .ok_or_else(|| crate::invalid("Report is not ready."))?;
    // Older persisted reports defaulted to corrections and hid a schema-only blocker.
    // Adjust the initial view only; retain every finding and the original evidence.
    if row
        .get::<Option<Value>, _>("report")
        .is_some_and(|v| v["Summary"]["Blockers"].as_u64().unwrap_or(0) > 0)
    {
        html = blocked_report_view(html);
    }
    Ok(([(header::CONTENT_TYPE,"text/html; charset=utf-8"),(header::CONTENT_DISPOSITION,"inline; filename=portfolio-quality-report.html"),(header::CONTENT_SECURITY_POLICY,"sandbox allow-scripts allow-downloads; default-src 'none'; style-src 'unsafe-inline'; script-src 'unsafe-inline'; img-src data:; frame-ancestors 'self'; base-uri 'none'; form-action 'none'")],html).into_response())
}
fn blocked_report_view(html: String) -> String {
    html.replace("value=\"Corrected\" selected", "value=\"Corrected\"")
        .replace("value=\"Blocker\">", "value=\"Blocker\" selected>")
        .replace(
            "level.value='Corrected';rule.value=''",
            "level.value='Blocker';rule.value=''",
        )
}
pub async fn artifact(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
) -> ApiResult<Response> {
    let row = row(&app, &headers, id).await?;
    let artifact = row
        .get::<Option<Value>, _>("artifact")
        .ok_or_else(|| crate::invalid("No validated artifact is available."))?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json"),
            (
                header::CONTENT_DISPOSITION,
                "attachment; filename=portfolio-quality.json",
            ),
        ],
        serde_json::to_string_pretty(&artifact).unwrap(),
    )
        .into_response())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Publish {
    artifact_hash: String,
}
pub async fn publish(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<Uuid>,
    Json(input): Json<Publish>,
) -> ApiResult<Json<Value>> {
    let user = crate::ingestion_setup::admin(&app, &headers)?;
    let row = row(&app, &headers, id).await?;
    if row.get::<String, _>("status") != "Ready"
        || row.get::<Option<String>, _>("artifact_hash").as_deref() != Some(&input.artifact_hash)
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Select the current ready assessment before importing.".into(),
        ));
    }
    let gate = crate::admin::operation_gate(&app.pool).await?;
    let active: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM collection.runs WHERE status IN ('Queued','Running'))",
    ))
    .fetch_one(&app.pool)
    .await?;
    if active {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Wait for active collection to complete before portfolio import.".into(),
        ));
    }
    let artifact: Value = row.get::<Option<Value>, _>("artifact").unwrap();
    let temp_id = Uuid::new_v4();
    let directory = temp(temp_id);
    tokio::fs::create_dir(&directory)
        .await
        .map_err(crate::ingestion_setup::error)?;
    let file = directory.join("portfolio-quality.json");
    tokio::fs::write(&file, serde_json::to_vec(&artifact).unwrap())
        .await
        .map_err(crate::ingestion_setup::error)?;
    let result = crate::importer::import_checked(
        &app.pool,
        &file,
        None,
        Some((&row.get::<String, _>("baseline_hash"), id, &user.name)),
    )
    .await;
    let _ = tokio::fs::remove_dir_all(directory).await;
    if let Err(e) = result {
        return Err(ApiError(
            StatusCode::CONFLICT,
            format!("Import rejected: {e}. Reassess if the portfolio has changed."),
        ));
    }
    gate.commit().await?;
    Ok(Json(json!({"status":"Published","id":id})))
}

pub async fn finish_publish(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    id: Uuid,
    actor: &str,
) -> anyhow::Result<()> {
    sqlx::query(&crate::tenants::sql("UPDATE platform_portfolio_assessments SET status='Published',published_at=now(),updated_at=now(),message='Validated portfolio artifact imported.' WHERE id=$1")).bind(id).execute(&mut **tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) SELECT 'portfolio-intake',id::text,$2,'Publish assessed workbook',jsonb_build_object('artifact_hash',artifact_hash,'workbook',workbook) FROM platform_portfolio_assessments WHERE id=$1")).bind(id).bind(actor).execute(&mut **tx).await?;
    Ok(())
}

pub async fn file(
    State(app): State<App>,
    headers: HeaderMap,
    Path((id, name)): Path<(Uuid, String)>,
) -> ApiResult<Response> {
    let row = row(&app, &headers, id).await?;
    let report = row
        .get::<Option<Value>, _>("report")
        .ok_or_else(|| crate::invalid("Report is not ready."))?;
    if ![
        "contract-groups.json",
        "review-plan.json",
        "quality-rules.json",
        "resolution-plan.json",
        "quality-report.json",
        "input-schema.json",
        "overrides-template.json",
        "currency-policy.json",
        "skipped-rows.json",
    ]
    .contains(&name.as_str())
    {
        return Err(crate::invalid("Unknown report attachment."));
    }
    let data = report["_Files"].get(&name).ok_or_else(|| {
        ApiError(
            StatusCode::NOT_FOUND,
            "Report attachment not available.".into(),
        )
    })?;
    Ok((
        [
            (header::CONTENT_TYPE, "application/json".to_owned()),
            (
                header::CONTENT_DISPOSITION,
                format!("attachment; filename={name}"),
            ),
        ],
        serde_json::to_string_pretty(data).unwrap(),
    )
        .into_response())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn corrections_require_a_bound_template_not_a_rule_catalog() {
        assert!(validate_overrides(None).is_ok());
        assert!(validate_overrides(Some(&json!({"Rules":[]}))).is_err());
        assert!(validate_overrides(Some(&json!({"Cells":[]}))).is_err());
        assert!(validate_overrides(Some(
            &json!({"WorkbookSha256":"a".repeat(64),"Cells":[],"NewEntries":[]})
        ))
        .is_ok());
    }

    #[test]
    fn historical_blocked_reports_open_and_reset_to_blockers() {
        let old = "<option value=\"Corrected\" selected>Fixed</option><option value=\"Blocker\">Blocked</option>level.value='Corrected';rule.value=''";
        let updated = blocked_report_view(old.into());
        assert!(updated.contains("value=\"Blocker\" selected>"));
        assert!(updated.contains("level.value='Blocker';rule.value=''"));
        assert!(!updated.contains("value=\"Corrected\" selected"));
    }
}
