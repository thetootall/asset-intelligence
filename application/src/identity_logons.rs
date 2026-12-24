//! Normalized Defender for Identity observations, not a Windows Security archive.
use crate::{collection_contract::text, defender, graph::Graph};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::{BTreeMap, BTreeSet};

pub const SOURCE: &str = "defender_identity_logons";
pub const QUERIES: &str = "defender_identity_queries";
pub fn table(source: &str) -> &'static str {
    if source == QUERIES {
        "IdentityQueryEvents"
    } else {
        "IdentityLogonEvents"
    }
}
pub const COLUMNS: &[&str] = &[
    "Id",
    "SourceTable",
    "DuplicateOrdinal",
    "Query",
    "QueryType",
    "QueryTarget",
    "AccountDisplayName",
    "TargetAccountUpn",
    "Timestamp",
    "ActionType",
    "LogonType",
    "Protocol",
    "ReportId",
    "AccountDomain",
    "AccountName",
    "AccountSid",
    "AccountUpn",
    "AccountObjectId",
    "DeviceName",
    "DeviceType",
    "IPAddress",
    "Port",
    "DestinationDeviceName",
    "DestinationIPAddress",
    "DestinationPort",
    "TargetDeviceName",
    "TargetAccountDisplayName",
    "FailureReason",
    "Application",
    "Location",
    "ISP",
    "KerberosType",
    "SPN",
    "ErrorText",
    "EncryptionType",
    "EventCount",
    "SourceOS",
    "SourceOSVersion",
    "KdcOptions",
    "TargetDevice",
    "TicketAuthTime",
    "TicketStartTime",
    "TicketEndTime",
    "WindowStart",
    "WindowEnd",
];
pub const NOTE: &str = "All observed identity destinations, including non-DC identity infrastructure. No domain-controller classification is inferred from host names. Normalized observations, not complete Windows Security logs or one-to-one Windows Event IDs. Directory queries and authentication are distinct datasets, not packet capture or a complete LDAP transaction audit. Occurrences=sum(EventCount); rows count normalized observations. Accepted history is retained. Queries cover uncovered intervals in the frozen query window; late arrivals in already accepted intervals are not automatically replayed.";

pub async fn plan(pool: &PgPool, run: uuid::Uuid, source: &str, tenant: &str) -> Result<Value> {
    // Leave the newest two hours for late-arriving identity events.
    let end = Utc::now() - Duration::hours(2);
    let accepted = crate::interval_reuse::accepted(pool, source, tenant).await?;
    let profile = crate::collector_scope::run_scope(pool, run, source).await?;
    let window = crate::collector_window::frozen(&profile)?;
    plan_records(source, tenant, end, &accepted, window.as_ref())
}

fn plan_records(
    source: &str,
    tenant: &str,
    end: DateTime<Utc>,
    accepted: &[Value],
    window: Option<&crate::collector_window::QueryWindow>,
) -> Result<Value> {
    if let Some(window) = window {
        let plan = window.partitions(source, end, &json!([]), accepted)?;
        let mut records = plan.records;
        let mut manifest = json!({"Id":defender::MANIFEST,"Kind":"Manifest","Source":source,"Selection":{},
            "RetentionDays":180,"CoverageGaps":plan.gaps,"ObservedAt":end.to_rfc3339(),
            "CollectionNote":NOTE,"Scope":"All identity destinations","IngestionDelayHours":2});
        crate::collector_window::add_metadata(&mut manifest, window, plan.from, plan.to, &records)?;
        records.insert(defender::MANIFEST.into(), manifest);
        return Ok(json!({"Records":records,"TenantId":tenant}));
    }
    let start = end - Duration::days(29);
    let gaps = defender::unavailable_gaps(start, &json!([]), accepted)?;
    let mut records = defender::retained_intervals(start, end, &json!([]), accepted.to_vec())?;
    for record in records.values_mut() {
        record["Source"] = json!(source);
    }
    records.insert(defender::MANIFEST.into(), json!({"Id":defender::MANIFEST,"Kind":"Manifest","Source":source,
        "WindowStart":start.to_rfc3339(),"WindowEnd":end.to_rfc3339(),"ObservedAt":Utc::now().to_rfc3339(),
        "QueryWindowStart":start.to_rfc3339(),"CoverageGaps":gaps,"Scope":"All identity destinations",
        "CollectionNote":NOTE,"IngestionDelayHours":2,"QueryDays":29}));
    Ok(json!({"Records":records,"TenantId":tenant}))
}

