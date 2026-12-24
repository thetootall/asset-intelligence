//! Period reports are observations, never a substitute for daily activity.
//! Keep a receipt per run/report/period and share identical report payloads.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, NaiveDate, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::{collections::BTreeMap, io::Write, path::Path};
use uuid::Uuid;

pub const PERIODS: [&str; 4] = ["D7", "D30", "D90", "D180"];
pub const REPORTS: [(&str, &str); 7] = [
    ("teams_user", "getTeamsUserActivityUserDetail"),
    ("teams_team", "getTeamsTeamActivityDetail"),
    ("teams_device", "getTeamsDeviceUsageUserDetail"),
    ("sharepoint_user", "getSharePointActivityUserDetail"),
    ("sharepoint_site", "getSharePointSiteUsageDetail"),
    ("onedrive", "getOneDriveUsageAccountDetail"),
    ("exchange", "getMailboxUsageDetail"),
];

pub fn requested_periods(periods: Option<&[String]>) -> Result<Vec<String>> {
    let values = periods
        .map(<[String]>::to_vec)
        .unwrap_or_else(|| vec!["D7".into()]);
    ensure!(
        !values.is_empty()
            && values.len() <= 4
            && values.iter().all(|p| PERIODS.contains(&p.as_str())),
        "Choose D7, D30, D90 or D180"
    );
    let unique: std::collections::BTreeSet<_> = values.iter().collect();
    ensure!(unique.len() == values.len(), "Duplicate M365 periods");
    Ok(values)
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn status(rows: &[BTreeMap<String, String>], capability: &Value, period: &str) -> &'static str {
    if capability["status"] != "Available" {
        "Unavailable"
    } else if rows.is_empty() {
        // A header-only response has no refresh date; do not assert zero usage.
        "EmptyUnverified"
    } else if rows.iter().all(|row| {
        row.get("Report Period").is_some_and(|p| p == &period[1..])
            && row
                .get("Report Refresh Date")
                .is_some_and(|d| NaiveDate::parse_from_str(d, "%Y-%m-%d").is_ok())
    }) {
        "Captured"
    } else {
        "InvalidReportMetadata"
    }
}

pub async fn prepare(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    root: &Path,
) -> Result<()> {
    let started: DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT created_at FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    let periods = crate::job_configuration::load(pool, run)
        .await?
        .m365_periods;
    let periods = requested_periods(Some(&periods))?;
    let schedule: Option<Value> = if crate::tenants::current().is_none() {
        sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('ScheduledDay',day,'ScheduledAt',not_before,'WeeklyEligible',extract(isodow FROM day)=7) FROM collection.nightly_slots WHERE run_id=$1 AND scenario='m365'"))
            .bind(run).fetch_optional(pool).await?
    } else {
        None
    };
    for (report, endpoint) in REPORTS {
        for period in &periods {
            let key = format!("snapshot:{report}:{period}");
            let path = root.join(format!("m365-snapshot-{report}-{period}.jsonl"));
            let saved: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='m365' AND partition_key=$2",
            )).bind(run).bind(&key).fetch_optional(pool).await?;
            if let Some(hash) = saved {
                ensure!(
                    digest(&std::fs::read(&path)?) == hash,
                    "M365 snapshot staging hash mismatch"
                );
                continue;
            }
            graph.authenticate().await?;
            let url = format!("reports/{endpoint}(period='{period}')");
            let requested = Utc::now();
            let (rows, capability) = crate::m365::report(graph, report, &url).await;
            let captured = Utc::now();
            let state = status(&rows, &capability, period);
            // Payload hash excludes receipt timestamps. An unchanged upstream
            // report is stored once, with a new receipt on each collection run.
            let payload_hash = digest(&serde_json::to_vec(&rows)?);
            let refresh_dates: std::collections::BTreeSet<_> = rows
                .iter()
                .filter_map(|r| r.get("Report Refresh Date"))
                .cloned()
                .collect();
            let mut data = json!({
                "Report":report,"ReportPeriod":period,"RunId":run,
                "RunStartedAt":started,"RequestedAt":requested,"CollectedAt":captured,
                "Endpoint":url,"Status":state,"Capability":capability,
                "ReportRefreshDates":refresh_dates,"PayloadSha256":payload_hash,
                "RowCount":rows.len(),"Rows":rows,
                "Scope":"Rolling period report as returned at collection time; not daily activity or an arbitrary historical as-of query"
            });
            if let Some(schedule) = &schedule {
                data.as_object_mut()
                    .unwrap()
                    .extend(schedule.as_object().unwrap().clone());
            }
            let bytes = serde_json::to_vec(&data)?;
            let tmp = path.with_extension("partial");
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(tmp, &path)?;
            sqlx::query(&crate::tenants::sql(
                "INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,'m365',$2,$3)",
            )).bind(run).bind(key).bind(digest(&bytes)).execute(pool).await?;
        }
    }
    Ok(())
}

