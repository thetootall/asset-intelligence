//! Executive portfolio measures are derived views, never collection sources.
use crate::{ApiResult, App};
use axum::{extract::State, http::HeaderMap, Json};
use serde_json::{json, Value};

pub async fn dashboard(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "insights.read").await?;
    crate::permissions::require(&app, &headers, "portfolio.read").await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let mut data: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT jsonb_build_object('assets',count(*),'active_assets',count(*) FILTER(WHERE management->>'lifecycle'='Active'),'accepted_matches',count(*) FILTER(WHERE management->>'mapping_status'='Accepted'),'attested_owners',count(*) FILTER(WHERE management->>'owner_attestation'='Accepted')) FROM assets"
    )).fetch_one(&mut *tx).await?;
    let findings: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT jsonb_build_object('open_findings',count(*) FILTER(WHERE status<>'Closed'),'critical_findings',count(*) FILTER(WHERE status<>'Closed' AND lower(severity)='critical')) FROM findings"
    )).fetch_one(&mut *tx).await?;
    data.as_object_mut()
        .unwrap()
        .extend(findings.as_object().unwrap().clone());
    let freshness: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT jsonb_build_object('name','Portfolio import','status',status,'collected_at',imported_at) FROM snapshots WHERE kind='SAM' ORDER BY imported_at DESC LIMIT 1"
    )).fetch_all(&mut *tx).await?;
    data["available"] = json!(true);
    data["freshness"] = json!(freshness);
    data["scope"] = json!("Current workspace portfolio and saved governance decisions. Active means explicitly marked Active; accepted matches and attested owners require saved acceptance. Findings exclude Closed. Import freshness is separate from later governance edits.");
    tx.rollback().await?;
    Ok(Json(data))
}