fn base_query(source: &str, from: &str, to: &str) -> String {
    format!(
        "{}\n| where Timestamp >= datetime({from}) and Timestamp < datetime({to})",
        table(source)
    )
}

fn split_interval(
    pending: &mut Vec<(DateTime<Utc>, DateTime<Utc>)>,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
) -> Result<()> {
    ensure!(
        to - from > Duration::milliseconds(1),
        "Identity results exceed API limit at minimum interval"
    );
    let middle = from + (to - from) / 2;
    pending.extend([(middle, to), (from, middle)]);
    Ok(())
}

pub async fn partition(graph: &mut Graph, source: &str, id: &str, plan: &Value) -> Result<Value> {
    let mut row = plan["Records"][id].clone();
    ensure!(
        row.is_object(),
        "Identity partition missing from frozen plan"
    );
    if row["Kind"] == "Day" {
        let from = DateTime::parse_from_rfc3339(text(&row, "WindowStart"))?.with_timezone(&Utc);
        let to = DateTime::parse_from_rfc3339(text(&row, "WindowEnd"))?.with_timezone(&Utc);
        let mut pending = vec![(from, to)];
        let mut events = Vec::new();
        let mut occurrences = 0_i64;
        let mut requests = 0;
        let mut reconciliation_attempts = BTreeMap::new();
        while let Some((a, b)) = pending.pop() {
            ensure!(
                a >= Utc::now() - Duration::days(30),
                "Identity interval has aged beyond upstream availability; empty results cannot prove coverage"
            );
            requests += 1;
            ensure!(
                requests <= 1024,
                "Identity query split limit exceeded; partition remains unfinished"
            );
            let base = base_query(source, &a.to_rfc3339(), &b.to_rfc3339());
            let span = format!("{}/{}", a.to_rfc3339(), b.to_rfc3339());
            let response = match graph.hunt(&base, &span).await {
                Ok(response) => response,
                Err(error) if error.is::<crate::graph::HuntingResultLimit>() => {
                    split_interval(&mut pending, a, b)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let raw = response["results"]
                .as_array()
                .context("Identity hunting results missing")?;
            ensure!(
                response.get("@odata.nextLink").is_none(),
                "Unexpected identity continuation; completeness unverified"
            );
            if raw.len() >= 100_000 {
                split_interval(&mut pending, a, b)?;
                continue;
            }
            // Reconcile both physical rows and represented occurrences against
            // an independent aggregate. Truncated or changing reads fail closed.
            requests += 1;
            ensure!(
                requests <= 1024,
                "Identity query split limit exceeded; partition remains unfinished"
            );
            let proof = match graph.hunt(&format!("{base}\n| extend AF=parse_json(AdditionalFields)\n| extend EC=iff(isnull(AF.Count),tolong(1),tolong(AF.Count))\n| summarize PhysicalRows=count(), Occurrences=sum(EC), InvalidCounts=countif(isnull(EC) or EC <= 0)"), &span).await {
                Ok(proof) => proof,
                Err(error) if error.is::<crate::graph::HuntingResultLimit>() => {
                    split_interval(&mut pending, a, b)?;
                    continue;
                }
                Err(error) => return Err(error),
            };
            let checks = proof["results"]
                .as_array()
                .context("Identity count proof missing")?;
            ensure!(
                checks.len() == 1 && proof.get("@odata.nextLink").is_none(),
                "Invalid identity count proof"
            );
            let normalized = normalize(raw, a, b)?;
            let count = normalized.iter().try_fold(0_i64, |total, r| {
                total
                    .checked_add(r["EventCount"].as_i64().unwrap())
                    .context("Identity occurrence overflow")
            })?;
            if checks[0]["PhysicalRows"].as_u64() != Some(raw.len() as u64)
                || checks[0]["Occurrences"].as_i64() != Some(count)
                || checks[0]["InvalidCounts"].as_i64() != Some(0)
            {
                let attempts = reconciliation_attempts.entry((a, b)).or_insert(0_u32);
                *attempts += 1;
                let detail = format!("Identity reconciliation source={source} partition={id} interval=[{a},{b}) attempt={attempts}/3 rows={} proof_rows={} occurrences={count} proof_occurrences={} invalid_counts={}",
                    raw.len(), checks[0]["PhysicalRows"], checks[0]["Occurrences"], checks[0]["InvalidCounts"]);
                ensure!(
                    *attempts < 3,
                    "{detail}; retries exhausted; unfinished partition retained"
                );
                eprintln!("{detail}; retrying the same interval");
                // Discard both unaccepted reads, never weaken the proof or move
                // the frozen interval. Other verified intervals stay in memory.
                tokio::time::sleep(std::time::Duration::from_secs(u64::from(*attempts))).await;
                pending.push((a, b));
                continue;
            }
            occurrences = occurrences
                .checked_add(count)
                .context("Identity count overflow")?;
            events.extend(normalized.into_iter().map(|mut e| {
                e["SourceTable"] = json!(table(source));
                e
            }));
            ensure!(
                events.len() <= 500_000,
                "Identity daily staging limit exceeded; partition remains unfinished"
            );
        }
        events.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
        row["PhysicalRows"] = json!(events.len());
        row["Occurrences"] = json!(occurrences);
        row["Events"] = json!(events);
        row["CompletionBasis"] = json!("ReconciledRowsAndOccurrences");
    }
    validate(source, &row)?;
    Ok(row)
}

fn normalize(rows: &[Value], from: DateTime<Utc>, to: DateTime<Utc>) -> Result<Vec<Value>> {
    let mut result = Vec::new();
    let mut identities = BTreeMap::<String, u64>::new();
    for input in rows {
        ensure!(input.is_object(), "Identity event must be an object");
        ensure!(
            input.get("DuplicateOrdinal").is_none(),
            "Reserved identity field collision"
        );
        let when = DateTime::parse_from_rfc3339(text(input, "Timestamp"))?.with_timezone(&Utc);
        ensure!(
            from <= when && when < to,
            "Identity event outside extraction window"
        );
        let af = match &input["AdditionalFields"] {
            Value::Null => json!({}),
            Value::String(s) if s.is_empty() => json!({}),
            Value::String(s) => {
                serde_json::from_str(s).context("Malformed identity AdditionalFields")?
            }
            other => other.clone(),
        };
        ensure!(
            af.is_object(),
            "Identity AdditionalFields must be an object"
        );
        let count = match &af["Count"] {
            Value::Null => 1,
            Value::String(s) => s.parse::<i64>().context("Invalid identity Count")?,
            value => value.as_i64().context("Invalid identity Count")?,
        };
        ensure!(count > 0, "Identity Count must be positive");
        let mut row = input.clone();
        row["Timestamp"] = json!(when.to_rfc3339());
        row["AdditionalFields"] = af.clone();
        row["EventCount"] = json!(count);
        for (out, key) in [
            ("KerberosType", "KerberosType"),
            ("SPN", "Spns"),
            ("ErrorText", "ErrorText"),
            ("EncryptionType", "EncryptionType"),
            ("SourceOS", "SourceComputerOperatingSystem"),
            ("SourceOSVersion", "SourceComputerOperatingSystemVersion"),
            ("KdcOptions", "KdcOptions"),
            ("TargetDevice", "TARGET_OBJECT.DEVICE"),
            ("TicketAuthTime", "TicketAuthTime"),
            ("TicketStartTime", "TicketStartTime"),
            ("TicketEndTime", "TicketEndTime"),
        ] {
            row[out] = match &af[key] {
                Value::Null => Value::Null,
                Value::String(s) => json!(s),
                other => json!(other.to_string()),
            };
        }
        // Hunting can return identical physical observations. Retain every row,
        // assigning deterministic multiplicity keys rather than discarding its
        // represented occurrences. The first copy keeps its original key so
        // already staged partitions remain compatible with same-run resume.
        let mut hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&row)?));
        let occurrence = identities.entry(hash.clone()).or_default();
        *occurrence += 1;
        if *occurrence > 1 {
            row["DuplicateOrdinal"] = json!(*occurrence);
            hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&row)?));
        }
        row["Id"] = json!(hash);
        result.push(row);
    }
    Ok(result)
}