pub async fn publish(pool: &PgPool, run: Uuid, tenant: &str) -> Result<()> {
    let parts = sqlx::query(&crate::tenants::sql(
        "SELECT partition_key,sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='m365' AND partition_key LIKE 'snapshot:%' ORDER BY partition_key",
    )).bind(run).fetch_all(pool).await?;
    let root = crate::tenants::staging_root()?.join(run.to_string());
    let mut ordinal = crate::collection_store::max_ordinal(pool, "m365").await?;
    for part in parts {
        let key: String = part.get("partition_key");
        let (report, period) = key
            .strip_prefix("snapshot:")
            .context("Invalid snapshot key")?
            .split_once(':')
            .context("Invalid snapshot scope")?;
        ensure!(
            REPORTS.iter().any(|(id, _)| *id == report) && PERIODS.contains(&period),
            "Unknown snapshot scope"
        );
        let bytes = std::fs::read(root.join(format!("m365-snapshot-{report}-{period}.jsonl")))?;
        ensure!(
            digest(&bytes) == part.get::<String, _>("sha256"),
            "Snapshot hash mismatch before publication"
        );
        let mut data: Value = serde_json::from_slice(&bytes)?;
        ensure!(
            data["Report"] == report
                && data["ReportPeriod"] == period
                && data["RunId"] == run.to_string(),
            "Snapshot scope mismatch"
        );
        let rows = data
            .as_object_mut()
            .context("Snapshot must be an object")?
            .remove("Rows")
            .context("Snapshot rows missing")?;
        let rows = rows.as_array().context("Snapshot rows must be an array")?;
        let payload_bytes = serde_json::to_vec(rows)?;
        let hash = digest(&payload_bytes);
        ensure!(
            data["PayloadSha256"] == hash && data["RowCount"] == rows.len(),
            "Snapshot payload mismatch"
        );
        let payload_id = format!("{report}:{period}:{hash}");
        let receipt_id = format!("{run}:{report}:{period}");
        data["PayloadId"] = json!(payload_id);
        data["PayloadBytes"] = json!(payload_bytes.len());
        data["StagedBytes"] = json!(bytes.len());
        data["TenantId"] = json!(tenant);
        let mut tx = pool.begin().await?;
        // Publish rows and receipt atomically. Distinct run receipts cannot
        // overwrite earlier snapshots, including failures and empty responses.
        for (chunk_index, chunk) in rows.chunks(200).enumerate() {
            let mut batch = Vec::with_capacity(chunk.len());
            for (index, row) in chunk.iter().enumerate() {
                let row_number = chunk_index * 200 + index;
                ordinal += 1;
                let mut value = row.clone();
                ensure!(value.is_object(), "Snapshot row must be an object");
                value["SnapshotPayloadId"] = json!(payload_id);
                value["SnapshotReport"] = json!(report);
                value["SnapshotPeriod"] = json!(period);
                value["SnapshotRowNumber"] = json!(row_number);
                batch.push(crate::collection_store::row(
                    &format!("{payload_id}:{row_number}"),
                    &payload_id,
                    ordinal,
                    &value,
                ));
            }
            crate::collection_store::put(&mut tx, run, "m365", "SnapshotRows", tenant, &batch)
                .await?;
        }
        ordinal += 1;
        crate::collection_store::put(
            &mut tx,
            run,
            "m365",
            "Snapshots",
            tenant,
            &[crate::collection_store::row(
                &receipt_id,
                &key,
                ordinal,
                &data,
            )],
        )
        .await?;
        tx.commit().await?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn routine_jobs_are_d7_and_explicit_periods_are_validated() {
        assert_eq!(requested_periods(None).unwrap(), vec!["D7"]);
        let all = PERIODS.map(str::to_owned);
        assert_eq!(requested_periods(Some(&all)).unwrap(), all);
        for periods in [vec![], vec!["D7".into(), "D7".into()], vec!["D365".into()]] {
            assert!(requested_periods(Some(&periods)).is_err());
        }
    }
    #[test]
    fn period_snapshots_require_valid_upstream_metadata_not_just_http_success() {
        let good = BTreeMap::from([
            ("Report Refresh Date".into(), "2026-12-01".into()),
            ("Report Period".into(), "90".into()),
        ]);
        let available = json!({"status":"Available"});
        assert_eq!(
            status(std::slice::from_ref(&good), &available, "D90"),
            "Captured"
        );
        assert_eq!(
            status(std::slice::from_ref(&good), &available, "D7"),
            "InvalidReportMetadata"
        );
        assert_eq!(status(&[], &available, "D90"), "EmptyUnverified");
        assert_eq!(
            status(&[], &json!({"status":"Unavailable"}), "D90"),
            "Unavailable"
        );
        let mut invalid = good;
        invalid.insert("Report Refresh Date".into(), "not-a-date".into());
        assert_eq!(
            status(&[invalid], &available, "D90"),
            "InvalidReportMetadata"
        );
    }
}
