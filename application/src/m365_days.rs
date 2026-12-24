#![allow(dead_code)] // Retained explicit recovery path; routine collection uses period snapshots.
//! Missing dated reports are separate bounded artifacts, never folded into D30 totals.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, NaiveDate, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::io::Write;
use uuid::Uuid;

pub async fn prepare(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    root: &std::path::Path,
) -> Result<()> {
    let end: DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT created_at FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    for (report, endpoint) in [
        ("teams", "getTeamsUserActivityUserDetail"),
        ("onedrive", "getOneDriveUsageAccountDetail"),
    ] {
        // Look only for uncovered days. Successful empty reports still require
        // an upstream date/refresh marker; HTTP success alone does not prove lagged
        // reports are complete. Pending days remain gaps and are retried next run.
        let covered:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT window_start::date::text FROM collection.coverage WHERE source_id='m365' AND scope=$1")).bind(report).fetch_all(pool).await?;
        for offset in (1..=30).rev() {
            let date = (end - Duration::days(offset)).date_naive().to_string();
            if covered.contains(&date) {
                continue;
            }
            let key = format!("{report}:{date}");
            let saved:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='m365' AND partition_key=$2")).bind(run).bind(&key).fetch_optional(pool).await?;
            let path = root.join(format!("m365-{report}-{date}.jsonl"));
            if let Some(hash) = saved {
                ensure!(
                    format!("{:x}", Sha256::digest(std::fs::read(&path)?)) == hash,
                    "M365 dated staging hash mismatch"
                );
                continue;
            }
            graph.authenticate().await?;
            let url = format!("reports/{endpoint}(date={date})");
            let (rows, capability) = crate::m365::report(graph, report, &url).await;
            let available = capability["status"] == "Available";
            let fresh = available
                && !rows.is_empty()
                && rows.iter().all(|row| {
                    row.get("Report Refresh Date")
                        .is_some_and(|refresh| refresh >= &date)
                });
            let value = json!({"Report":report,"Date":date,"Complete":fresh,"Capability":capability,"Rows":rows,"Status":if fresh {"Complete"}else if available {"PendingReportDate"}else{"Unavailable"}});
            let bytes = serde_json::to_vec(&value)?;
            let tmp = path.with_extension("partial");
            let mut file = std::fs::File::create(&tmp)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            drop(file);
            std::fs::rename(tmp, path)?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,'m365',$2,$3)")).bind(run).bind(&key).bind(format!("{:x}",Sha256::digest(&bytes))).execute(pool).await?;
        }
    }
    Ok(())
}

pub async fn publish(pool: &PgPool, run: Uuid, tenant: &str) -> Result<()> {
    let parts=sqlx::query(&crate::tenants::sql("SELECT partition_key,sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='m365' AND partition_key NOT LIKE 'snapshot:%' ORDER BY partition_key")).bind(run).fetch_all(pool).await?;
    let root = crate::tenants::staging_root()?.join(run.to_string());
    let mut ordinal = crate::collection_store::max_ordinal(pool, "m365").await?;
    for part in parts {
        let key: String = part.get("partition_key");
        let (report, day) = key.split_once(':').context("Invalid report partition")?;
        ensure!(
            ["teams", "onedrive"].contains(&report),
            "Unknown dated report"
        );
        let date = NaiveDate::parse_from_str(day, "%Y-%m-%d")?;
        let bytes = std::fs::read(root.join(format!("m365-{report}-{day}.jsonl")))?;
        let hash: String = part.get("sha256");
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == hash,
            "Report hash mismatch before publication"
        );
        let data: Value = serde_json::from_slice(&bytes)?;
        let mut tx = pool.begin().await?;
        ordinal += 1;
        let summary = json!({"Report":report,"ReportDate":day,"Status":data["Status"],"Capability":data["Capability"],"RowCount":data["Rows"].as_array().map_or(0,Vec::len)});
        crate::collection_store::put(
            &mut tx,
            run,
            "m365",
            "ReportDays",
            tenant,
            &[crate::collection_store::row(
                &key, report, ordinal, &summary,
            )],
        )
        .await?;
        if data["Complete"] == true {
            let mut rows = Vec::new();
            for item in data["Rows"]
                .as_array()
                .context("Dated report rows missing")?
            {
                let person = item["User Id"]
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .or_else(|| item["User Principal Name"].as_str())
                    .or_else(|| item["Owner Principal Name"].as_str())
                    .unwrap_or("");
                let account = item["Site URL"].as_str().unwrap_or("");
                ensure!(
                    !person.is_empty() || !account.is_empty(),
                    "Dated report identity missing"
                );
                let id = serde_json::to_string(&(report, day, person.to_lowercase(), account))?;
                let mut observation = item.clone();
                observation["ReportDate"] = json!(day);
                observation["Report"] = json!(report);
                ordinal += 1;
                rows.push(crate::collection_store::row(
                    &id,
                    &key,
                    ordinal,
                    &observation,
                ));
            }
            crate::collection_store::put(&mut tx, run, "m365", "ReportRows", tenant, &rows).await?;
            let start = date.and_hms_opt(0, 0, 0).unwrap().and_utc();
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.coverage(source_id,scope,window_start,window_end,run_id,metadata) VALUES('m365',$1,$2,$3,$4,$5) ON CONFLICT DO NOTHING")).bind(report).bind(start).bind(start+Duration::days(1)).bind(run).bind(json!({"hash":hash})).execute(&mut *tx).await?;
        }
        tx.commit().await?;
    }
    Ok(())
}
