//! Retained user/group change evidence from successful directory audit events.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Transaction};
use std::{collections::BTreeMap, io::Write, path::Path};
use uuid::Uuid;

const SCOPE: &str = "directory-change-audit-v1";
const TIMESTAMP: &str = "LastObservedChangeAt";
const SOURCE: &str = "LastObservedChangeSource";

fn policy(source: &str) -> Option<(&'static str, &'static str)> {
    match source {
        "users" => Some(("UserManagement", "User")),
        "groups" => Some(("GroupManagement", "Group")),
        _ => None,
    }
}

pub async fn prepare(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    source: &str,
    root: &Path,
) -> Result<Value> {
    let Some((category, target_type)) = policy(source) else {
        return Ok(Value::Null);
    };
    if !graph.has_directory_change_audit(source) {
        return Ok(Value::Null);
    }
    let path = root.join(format!("{source}-{SCOPE}.json"));
    let saved: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id=$2 AND partition_key=$3",
    ))
    .bind(run)
    .bind(source)
    .bind(SCOPE)
    .fetch_optional(pool)
    .await?;
    if let Some(saved) = saved {
        let bytes = std::fs::read(&path)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == saved,
            "Directory audit snapshot hash mismatch"
        );
        return Ok(serde_json::from_slice(&bytes)?);
    }
    let legacy_partitions: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM collection.partitions WHERE run_id=$1 AND source_id=$2)",
    ))
    .bind(run)
    .bind(source)
    .fetch_one(pool)
    .await?;
    if legacy_partitions {
        // Pre-upgrade runs already have some projections frozen without audit evidence.
        return Ok(
            json!({"coverage":{"Status":"NotObserved","Reason":"Run staged before directory audit was enabled"}}),
        );
    }
    let end: DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT created_at FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    let prior: Option<DateTime<Utc>> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT max(window_end) FROM collection.coverage WHERE source_id=$1 AND scope=$2",
    ))
    .bind(source)
    .bind(SCOPE)
    .fetch_one(pool)
    .await?;
    let floor = end - Duration::days(30);
    // Replay a small overlap for late delivery; the published timestamp is monotonic.
    let start = prior.map_or(floor, |at| (at.min(end) - Duration::days(2)).max(floor));
    let (query_start, query_end) = crate::collection_activity::graph_bounds(start, end);
    let mut url =
        reqwest::Url::parse("https://graph.microsoft.com/v1.0/auditLogs/directoryAudits")?;
    url.query_pairs_mut().append_pair(
        "$filter",
        &format!(
            "category eq '{category}' and activityDateTime ge {} and activityDateTime le {}",
            query_start.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
            query_end.to_rfc3339_opts(chrono::SecondsFormat::Secs, true),
        ),
    );
    let query = format!("auditLogs/directoryAudits?{}", url.query().unwrap());
    let result = tokio::time::timeout(std::time::Duration::from_secs(240), graph.pages(&query))
        .await
        .ok()
        .and_then(Result::ok)
        .and_then(|(rows, _)| changes(rows, category, target_type, start, end).ok());
    let evidence = match result {
        Some(latest) => json!({
            "latest":latest,
            "coverage":{
                "Status":"CompleteWindow",
                "Basis":"Completed Graph request; upstream retention and delivery still apply",
                "Start":start,
                "End":end,
                "Gap":prior.filter(|at| *at < start).map(|at| json!({"Start":at,"End":start})),
            },
        }),
        // The audit feed is optional: never let 403, throttling, incomplete paging,
        // or an invalid response erase accepted dates or certify empty coverage.
        None => json!({"coverage":{
            "Status":"Unknown",
            "AttemptStart":start,
            "AttemptEnd":end,
            "LastAcceptedThrough":prior,
            "Reason":"Directory audit read did not complete",
        }}),
    };
    let bytes = serde_json::to_vec(&evidence)?;
    let mut out = std::fs::File::create(&path)?;
    out.write_all(&bytes)?;
    out.sync_all()?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,$2,$3,$4)",
    ))
    .bind(run)
    .bind(source)
    .bind(SCOPE)
    .bind(format!("{:x}", Sha256::digest(&bytes)))
    .execute(pool)
    .await?;
    Ok(evidence)
}