pub fn validate(source: &str, row: &Value) -> Result<()> {
    ensure!(row["Source"] == source, "Identity source mismatch");
    let from = DateTime::parse_from_rfc3339(text(row, "WindowStart"))?.with_timezone(&Utc);
    let to = DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?.with_timezone(&Utc);
    ensure!(from < to, "Invalid identity window");
    if row["Kind"] == "Manifest" {
        ensure!(row["Id"] == defender::MANIFEST, "Invalid identity manifest");
        return Ok(());
    }
    ensure!(
        row["Kind"] == "Day"
            && to - from <= Duration::days(1)
            && text(row, "Id") == defender::interval_id(from, to, &json!([])),
        "Invalid identity partition"
    );
    let rows = row["Events"]
        .as_array()
        .context("Identity events missing")?;
    let mut ids = BTreeSet::new();
    let mut count = 0_i64;
    for event in rows {
        let when = DateTime::parse_from_rfc3339(text(event, "Timestamp"))?.with_timezone(&Utc);
        let id = text(event, "Id");
        ensure!(
            from <= when
                && when < to
                && id.len() == 64
                && id.bytes().all(|b| b.is_ascii_hexdigit())
                && ids.insert(id),
            "Invalid identity event key/window"
        );
        ensure!(
            event["AdditionalFields"].is_object(),
            "Identity payload missing"
        );
        ensure!(
            event.get("DuplicateOrdinal").is_none()
                || event["DuplicateOrdinal"].as_u64().is_some_and(|n| n > 1),
            "Invalid duplicate observation ordinal"
        );
        let mut payload = event.clone();
        let object = payload.as_object_mut().context("Invalid identity event")?;
        object.remove("Id");
        object.remove("SourceTable");
        ensure!(
            id == format!("{:x}", Sha256::digest(serde_json::to_vec(&payload)?)),
            "Identity event content hash mismatch"
        );
        ensure!(
            event["SourceTable"] == table(source),
            "Identity table mismatch"
        );
        count = count
            .checked_add(
                event["EventCount"]
                    .as_i64()
                    .filter(|n| *n > 0)
                    .context("Invalid identity event count")?,
            )
            .context("Identity count overflow")?;
    }
    ensure!(
        row["PhysicalRows"].as_u64() == Some(rows.len() as u64)
            && row["Occurrences"].as_i64() == Some(count),
        "Identity partition totals mismatch"
    );
    Ok(())
}

