//! Shared Python schema validator and read-only workbook mapping preview.
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::{
    path::{Path, PathBuf},
    process::Stdio,
    time::Duration,
};
use tokio::io::AsyncWriteExt;

static CHECKS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);

fn runtime() -> PathBuf {
    PathBuf::from(
        std::env::var("SAM_QUALITY_RUNTIME").unwrap_or_else(|_| "/opt/sam-quality".into()),
    )
}

pub async fn builtin() -> ApiResult<Value> {
    let bytes = tokio::fs::read(runtime().join("scripts/portfolio-input-schema.json"))
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "The workbook schema runtime is unavailable.".into(),
            )
        })?;
    serde_json::from_slice(&bytes)
        .map_err(|_| crate::invalid("The packaged workbook schema is invalid."))
}

pub async fn check(schema: &Value, workbook: Option<&Path>, sheet: &str) -> ApiResult<Value> {
    if schema.to_string().len() > 200000 {
        return Err(crate::invalid("Workbook schema exceeds 200 KB."));
    }
    let _permit = CHECKS.try_acquire().map_err(|_| {
        ApiError(
            StatusCode::TOO_MANY_REQUESTS,
            "Two schema checks are running. Retry shortly.".into(),
        )
    })?;
    let mut command = tokio::process::Command::new("python3");
    command.arg(runtime().join("scripts/Preview-PortfolioSchema.py"));
    if let Some(path) = workbook {
        command.arg(path);
    }
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|_| {
            ApiError(
                StatusCode::SERVICE_UNAVAILABLE,
                "The workbook schema validator could not start.".into(),
            )
        })?;
    let mut stdin = child
        .stdin
        .take()
        .ok_or_else(|| crate::invalid("Schema validator input is unavailable."))?;
    stdin
        .write_all(
            json!({"schema":schema,"sheet":sheet})
                .to_string()
                .as_bytes(),
        )
        .await
        .map_err(|_| crate::invalid("Schema validator input failed."))?;
    drop(stdin);
    let result = tokio::time::timeout(Duration::from_secs(30), child.wait_with_output())
        .await
        .map_err(|_| {
            ApiError(
                StatusCode::GATEWAY_TIMEOUT,
                "Schema preview timed out. No settings changed.".into(),
            )
        })?
        .map_err(|_| crate::invalid("Schema validation failed."))?;
    let value: Value = serde_json::from_slice(&result.stdout)
        .map_err(|_| crate::invalid("Schema validator returned an invalid result."))?;
    if !result.status.success() || value["valid"] != true {
        return Err(crate::invalid(
            value["message"]
                .as_str()
                .unwrap_or("Invalid workbook schema."),
        ));
    }
    Ok(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    version: i64,
    schema: Value,
    drive_id: String,
    item_id: String,
    etag: String,
    sheet: String,
}

pub async fn preview(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Preview>,
) -> ApiResult<Json<Value>> {
    crate::ingestion_setup::admin(&app, &headers)?;
    if input.sheet.is_empty() || input.sheet.len() > 100 {
        return Err(crate::invalid("Choose a worksheet."));
    }
    let saved = crate::portfolio_settings::read(&app).await?;
    if saved["version"] != input.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Settings changed. Reload before previewing the schema.".into(),
        ));
    }
    check(&input.schema, None, &input.sheet).await?;
    let graph = crate::sharepoint::Delegated::new(&app, &headers).await?;
    let (bytes, provenance) = graph
        .workbook(&input.drive_id, &input.item_id, &input.etag)
        .await?;
    let dir = std::env::temp_dir().join(format!("sam-schema-{}", uuid::Uuid::new_v4()));
    tokio::fs::create_dir(&dir)
        .await
        .map_err(|_| crate::invalid("Schema preview staging failed."))?;
    let path = dir.join("workbook.xlsx");
    let result = async {
        tokio::fs::write(&path, bytes)
            .await
            .map_err(|_| crate::invalid("Schema preview workbook staging failed."))?;
        let mut result = check(&input.schema, Some(&path), &input.sheet).await?;
        result["workbook"] = provenance;
        result["settings_version"] = json!(input.version);
        Ok(Json(result))
    }
    .await;
    let _ = tokio::fs::remove_dir_all(dir).await;
    result
}