fn changes(
    events: Vec<Value>,
    category: &str,
    target_type: &str,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<BTreeMap<String, DateTime<Utc>>> {
    let mut latest = BTreeMap::new();
    for event in events {
        if event["category"] != category || event["result"] != "success" {
            continue;
        }
        let at: DateTime<Utc> = event["activityDateTime"]
            .as_str()
            .context("Directory audit timestamp missing")?
            .parse()?;
        if at < start || at >= end {
            continue;
        }
        let targets = event["targetResources"]
            .as_array()
            .context("Directory audit targets missing")?;
        for target in targets {
            if !target["type"]
                .as_str()
                .is_some_and(|kind| kind.eq_ignore_ascii_case(target_type))
            {
                continue;
            }
            let id = crate::collection_contract::guid(target, "id")?;
            latest
                .entry(id)
                .and_modify(|prior: &mut DateTime<Utc>| *prior = (*prior).max(at))
                .or_insert(at);
        }
    }
    Ok(latest)
}

pub fn project(data: &mut Value, previous: Option<&Value>, id: &str, evidence: &Value) {
    if evidence.is_null() {
        return;
    }
    let latest = [
        previous.and_then(|row| row[TIMESTAMP].as_str()),
        evidence["latest"][id].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|text| text.parse::<DateTime<Utc>>().ok())
    .max();
    data[TIMESTAMP] = json!(latest);
    data[SOURCE] = if latest.is_some() {
        json!("Microsoft Entra directory audit event")
    } else {
        Value::Null
    };
}

pub async fn publish(tx: &mut Transaction<'_, Postgres>, run: Uuid, source: &str) -> Result<Value> {
    if policy(source).is_none() {
        return Ok(Value::Null);
    }
    let coverage: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT publication_metadata->'DirectoryAuditCoverage' FROM collection.batches WHERE run_id=$1 AND source_id=$2 AND publication_metadata ? 'DirectoryAuditCoverage'",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(coverage) = coverage else {
        return Ok(Value::Null);
    };
    if coverage["Status"] == "CompleteWindow" {
        let start: DateTime<Utc> = coverage["Start"]
            .as_str()
            .context("Directory audit window start missing")?
            .parse()?;
        let end: DateTime<Utc> = coverage["End"]
            .as_str()
            .context("Directory audit window end missing")?
            .parse()?;
        ensure!(start < end, "Invalid directory audit publication window");
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO collection.coverage(source_id,scope,window_start,window_end,run_id) VALUES($1,$2,$3,$4,$5) ON CONFLICT DO NOTHING",
        ))
        .bind(source)
        .bind(SCOPE)
        .bind(start)
        .bind(end)
        .bind(run)
        .execute(&mut **tx)
        .await?;
    }
    Ok(coverage)
}

#[cfg(test)]
mod tests {
    use super::*;

    const ID: &str = "00000000-0000-0000-0000-000000000001";

    #[test]
    fn accepted_change_survives_365_quiet_days_and_never_regresses() {
        let first: DateTime<Utc> = "2025-01-01T01:00:00Z".parse().unwrap();
        let newest = first + Duration::days(366);
        fn run(row: &mut Value, evidence: &Value) {
            let prior = row.clone();
            project(row, Some(&prior), ID, evidence);
        }
        let mut row = json!({"CreatedDateTime":"2020-01-01T00:00:00Z"});
        run(&mut row, &json!({"latest":{(ID):first}}));
        for _ in 0..365 {
            run(&mut row, &json!({"coverage":{"Status":"CompleteWindow"}}));
        }
        run(&mut row, &json!({"coverage":{"Status":"Unknown"}}));
        assert_eq!(row[TIMESTAMP], json!(first));
        run(&mut row, &json!({"latest":{(ID):newest}}));
        run(&mut row, &json!({"latest":{(ID):first}}));
        assert_eq!(row[TIMESTAMP], json!(newest));
        assert_eq!(row["CreatedDateTime"], "2020-01-01T00:00:00Z");
        let mut never_observed = json!({});
        project(
            &mut never_observed,
            None,
            ID,
            &json!({"coverage":{"Status":"Unknown"}}),
        );
        assert!(never_observed[TIMESTAMP].is_null());
        assert!(never_observed[SOURCE].is_null());
    }

    #[test]
    fn only_successful_category_and_exact_object_type_are_observations() {
        let at: DateTime<Utc> = "2025-01-01T01:00:00Z".parse().unwrap();
        let event = |category: &str, result: &str, target: &str, at| {
            json!({"category":category,"result":result,"activityDateTime":at,
                   "targetResources":[{"id":ID,"type":target}]})
        };
        let later = at + Duration::hours(1);
        let rows = vec![
            event("GroupManagement", "success", "Group", at),
            event("GroupManagement", "failure", "Group", later),
            event("GroupManagement", "success", "User", later),
            event("UserManagement", "success", "Group", later),
        ];
        let observed = changes(
            rows,
            "GroupManagement",
            "Group",
            at,
            later + Duration::hours(1),
        )
        .unwrap();
        assert_eq!(observed[ID], at);
    }
}
