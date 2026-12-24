//! A bounded overview of seven exact archived payloads. No historical row replay.
use crate::{invalid, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Request {
    pub period: String,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TrendRequest {
    pub report: String,
    pub metric: String,
}

pub async fn trend(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<TrendRequest>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    let catalog = crate::insights_m365::definition(&q.report)?;
    if !catalog["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .any(|m| m["id"] == q.metric)
    {
        return Err(invalid("Choose a metric from this report's catalog."));
    }
    let tenant = crate::insights_m365::tenant(&app).await?;
    let aggregate = include_str!("m365_dashboard.sql").replace("$2", "payloads.payload_id");
    let sql = include_str!("m365_dashboard_trend.sql").replace("/*SUMMARY*/", &aggregate);
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout = '20s'"))
        .execute(&mut *tx)
        .await?;
    let points: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(tenant)
        .bind(&q.report)
        .bind(catalog["identity"].as_str())
        .bind(vec![q.metric.clone()])
        .bind(q.report == "teams_device")
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(Json(
        json!({"report":q.report,"metric":q.metric,"points":points,"limit_per_period":90,
        "scope":"Up to 90 latest successful captures per period. Each point is an observed rolling-window total, not a calendar-week total. Different window lengths are not comparable growth rates; repeated refresh dates are repeated observations, not new activity."}),
    ))
}

pub async fn dashboard(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Request>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    if !crate::m365_snapshots::PERIODS.contains(&q.period.as_str()) {
        return Err(invalid("Choose D7, D30, D90 or D180."));
    }
    let tenant = crate::insights_m365::tenant(&app).await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout = '20s'"))
        .execute(&mut *tx)
        .await?;
    // Seek the latest completed capture through the report-specific receipt index.
    // A failed report in this run remains unavailable; never silently substitute older data.
    let anchor: Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT s.data FROM source_current_records s WHERE s.source_id='m365' AND s.collection='Snapshots' AND s.tenant_id=$1 AND s.data->>'Report'='teams_user' AND s.data->>'ReportPeriod'=$2 AND EXISTS(SELECT 1 FROM collection.runs r WHERE r.id::text=s.data->>'RunId' AND r.status='Succeeded') ORDER BY s.ordinal DESC LIMIT 1"))
        .bind(&tenant).bind(&q.period).fetch_optional(&mut *tx).await?;
    let mut reports = Vec::new();
    for (report, _) in crate::m365_snapshots::REPORTS {
        let catalog = crate::insights_m365::definition(report)?;
        let id = anchor
            .as_ref()
            .and_then(|r| r["RunId"].as_str())
            .map(|run| format!("{run}:{report}:{}", q.period));
        let receipt: Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT data || jsonb_build_object('id',object_id) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND object_id=$2"))
            .bind(&tenant).bind(id).fetch_optional(&mut *tx).await?;
        let mut summary = Value::Null;
        if let Some(r) = &receipt {
            if r["Status"] == "Captured" {
                let fields: Vec<String> = catalog["metrics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|m| m["id"].as_str().unwrap().to_owned())
                    .collect();
                summary =
                    sqlx::query_scalar(&crate::tenants::sql(include_str!("m365_dashboard.sql")))
                        .bind(&tenant)
                        .bind(r["PayloadId"].as_str())
                        .bind(catalog["identity"].as_str())
                        .bind(fields)
                        .bind(report == "teams_device")
                        .fetch_one(&mut *tx)
                        .await?;
                if summary["row_count"] != r["RowCount"] {
                    summary = json!({"error":"Retained payload row count does not match its capture receipt."});
                }
            }
        }
        reports
            .push(json!({"report":report,"catalog":catalog,"snapshot":receipt,"summary":summary}));
    }
    tx.commit().await?;
    Ok(Json(
        json!({"period":q.period,"run_id":anchor.as_ref().map(|r| &r["RunId"]),"reports":reports,
        "scope":"One captured M365 tenant. Rolling windows are not calendar-month totals or daily activity. Report populations are not active users. Client counts overlap. Missing metrics remain unavailable."}),
    ))
}

#[cfg(test)]
pub async fn verify(pool: &sqlx::PgPool, tenant: &str, snapshot: &Value) -> anyhow::Result<()> {
    let fields = vec!["Used Windows".to_string(), "Not Collected".to_string()];
    let summary: Value =
        sqlx::query_scalar(&crate::tenants::sql(include_str!("m365_dashboard.sql")))
            .bind(tenant)
            .bind(snapshot["PayloadId"].as_str())
            .bind("User Principal Name")
            .bind(fields)
            .bind(true)
            .fetch_one(pool)
            .await?;
    assert_eq!(summary["row_count"], 1);
    assert_eq!(summary["metrics"]["Used Windows"]["value"], 1);
    assert!(summary["metrics"]["Not Collected"]["value"].is_null());
    assert_eq!(summary["metrics"]["Not Collected"]["missing_rows"], 1);
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET status='Succeeded' WHERE id::text=$1",
    ))
    .bind(snapshot["RunId"].as_str())
    .execute(&mut *tx)
    .await?;
    let sql = include_str!("m365_dashboard_trend.sql").replace(
        "/*SUMMARY*/",
        &include_str!("m365_dashboard.sql").replace("$2", "payloads.payload_id"),
    );
    let points: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(tenant)
        .bind("teams_device")
        .bind("User Principal Name")
        .bind(vec!["Used Windows".to_owned()])
        .bind(true)
        .fetch_one(&mut *tx)
        .await?;
    assert!(!points.as_array().unwrap().is_empty());
    assert!(points
        .as_array()
        .unwrap()
        .iter()
        .all(|p| p["summary"]["metrics"]["Used Windows"]["value"] == 1));
    tx.rollback().await?;
    Ok(())
}