pub async fn publish(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    source: &str,
    partition: &str,
    ordinal: i64,
) -> Result<u64> {
    Ok(sqlx::query(&crate::tenants::sql("WITH partition AS MATERIALIZED (SELECT tenant_id,object_id,data->'Events' entries,jsonb_build_object('WindowStart',data->'WindowStart','WindowEnd',data->'WindowEnd') context FROM source_current_records WHERE source_id=$1 AND collection='Resources' AND object_id=$2 AND data->>'Kind'='Day') INSERT INTO source_current_records(source_id,collection,tenant_id,object_id,parent_id,ordinal,data) SELECT $1,'IdentityEvents',p.tenant_id,e.value->>'Id',p.object_id,$3+e.ordinality,e.value||p.context FROM partition p CROSS JOIN LATERAL jsonb_array_elements(p.entries) WITH ORDINALITY e(value,ordinality) WHERE NOT EXISTS(SELECT 1 FROM source_current_records old WHERE old.source_id=$1 AND old.collection='IdentityEvents' AND old.tenant_id=p.tenant_id AND old.object_id=e.value->>'Id')"))
        .bind(source).bind(partition).bind(ordinal).execute(&mut **tx).await?.rows_affected())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    async fn size_limit_splits_raw_and_proof_without_losing_rows() -> Result<()> {
        use axum::{http::StatusCode, routing::post, Json, Router};
        use std::sync::{Arc, Mutex};
        let from = (Utc::now() - Duration::days(2))
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        let to = from + Duration::days(1);
        for limit_proof in [false, true] {
            let requests = Arc::new(Mutex::new(Vec::new()));
            let captured = requests.clone();
            let app = Router::new().route(
                "/security/runHuntingQuery",
                post(move |Json(body): Json<Value>| {
                    let captured = captured.clone();
                    async move {
                        let span = body["Timespan"].as_str().unwrap();
                        let (a, b) = span.split_once('/').unwrap();
                        let a = a.parse::<DateTime<Utc>>().unwrap();
                        let b = b.parse::<DateTime<Utc>>().unwrap();
                        let proof = body["Query"].as_str().unwrap().contains("summarize");
                        captured.lock().unwrap().push((a, b, proof));
                        if b - a > Duration::hours(12) && proof == limit_proof {
                            return (StatusCode::BAD_REQUEST, Json(json!({"error":{"code":"BadRequest","message":"Query execution has exceeded the allowed result size. Optimize your query by limiting the number of results and try again."}})));
                        }
                        let events: Vec<Value> = [from, from + Duration::hours(12)]
                            .into_iter()
                            .filter(|when| a <= *when && *when < b)
                            .map(|when| json!({"Timestamp":when.to_rfc3339(),"Protocol":"LDAP","AdditionalFields":{"Count":7}}))
                            .collect();
                        let result = if proof {
                            json!({"results":[{"PhysicalRows":events.len(),"Occurrences":events.len()*7,"InvalidCounts":0}]})
                        } else {
                            json!({"results":events})
                        };
                        (StatusCode::OK, Json(result))
                    }
                }),
            );
            let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
            let address = listener.local_addr()?;
            let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
            let result: Result<()> = async {
                for source in [SOURCE, QUERIES] {
                    requests.lock().unwrap().clear();
                    let id = defender::interval_id(from, to, &json!([]));
                    let plan = json!({"Records":{(id.clone()):{"Id":id,"Kind":"Day","Source":source,"WindowStart":from.to_rfc3339(),"WindowEnd":to.to_rfc3339()}}});
                    let mut graph = Graph::fixture(format!("http://{address}/"))?;
                    let record = partition(&mut graph, source, &id, &plan).await?;
                    ensure!(record["PhysicalRows"] == 2 && record["Occurrences"] == 14);
                    ensure!(record["Events"][0]["Id"] != record["Events"][1]["Id"]);
                    let calls = requests.lock().unwrap();
                    ensure!(calls.len() == if limit_proof { 6 } else { 5 });
                    let proofs: Vec<_> = calls
                        .iter()
                        .filter(|(a, b, p)| *p && *b - *a == Duration::hours(12))
                        .collect();
                    ensure!(proofs.len() == 2);
                    ensure!(proofs[0].0 == from && proofs[0].1 == proofs[1].0 && proofs[1].1 == to);
                }
                Ok(())
            }
            .await;
            server.abort();
            result?;
        }
        let mut pending = Vec::new();
        ensure!(split_interval(&mut pending, from, from + Duration::milliseconds(1)).is_err());
        ensure!(pending.is_empty());
        Ok(())
    }
    #[tokio::test]
    async fn hunting_reconciles_both_datasets_and_rejects_incomplete_reads() -> Result<()> {
        use axum::{routing::post, Json, Router};
        use std::sync::{
            atomic::{AtomicBool, AtomicUsize, Ordering},
            Arc,
        };
        let corrupt = Arc::new(AtomicBool::new(false));
        let flag = corrupt.clone();
        let transient = Arc::new(AtomicBool::new(false));
        let remaining = transient.clone();
        let proofs = Arc::new(AtomicUsize::new(0));
        let proof_count = proofs.clone();
        let from = (Utc::now() - Duration::days(2))
            .date_naive()
            .and_hms_opt(0, 0, 0)
            .unwrap()
            .and_utc();
        let app=Router::new().route("/security/runHuntingQuery",post(move |Json(body):Json<Value>| {
            let flag=flag.clone(); let remaining=remaining.clone(); let proof_count=proof_count.clone(); async move {
                let query=body["Query"].as_str().unwrap();
                assert!(query.starts_with("IdentityLogonEvents") || query.starts_with("IdentityQueryEvents"));
                assert!(!query.contains("take ") && !query.contains("Protocol in"));
                if query.contains("summarize") { proof_count.fetch_add(1,Ordering::SeqCst); Json(json!({"results":[{"PhysicalRows":if flag.load(Ordering::SeqCst) || remaining.swap(false,Ordering::SeqCst){3}else{2},"Occurrences":14,"InvalidCounts":0}]})) }
                else {let event=json!({"Timestamp":(from+Duration::hours(1)).to_rfc3339(),"ReportId":"event-1","Protocol":"LDAP","AdditionalFields":{"Count":7,"Unknown":"preserved"}});Json(json!({"results":[event.clone(),event]}))}
            }
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let address = listener.local_addr()?;
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result:Result<()>=async {
            let to=from+Duration::days(1);
            let id=defender::interval_id(from,to,&json!([]));
            for source in [SOURCE,QUERIES] {
                let plan=json!({"Records":{(id.clone()):{"Id":id,"Kind":"Day","Source":source,"WindowStart":from.to_rfc3339(),"WindowEnd":to.to_rfc3339()}}});
                let mut graph=Graph::fixture(format!("http://{address}/"))?;
                let record=partition(&mut graph,source,&id,&plan).await?;
                ensure!(record["PhysicalRows"]==2 && record["Occurrences"]==14 && record["Events"][0]["SourceTable"]==table(source));
                ensure!(record["Events"][0]["Id"]!=record["Events"][1]["Id"]);
                transient.store(true,Ordering::SeqCst);
                let before=proofs.load(Ordering::SeqCst);
                let retry=partition(&mut graph,source,&id,&plan).await?;
                ensure!(retry==record,"Retry changed accepted evidence");
                ensure!(proofs.load(Ordering::SeqCst)-before==2,"Transient mismatch must reread exactly the same interval");
                corrupt.store(true,Ordering::SeqCst);
                let before=proofs.load(Ordering::SeqCst);
                let error=partition(&mut graph,source,&id,&plan).await.unwrap_err().to_string();
                ensure!(proofs.load(Ordering::SeqCst)-before==3);
                ensure!(error.contains("rows=2 proof_rows=3") && error.contains("retries exhausted"),"{error}");
                corrupt.store(false,Ordering::SeqCst);
            }
            Ok(())
        }.await;
        server.abort();
        result
    }
    #[test]
    fn counts_payloads_identity_and_bounds() {
        let from = "2026-12-01T00:00:00Z".parse::<DateTime<Utc>>().unwrap();
        let to = from + Duration::days(1);
        let input = json!({"Timestamp":from.to_rfc3339(),"ReportId":42,"AccountName":"svc","AdditionalFields":"{\"Count\":\"12\",\"Spns\":[\"ldap/dc\"],\"Future\":true}"});
        let rows = normalize(std::slice::from_ref(&input), from, to).unwrap();
        assert_eq!(rows[0]["EventCount"], 12);
        assert_eq!(rows[0]["AdditionalFields"]["Future"], true);
        assert_eq!(
            rows,
            normalize(std::slice::from_ref(&input), from, to).unwrap()
        );
        let duplicates = normalize(&[input.clone(), input.clone()], from, to).unwrap();
        assert_eq!(duplicates.len(), 2);
        assert_eq!(duplicates[0], rows[0]);
        assert_eq!(duplicates[1]["DuplicateOrdinal"], 2);
        assert_ne!(duplicates[0]["Id"], duplicates[1]["Id"]);
        assert_eq!(
            duplicates
                .iter()
                .map(|r| r["EventCount"].as_i64().unwrap())
                .sum::<i64>(),
            24
        );
        assert_eq!(
            duplicates[0]["AdditionalFields"],
            duplicates[1]["AdditionalFields"]
        );
        let mut changed = input.clone();
        changed["ReportId"] = json!(43);
        let keys = |items: Vec<Value>| {
            items
                .iter()
                .map(|r| text(r, "Id").to_owned())
                .collect::<BTreeSet<_>>()
        };
        assert_eq!(
            keys(normalize(&[input.clone(), changed.clone(), input.clone()], from, to).unwrap()),
            keys(normalize(&[changed.clone(), input.clone(), input.clone()], from, to).unwrap())
        );
        assert_ne!(
            rows[0]["Id"],
            normalize(&[changed], from, to).unwrap()[0]["Id"]
        );
        for af in [
            json!({"Count":0}),
            json!({"Count":-1}),
            json!({"Count":"bad"}),
            json!({"Count":1.5}),
            json!([]),
        ] {
            let mut bad = input.clone();
            bad["AdditionalFields"] = af;
            assert!(normalize(&[bad], from, to).is_err());
        }
        let mut missing = input.clone();
        missing["AdditionalFields"] = Value::Null;
        assert_eq!(normalize(&[missing], from, to).unwrap()[0]["EventCount"], 1);
        let mut bad = input;
        bad["Timestamp"] = json!(to.to_rfc3339());
        assert!(normalize(&[bad], from, to).is_err());
    }
}
