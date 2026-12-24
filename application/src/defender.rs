//! Independent Defender sources using the normal durable partition/publication pipeline.
use crate::collector_window::{self, QueryWindow, HUNTING_HORIZON_HOURS};
use crate::{
    collection_contract::{array, text, Inputs},
    graph::Graph,
    shadow_ai,
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, PgPool};
#[cfg(test)]
use std::collections::HashMap;
use std::collections::{BTreeMap, BTreeSet};
#[cfg(test)]
use std::hash::{Hash, Hasher};
use uuid::Uuid;

pub const CLOUD: &str = "defender_cloud_apps";
pub const ENDPOINT: &str = "defender_endpoint";
pub const SOURCES: &[&str] = &[
    CLOUD,
    ENDPOINT,
    crate::peripherals::SOURCE,
    crate::identity_logons::SOURCE,
    crate::identity_logons::QUERIES,
    crate::binary_evidence::SOURCE,
];
pub const MANIFEST: &str = "000-manifest";
const ROOT: &str = "security/dataDiscovery/cloudAppDiscovery/uploadedStreams";
pub fn is_source(source: &str) -> bool {
    SOURCES.contains(&source)
}

/// A changing nextLink must not keep an empty/repeated result alive indefinitely.
/// Repeated data/cursors remain failures; five empty user pages are a run policy.
#[derive(Default)]
struct PageGuard {
    cursors: BTreeSet<String>,
    payloads: BTreeSet<String>,
    empty: usize,
}
impl PageGuard {
    fn cursor(&mut self, cursor: &str) -> Result<()> {
        ensure!(
            self.cursors.insert(cursor.into()),
            "Defender repeated a pagination cursor; unfinished read retained for retry"
        );
        ensure!(
            self.cursors.len() <= 20_000,
            "Defender exceeded 20,000 pages; refusing a possibly incomplete result"
        );
        Ok(())
    }
    fn page(&mut self, rows: &[Value]) -> Result<()> {
        if rows.is_empty() {
            self.empty += 1;
        } else {
            self.empty = 0;
            ensure!(self.payloads.insert(format!("{:x}", Sha256::digest(serde_json::to_vec(rows)?))), "Defender repeated a nonempty page with a different cursor; unfinished read retained for retry");
        }
        Ok(())
    }
}

struct PageRead {
    rows: Vec<Value>,
    receipt: Value,
}

/// An empty continuation is not proof of completion. The users endpoint can keep
/// emitting new $skip links after exhaustion. This proof allows early completion;
/// the five-empty-page policy below is recorded separately from verified counts.
fn verify_user_count(rows: &[Value], before: Option<u64>, after: Option<u64>) -> Result<()> {
    let expected = before.context("Defender user count is unavailable")?;
    ensure!(
        after == Some(expected),
        "Defender user count changed or is unavailable; retry the app"
    );
    let mut identities = BTreeSet::new();
    for row in rows {
        let id = text(row, "userIdentifier");
        ensure!(!id.trim().is_empty(), "Defender user identifier missing");
        ensure!(
            identities.insert(id),
            "Defender repeated a user identity; completeness cannot be verified"
        );
    }
    ensure!(
        identities.len() as u64 == expected,
        "Defender user count mismatch: {} distinct users read, {expected} reported",
        identities.len()
    );
    Ok(())
}

async fn live_user_count(graph: &mut Graph, path: &str) -> Result<Option<u64>> {
    let app = graph
        .get(path)
        .await
        .context("Reading live Defender app user count")?;
    ensure!(
        Some(text(&app, "id")) == path.rsplit('/').next(),
        "Defender app count identity mismatch"
    );
    Ok(app["userCount"].as_u64())
}

async fn pages(
    graph: &mut Graph,
    path: &str,
    pool: &PgPool,
    run: Uuid,
    label: &str,
) -> Result<PageRead> {
    let mut cursor = path.to_owned();
    let mut guard = PageGuard::default();
    let mut rows = Vec::new();
    // Do not use the frozen catalog count: a resumed run can be hours older.
    let app_path = path.strip_suffix("/users");
    let before = match app_path {
        Some(path) => live_user_count(graph, path).await?,
        None => None,
    };
    loop {
        guard.cursor(&cursor)?;
        let body = graph.get(&cursor).await.with_context(|| {
            format!(
                "Cloud Apps {label}, page {}, {} rows read",
                guard.cursors.len(),
                rows.len()
            )
        })?;
        let page = body["value"]
            .as_array()
            .context("Defender page missing value array")?;
        let next = body
            .get("@odata.nextLink")
            .map(|v| v.as_str().context("Invalid Defender nextLink"))
            .transpose()?;
        guard
            .page(page)
            .with_context(|| format!("Cloud Apps {label}, page {}", guard.cursors.len()))?;
        rows.extend(page.iter().cloned());
        let mut receipt = json!({"CompletionBasis":"NextLinkExhausted","Pages":guard.cursors.len(),"Rows":rows.len()});
        let mut count_verified = false;
        if page.is_empty() && next.is_some() && before == Some(rows.len() as u64) {
            let after = live_user_count(graph, app_path.context("Missing app count path")?).await?;
            if verify_user_count(&rows, before, after).is_ok() {
                receipt = json!({"CompletionBasis":"VerifiedUserCount","Pages":guard.cursors.len(),"Rows":rows.len(),"BeforeUserCount":before,"AfterUserCount":after,"EmptyPages":guard.empty});
                count_verified = true;
            }
        }
        let policy_complete =
            app_path.is_some() && next.is_some() && guard.empty >= 5 && !count_verified;
        if policy_complete {
            receipt = json!({"CompletionBasis":"FiveEmptyPages","Pages":guard.cursors.len(),"Rows":rows.len(),"BeforeUserCount":before,"EmptyPages":guard.empty,
                "Warning":format!("Completed for this run after five consecutive empty user pages. {} rows retained; live user count {}. Count equality was not verified.",rows.len(),before.map(|n|n.to_string()).unwrap_or_else(||"unavailable".into()))});
        }
        ensure!(next.is_none() || count_verified || policy_complete || guard.empty < 5,
            "Cloud Apps {label}, page {}: five consecutive pages were empty with continuation links; {} rows read, live user count {}. Completeness is unverified; saved app partitions remain available for resume",
            guard.cursors.len(), rows.len(), before.map(|n| n.to_string()).unwrap_or_else(|| "unavailable".into()));
        let stage = if label.starts_with("users") {
            "Hydrating"
        } else {
            "Enumerating"
        };
        let counts: (i64,i64) = sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.partitions WHERE run_id=$1 AND source_id=$2),coalesce((SELECT jsonb_array_length(inventory) FROM collection.plans WHERE run_id=$1 AND source_id=$2),0)::bigint"))
            .bind(run).bind(CLOUD).fetch_one(pool).await?;
        crate::delta::progress(
            pool,
            run,
            CLOUD,
            stage,
            counts.0 as usize,
            counts.1 as usize,
            &format!(
                "Cloud Apps {label}: page {}, {} rows read{}",
                guard.cursors.len(),
                rows.len(),
                if count_verified {
                    "; complete by verified live user count (empty continuation)"
                } else if policy_complete {
                    "; complete for this run after five consecutive empty user pages; count discrepancy retained as warning"
                } else {
                    ""
                }
            ),
        )
        .await?;
        if count_verified || policy_complete {
            return Ok(PageRead { rows, receipt });
        }
        match next {
            Some(next) => cursor = next.into(),
            None => return Ok(PageRead { rows, receipt }),
        }
    }
}

pub(crate) fn interval_id(from: DateTime<Utc>, to: DateTime<Utc>, domains: &Value) -> String {
    format!(
        "interval-{}-{:x}",
        from.format("%Y%m%dT%H%M%S%f"),
        Sha256::digest(format!("{from}/{to}/{domains}"))
    )
}

/// Keep accepted intervals intact: aggregate counts cannot be trimmed at an
/// arbitrary rolling-window boundary. At most one extra day is retained and
/// the manifest reports the actual bounds. Only compact metadata enters a plan.
pub(crate) fn endpoint_intervals(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
    domains: &Value,
    accepted: Vec<Value>,
) -> Result<BTreeMap<String, Value>> {
    let mut retained = Vec::new();
    for row in accepted {
        if row["Domains"] != *domains {
            continue;
        }
        let from = DateTime::parse_from_rfc3339(text(&row, "WindowStart"))?.with_timezone(&Utc);
        let to = DateTime::parse_from_rfc3339(text(&row, "WindowEnd"))?.with_timezone(&Utc);
        ensure!(
            from < to && to - from <= chrono::Duration::days(1),
            "Invalid accepted Endpoint interval"
        );
        if to > start && from < end {
            ensure!(to <= end, "Accepted Endpoint coverage is in the future");
            retained.push((from, to, row));
        }
    }
    retained.sort_by_key(|(from, _, _)| *from);
    let mut cursor = start;
    let mut records = BTreeMap::new();
    let add_gap =
        |mut from: DateTime<Utc>, to: DateTime<Utc>, records: &mut BTreeMap<String, Value>| {
            while from < to {
                let until = (from + chrono::Duration::days(1)).min(to);
                let id = interval_id(from, until, domains);
                records.insert(
                    id.clone(),
                    json!({"Id":id,"Kind":"Day","Source":ENDPOINT,
                "DisplayName":format!("Endpoint {} to {}",from,until),
                "WindowStart":from.to_rfc3339(),"WindowEnd":until.to_rfc3339(),"Domains":domains}),
                );
                from = until;
            }
        };
    for (index, (from, to, row)) in retained.into_iter().enumerate() {
        ensure!(
            index == 0 || from >= cursor,
            "Overlapping accepted Endpoint intervals; cannot safely reuse coverage"
        );
        add_gap(cursor, from, &mut records);
        cursor = to;
        ensure!(
            records.insert(text(&row, "Id").to_owned(), row).is_none(),
            "Duplicate Endpoint interval identity"
        );
    }
    add_gap(cursor, end, &mut records);
    Ok(records)
}

/// Database history is independent of the upstream query horizon. Reuse older
/// accepted intervals for 180 days without requesting unavailable backfill.
/// Known holes that have aged beyond the provider's query window remain gaps.
/// Do not invent coverage before the first accepted interval or across scopes.
pub(crate) fn unavailable_gaps(
    start: DateTime<Utc>,
    domains: &Value,
    accepted: &[Value],
) -> Result<Vec<Value>> {
    let mut intervals = Vec::new();
    for row in accepted.iter().filter(|row| row["Domains"] == *domains) {
        let from = DateTime::parse_from_rfc3339(text(row, "WindowStart"))?.with_timezone(&Utc);
        let to = DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?.with_timezone(&Utc);
        ensure!(from < to, "Invalid accepted coverage");
        intervals.push((from, to));
    }
    intervals.sort();
    let mut covered_end = None;
    let mut gaps = Vec::new();
    for (from, to) in intervals {
        if let Some(previous) = covered_end {
            let end = from.min(start);
            if previous < end {
                gaps.push(json!({"start":previous,"end":end,"scope":domains,"status":"Outside upstream availability"}));
            }
        }
        covered_end = Some(covered_end.map_or(to, |previous: DateTime<Utc>| previous.max(to)));
    }
    if let Some(end) = covered_end.filter(|end| *end < start) {
        gaps.push(json!({"start":end,"end":start,"scope":domains,"status":"Outside upstream availability"}));
    }
    Ok(gaps)
}

pub(crate) fn retained_intervals(
    query_start: DateTime<Utc>,
    end: DateTime<Utc>,
    domains: &Value,
    accepted: Vec<Value>,
) -> Result<BTreeMap<String, Value>> {
    let retention_start = end - chrono::Duration::days(180);
    let mut historical = Vec::new();
    let mut recent = Vec::new();
    for row in accepted {
        if row["Domains"] != *domains {
            continue;
        }
        let from = DateTime::parse_from_rfc3339(text(&row, "WindowStart"))?.with_timezone(&Utc);
        let to = DateTime::parse_from_rfc3339(text(&row, "WindowEnd"))?.with_timezone(&Utc);
        ensure!(
            from < to && to - from <= chrono::Duration::days(1),
            "Invalid retained interval"
        );
        if to <= query_start {
            if to > retention_start {
                historical.push((from, to, row));
            }
        } else {
            recent.push(row);
        }
    }
    let mut result = endpoint_intervals(query_start, end, domains, recent)?;
    historical.sort_by_key(|(from, _, _)| *from);
    let mut previous_end = None;
    for (from, to, row) in historical {
        ensure!(
            previous_end.is_none_or(|previous| from >= previous),
            "Overlapping historical intervals"
        );
        previous_end = Some(to);
        ensure!(
            result.insert(text(&row, "Id").to_owned(), row).is_none(),
            "Duplicate retained interval"
        );
    }
    Ok(result)
}

fn merge_catalog_observation(prior: &mut Value, next: Value) {
    if prior["App"] == next["App"] {
        return;
    }
    let first = prior["App"].clone();
    let observations = prior
        .as_object_mut()
        .unwrap()
        .entry("ConflictingObservations")
        .or_insert_with(|| json!([first]))
        .as_array_mut()
        .unwrap();
    if !observations.contains(&next["App"]) {
        observations.push(next["App"].clone());
    }
}

/// Freeze discovery and time bounds in the normal plan cursor before hydration.
pub async fn plan(
    graph: &mut Graph,
    pool: &PgPool,
    run: Uuid,
    source: &str,
    inputs: &Inputs,
    tenant: &str,
) -> Result<Value> {
    if source == crate::binary_evidence::SOURCE {
        return crate::binary_evidence::plan(pool, run, tenant).await;
    }
    if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
    {
        return crate::identity_logons::plan(pool, run, source, tenant).await;
    }
    if source == crate::peripherals::SOURCE {
        return crate::peripherals::plan(pool, run, tenant).await;
    }
    let pinned = crate::collector_scope::run_scope(pool, run, source).await?;
    let selection = if pinned["selection"].is_object() {
        pinned["selection"].clone()
    } else {
        shadow_ai::run_selection(pool, run).await?
    };
    let end = Utc::now();
    let start = end - chrono::Duration::days(30);
    let mut records = BTreeMap::new();
    let mut manifest = json!({"Id":MANIFEST,"Kind":"Manifest","Source":source,"WindowStart":start.to_rfc3339(),"WindowEnd":end.to_rfc3339(),"ObservedAt":end.to_rfc3339(),"Selection":selection});
    if source == CLOUD {
        manifest["CollectionMode"] = json!("RollingSnapshot");
        manifest["CollectionNote"] = json!("Cloud Apps discovery exposes rolling P30D aggregates, not a verified incremental cursor; refresh selected app snapshots without adding their totals together.");
        let mut discovery = graph.discovery_client();
        let streams = pages(&mut discovery, ROOT, pool, run, "discovery streams")
            .await?
            .rows;
        manifest["Streams"] = json!(streams.len());
        let mut catalog = Vec::new();
        for stream in streams {
            let id = shadow_ai::path_id(text(&stream, "id"))?;
            let path = format!(
                "{ROOT}/{id}/microsoft.graph.security.aggregatedAppsDetails(period=duration'P30D')"
            );
            for mut app in pages(
                &mut discovery,
                &path,
                pool,
                run,
                &format!("catalog stream {id}"),
            )
            .await?
            .rows
            {
                shadow_ai::path_id(text(&app, "id"))?;
                app.as_object_mut()
                    .context("Invalid Defender app")?
                    .remove("Users");
                app["StreamId"] = json!(id);
                app["StreamName"] = stream["displayName"].clone();
                catalog.push(app);
            }
        }
        let included = shadow_ai::included(&catalog, &selection);
        for app in catalog {
            let id = format!(
                "app-{:x}",
                Sha256::digest(format!("{}/{}", text(&app, "StreamId"), text(&app, "id")))
            );
            let selected = included.contains(text(&app, "id"));
            let row = json!({"Id":id,"Kind":"App","Source":source,"Selected":selected,"DisplayName":app["displayName"],"App":app});
            if let Some(prior) = records.get_mut(&id) {
                merge_catalog_observation(prior, row);
            } else {
                records.insert(id, row);
            }
        }
        for (id, row) in &mut records {
            if row.get("ConflictingObservations").is_none() {
                continue;
            }
            let prior: Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='defender_cloud_apps' AND collection='Resources' AND object_id=$1 AND tenant_id=$2"))
                .bind(id).bind(tenant).fetch_optional(pool).await?;
            let observations = row["ConflictingObservations"].clone();
            if let Some(prior) = prior {
                *row = prior;
            } else {
                row["Selected"] = json!(false);
                row["App"] =
                    json!({"id":row["App"]["id"],"StreamId":row["App"]["StreamId"],"domains":[]});
            }
            row["ConflictingObservations"] = observations;
            row["ObservationConflict"] = json!("Catalog returned conflicting observations; accepted evidence retained, new values withheld pending review");
            row["_PreserveAccepted"] = json!(true);
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'defender_cloud_apps','Warning',$2)"))
                .bind(run).bind(format!("Conflicting catalog observations for {id}; previous accepted evidence retained")).execute(pool).await?;
        }
    } else {
        ensure!(source == ENDPOINT, "Unknown Defender source");
        let catalog: Vec<_> = inputs
            .values(CLOUD)
            .filter(|r| r["Kind"] == "App")
            .map(|r| r["App"].clone())
            .collect();
        ensure!(
            inputs.get(CLOUD, MANIFEST).is_some(),
            "Cloud Apps catalog has not been accepted; collect Cloud Apps first"
        );
        let included = shadow_ai::included(&catalog, &selection);
        let catalog_domains: BTreeSet<_> = catalog
            .iter()
            .filter(|a| included.contains(text(a, "id")))
            .flat_map(|a| array(a, "domains"))
            .filter_map(Value::as_str)
            .filter_map(shadow_ai::host)
            .collect();
        let scope = crate::collector_scope::run_scope(pool, run, ENDPOINT).await?;
        let domains = scope["scope"]["settings"]["domains"]
            .as_array()
            .map(|items| {
                items
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned)
                    .collect::<BTreeSet<_>>()
            })
            .unwrap_or(catalog_domains);
        manifest["CollectorScope"] = scope;
        manifest["Domains"] = json!(domains);
        manifest["CloudGeneration"] = inputs.versions[CLOUD].clone();
        let accepted = crate::interval_reuse::accepted(pool, ENDPOINT, tenant).await?;
        let domains = json!(domains);
        let configured = collector_window::frozen(&pinned)?;
        let (policy, query_start, query_end) = if let Some(policy) = configured {
            let plan = policy.partitions(ENDPOINT, end, &domains, &accepted)?;
            records = plan.records;
            manifest["CoverageGaps"] = json!(plan.gaps);
            (policy, plan.from, plan.to)
        } else {
            // Preserve previously frozen Endpoint profiles without a policy.
            manifest["CoverageGaps"] = json!(unavailable_gaps(start, &domains, &accepted)?);
            records = retained_intervals(start, end, &domains, accepted)?;
            (
                QueryWindow::Lookback {
                    hours: HUNTING_HORIZON_HOURS,
                },
                start,
                end,
            )
        };
        let reused = records
            .values()
            .filter(|r| r.get("_ReuseHash").is_some())
            .count();
        manifest["CollectionMode"] = json!("AcceptedCoverageIncremental");
        manifest["QueryWindow"] = json!(policy);
        manifest["ReusedIntervals"] = json!(reused);
        manifest["QueriedIntervals"] = json!(records.len() - reused);
        manifest["RequestedWindowStart"] = json!(query_start.to_rfc3339());
        manifest["RequestedWindowEnd"] = json!(query_end.to_rfc3339());
        let actual_start = records
            .values()
            .map(|r| DateTime::parse_from_rfc3339(text(r, "WindowStart")))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .min()
            .context("Endpoint plan is empty")?;
        manifest["RetainedWindowStart"] = json!(actual_start.to_rfc3339());
        manifest["RetentionDays"] = json!(180);
        let report_end = records
            .values()
            .map(|row| DateTime::parse_from_rfc3339(text(row, "WindowEnd")))
            .collect::<Result<Vec<_>, _>>()?
            .into_iter()
            .max()
            .context("Endpoint plan is empty")?
            .with_timezone(&Utc);
        let report_floor = report_end - chrono::Duration::days(30);
        let report_start = records
            .values()
            .filter(|row| {
                DateTime::parse_from_rfc3339(text(row, "WindowEnd"))
                    .is_ok_and(|to| to > report_floor)
            })
            .map(|row| text(row, "WindowStart"))
            .min()
            .unwrap_or("");
        manifest["WindowStart"] = json!(report_start);
        manifest["WindowEnd"] = json!(report_end.to_rfc3339());
        manifest["CollectionNote"] = json!("Query only uncovered intervals within the frozen JSON window; reuse accepted same-scope coverage. Late-arriving events within accepted intervals are not replayed. Reporting and retention use accepted intervals independently of the requested range.");
        let message = format!("Endpoint window {query_start} to {query_end}: {reused} accepted intervals reused; {} uncovered intervals to query.", records.len()-reused);
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,$2,'Enumerating',$3)"))
            .bind(run).bind(source).bind(message).execute(pool).await?;
    }
    records.insert(MANIFEST.into(), manifest);
    Ok(json!({"Records":records,"TenantId":tenant}))
}

pub async fn partition(
    graph: &mut Graph,
    pool: &PgPool,
    run: Uuid,
    source: &str,
    id: &str,
    plan: &Value,
) -> Result<Value> {
    if source == crate::binary_evidence::SOURCE {
        return crate::binary_evidence::partition(graph, pool, id, plan).await;
    }
    if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
    {
        return crate::identity_logons::partition(graph, source, id, plan).await;
    }
    if source == crate::peripherals::SOURCE {
        return crate::peripherals::partition(graph, pool, id, plan).await;
    }
    let mut row = plan["Records"][id].clone();
    ensure!(
        row.is_object(),
        "Defender partition absent from frozen plan"
    );
    if row["_PreserveAccepted"] == true {
        row.as_object_mut().unwrap().remove("_PreserveAccepted");
        validate(source, &row)?;
        return Ok(row);
    }
    if let Some(hash) = row.get("_ReuseHash").and_then(Value::as_str) {
        ensure!(
            source == ENDPOINT && row["Kind"] == "Day",
            "Invalid reuse source"
        );
        let retained:Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT r.data FROM source_current_records r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='defender_endpoint' AND r.collection='Resources' AND r.object_id=$1 AND r.tenant_id=$2 AND md5(r.data::text)=$3 AND d.imported_at::text=$4 AND d.metadata->>'collection_status'='Complete'"))
            .bind(id).bind(text(plan,"TenantId")).bind(hash).bind(text(&row,"_ReuseGeneration"))
            .fetch_optional(pool).await?;
        let retained = retained
            .context("Accepted Endpoint interval changed after planning; start a new run")?;
        validate(source, &retained)?;
        return Ok(retained);
    }
    if row["Kind"] == "App" && row["Selected"] == true {
        let app = &row["App"];
        let stream = shadow_ai::path_id(text(app, "StreamId"))?;
        let app_id = shadow_ai::path_id(text(app, "id"))?;
        let path=format!("{ROOT}/{stream}/microsoft.graph.security.aggregatedAppsDetails(period=duration'P30D')/{app_id}/users");
        let read = pages(
            &mut graph.discovery_client(),
            &path,
            pool,
            run,
            &format!("users for app {app_id} ({})", text(app, "displayName")),
        )
        .await?;
        row["App"]["Users"] = json!(read.rows);
        row["UserPagination"] = read.receipt;
    } else if row["Kind"] == "Day" {
        let domain_json = serde_json::to_string(&row["Domains"])?;
        let from = text(&row, "WindowStart");
        let to = text(&row, "WindowEnd");
        let query = format!(
            r#"let domains=dynamic({domain_json});
let network=materialize(DeviceNetworkEvents
| where Timestamp >= datetime({from}) and Timestamp < datetime({to})
| extend Domain=tolower(tostring(parse_url(iff(RemoteUrl contains '://',RemoteUrl,strcat('https://',RemoteUrl))).Host))
| distinct Timestamp, DeviceId, DeviceName, ReportId, InitiatingProcessAccountObjectId, InitiatingProcessAccountUpn, Domain
| summarize Connections=count(), FirstSeen=min(Timestamp), LastSeen=max(Timestamp) by DeviceId, DeviceName, AccountObjectId=InitiatingProcessAccountObjectId, AccountUpn=InitiatingProcessAccountUpn, Domain);
let matchingHosts=network | distinct Domain
| mv-apply CatalogDomain=domains to typeof(string) on (where Domain == CatalogDomain or Domain endswith strcat('.',CatalogDomain))
| distinct Domain;
let activity=materialize(network | where Domain in (matchingHosts));
activity
| join kind=leftouter (DeviceInfo | where Timestamp < datetime({to}) | where DeviceId in (activity | project DeviceId) | summarize arg_max(Timestamp, AadDeviceId, OSPlatform, ExposureLevel, OnboardingStatus) by DeviceId | project DeviceId, AadDeviceId, OSPlatform, ExposureLevel, OnboardingStatus) on DeviceId
| project DeviceId, DeviceName, AccountObjectId, AccountUpn, Domain, Connections, FirstSeen, LastSeen, AadDeviceId, OSPlatform, ExposureLevel, OnboardingStatus"#
        );
        let endpoint = if array(&row, "Domains").is_empty() {
            json!([])
        } else {
            let result = graph
                .hunt(&query, &format!("{from}/{to}"))
                .await
                .with_context(|| format!("Endpoint {id}, {from} to {to}"))?;
            let rows = result["results"]
                .as_array()
                .context("Endpoint hunting results missing")?;
            ensure!(
                rows.len() < 100_000 && result.get("@odata.nextLink").is_none(),
                "Endpoint {id} may be truncated; successful days retained for retry"
            );
            json!(rows)
        };
        row["Endpoint"] = endpoint;
    }
    validate(source, &row)?;
    Ok(row)
}

pub fn validate(source: &str, row: &Value) -> Result<()> {
    if source == crate::binary_evidence::SOURCE {
        return crate::binary_evidence::validate(row);
    }
    if [
        crate::identity_logons::SOURCE,
        crate::identity_logons::QUERIES,
    ]
    .contains(&source)
    {
        return crate::identity_logons::validate(source, row);
    }
    if source == crate::peripherals::SOURCE {
        return crate::peripherals::validate(row);
    }
    ensure!(
        is_source(source) && row["Source"] == source,
        "Defender source mismatch"
    );
    match text(row, "Kind") {
        "Manifest" => {
            ensure!(
                row["Id"] == MANIFEST && row["Selection"].is_object(),
                "Invalid Defender manifest"
            );
            let from = DateTime::parse_from_rfc3339(text(row, "WindowStart"))?;
            let to = DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?;
            ensure!(from < to, "Invalid Defender window");
        }
        "App" => {
            ensure!(
                source == CLOUD && row["Selected"].is_boolean(),
                "Invalid Cloud Apps record"
            );
            let app = &row["App"];
            ensure!(app["domains"].is_array(), "Cloud Apps domains missing");
            for user in array(app, "Users") {
                ensure!(
                    !text(user, "userIdentifier").trim().is_empty(),
                    "Cloud Apps user identifier missing"
                );
            }
            shadow_ai::path_id(text(app, "id"))?;
            shadow_ai::path_id(text(app, "StreamId"))?;
            ensure!(
                row["Id"]
                    == format!(
                        "app-{:x}",
                        Sha256::digest(format!("{}/{}", text(app, "StreamId"), text(app, "id")))
                    ),
                "Cloud Apps partition identity mismatch"
            );
            if row["Selected"] == true {
                ensure!(app["Users"].is_array(), "Selected app users missing");
                if row["UserPagination"]["CompletionBasis"] == "VerifiedUserCount" {
                    let proof = &row["UserPagination"];
                    ensure!(
                        proof["EmptyPages"].as_u64().is_some_and(|n| n > 0)
                            && proof["Rows"].as_u64() == Some(array(app, "Users").len() as u64),
                        "Invalid Defender pagination receipt"
                    );
                    verify_user_count(
                        array(app, "Users"),
                        proof["BeforeUserCount"].as_u64(),
                        proof["AfterUserCount"].as_u64(),
                    )?;
                } else if row["UserPagination"]["CompletionBasis"] == "FiveEmptyPages" {
                    let proof = &row["UserPagination"];
                    ensure!(
                        proof["EmptyPages"] == 5
                            && proof["Pages"].as_u64().is_some_and(|n| n >= 5)
                            && proof["Rows"].as_u64() == Some(array(app, "Users").len() as u64)
                            && !text(proof, "Warning").is_empty(),
                        "Invalid five-empty-page completion receipt"
                    );
                }
            } else {
                ensure!(
                    app.get("Users").is_none(),
                    "Unselected app contains user evidence"
                );
            }
            if !app["riskScore"].is_null() {
                ensure!(
                    app["riskScore"]
                        .as_i64()
                        .is_some_and(|n| (0..=10).contains(&n)),
                    "Invalid Defender risk score"
                );
            }
        }
        "Day" => {
            ensure!(
                source == ENDPOINT
                    && (text(row, "Id").starts_with("interval-")
                        || text(row, "Id")
                            .strip_prefix("day-")
                            .and_then(|s| s.parse::<u8>().ok())
                            .is_some_and(|d| d < 30)),
                "Invalid Endpoint day"
            );
            let from = DateTime::parse_from_rfc3339(text(row, "WindowStart"))?;
            let to = DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?;
            ensure!(
                from < to && to - from <= chrono::Duration::days(1),
                "Invalid Endpoint daily bounds"
            );
            if text(row, "Id").starts_with("interval-") {
                ensure!(
                    text(row, "Id")
                        == interval_id(
                            from.with_timezone(&Utc),
                            to.with_timezone(&Utc),
                            &row["Domains"]
                        ),
                    "Invalid Endpoint interval identity"
                );
            }
            let domains = row["Domains"]
                .as_array()
                .context("Endpoint domains missing")?;
            for evidence in row["Endpoint"]
                .as_array()
                .context("Endpoint evidence missing")?
            {
                let domain =
                    shadow_ai::host(text(evidence, "Domain")).context("Invalid Endpoint domain")?;
                ensure!(
                    domains
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|d| domain == d || domain.ends_with(&format!(".{d}"))),
                    "Endpoint evidence outside selected domains"
                );
                ensure!(
                    !text(evidence, "DeviceId").is_empty() && evidence["Connections"].is_u64(),
                    "Invalid Endpoint identity/count"
                );
                let first = DateTime::parse_from_rfc3339(text(evidence, "FirstSeen"))?;
                let last = DateTime::parse_from_rfc3339(text(evidence, "LastSeen"))?;
                ensure!(
                    from <= first && first <= last && last < to,
                    "Endpoint evidence outside daily window"
                );
            }
        }
        _ => anyhow::bail!("Unknown Defender record kind"),
    }
    Ok(())
}

async fn catalog_rows(
    connection: &mut PgConnection,
    tenant: &str,
    source: &str,
    user: Option<&str>,
) -> Result<(Vec<Value>, Vec<Value>), sqlx::Error> {
    use sqlx::Row;
    let rows=sqlx::query(&crate::tenants::sql("SELECT a.catalog,a.selected,a.data || CASE WHEN a.selected THEN jsonb_build_object('Users',coalesce((SELECT jsonb_agg(jsonb_build_object('userIdentifier',p.identifier) ORDER BY p.identifier) FROM source_shadow_people p WHERE p.row_id=a.row_id AND p.slot=a.slot AND p.role=a.role AND ($3::text IS NULL OR lower(p.identifier)=lower($3) OR lower(p.identifier) IN(SELECT upn_key FROM source_entity_current WHERE source_id='users' AND collection='Users' AND tenant_id=$1 AND object_id=lower($3)))),'[]'::jsonb)) ELSE '{}'::jsonb END AS data FROM source_shadow_apps a JOIN source_entity_current r ON r.row_id=a.row_id WHERE a.tenant_id=$1 AND a.source_id=$2 AND ($3::text IS NULL OR a.selected) ORDER BY r.object_id,a.role,a.slot"))
        .bind(tenant).bind(source).bind(user).fetch_all(connection).await?;
    let mut catalog = Vec::new();
    let mut apps = Vec::new();
    for row in rows {
        let mut app: Value = row.get("data");
        if row.get::<bool, _>("selected") {
            apps.push(app.clone());
        }
        if row.get::<bool, _>("catalog") {
            app.as_object_mut()
                .ok_or_else(|| {
                    sqlx::Error::Protocol("Accepted application is not an object".into())
                })?
                .remove("Users");
            catalog.push(app);
        }
    }
    Ok((catalog, apps))
}

/// Exact catalog lookup for review writes; does not load observations or all app choices.
pub(crate) async fn catalog_app(
    connection: &mut PgConnection,
    tenant: &str,
    id: &str,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT a.data FROM source_shadow_apps a JOIN source_entity_current r ON r.row_id=a.row_id JOIN source_documents d ON d.id=a.source_id WHERE a.tenant_id=$1 AND a.catalog AND a.data->>'id'=$2 AND d.metadata->>'collection_status'='Complete' AND d.sha256<>'' AND a.source_id=CASE WHEN EXISTS(SELECT 1 FROM source_entity_current m JOIN source_documents doc ON doc.id=m.source_id WHERE m.source_id='defender_cloud_apps' AND m.collection='Resources' AND m.object_id='000-manifest' AND m.tenant_id=$1 AND m.data->>'Source'='defender_cloud_apps' AND m.data->>'Kind'='Manifest' AND doc.metadata->>'collection_status'='Complete') THEN 'defender_cloud_apps' ELSE 'shadow_ai' END ORDER BY r.object_id,a.role,a.slot LIMIT 1"))
 .bind(tenant).bind(id).fetch_optional(connection).await
}

/// Read accepted source generations only. Legacy combined evidence remains readable.
pub async fn bundle(
    connection: &mut PgConnection,
    tenant: &str,
    user: Option<&str>,
    include_endpoint: bool,
) -> Result<Value, sqlx::Error> {
    // Read manifests separately: never materialize every daily Endpoint array
    // (and then clone it) in a web request.
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT r.data || jsonb_build_object('_SourceGeneration',d.imported_at::text) FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id IN ('defender_cloud_apps','defender_endpoint') AND r.collection='Resources' AND r.tenant_id=$1 AND r.object_id='000-manifest' AND d.metadata->>'collection_status'='Complete' ORDER BY r.source_id"))
        .bind(tenant).fetch_all(&mut *connection).await?;
    let cloud = rows
        .iter()
        .find(|r| r["Source"] == CLOUD && r["Kind"] == "Manifest");
    let Some(cloud) = cloud else {
        let mut legacy:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT data - 'Endpoint' FROM source_entity_current WHERE source_id='shadow_ai' AND collection='Resources' AND object_id='shadow_ai' AND tenant_id=$1"))
            .bind(tenant).fetch_optional(&mut *connection).await?.unwrap_or(Value::Null);
        if !legacy.is_null() {
            let (catalog, apps) = catalog_rows(connection, tenant, "shadow_ai", user).await?;
            legacy["Catalog"] = json!(catalog);
            legacy["Apps"] = json!(apps);
            legacy["Endpoint"] = json!(if include_endpoint {
                endpoint_summary(connection, tenant, true, user).await?
            } else {
                vec![]
            });
        }
        return Ok(legacy);
    };
    let endpoint = rows
        .iter()
        .find(|r| r["Source"] == ENDPOINT && r["Kind"] == "Manifest");
    let (catalog, apps) = catalog_rows(connection, tenant, CLOUD, user).await?;
    let evidence = if include_endpoint {
        endpoint_summary(connection, tenant, false, user).await?
    } else {
        vec![]
    };
    let mut result = json!({"Id":"shadow_ai","SchemaVersion":2,"Selection":cloud["Selection"],"Streams":cloud["Streams"],"WindowStart":cloud["WindowStart"],"WindowEnd":cloud["WindowEnd"],"ObservedAt":cloud["ObservedAt"],"EndpointAvailable":endpoint.is_some(),"EndpointScopeCurrent":endpoint.is_some_and(|e|e["CloudGeneration"]==cloud["_SourceGeneration"]),"EndpointWindowStart":endpoint.map(|e|&e["WindowStart"]),"EndpointWindowEnd":endpoint.map(|e|&e["WindowEnd"]),"EndpointObservedAt":endpoint.map(|e|&e["ObservedAt"])});
    result["Catalog"] = Value::Array(catalog);
    result["Apps"] = Value::Array(apps);
    result["Endpoint"] = Value::Array(evidence);
    Ok(result)
}

/// Read and release one day at a time, retaining compact report summaries with
/// exact counts/time bounds. Raw accepted source records are unchanged.
async fn endpoint_summary(
    connection: &mut PgConnection,
    tenant: &str,
    legacy: bool,
    user: Option<&str>,
) -> Result<Vec<Value>, sqlx::Error> {
    let source = if legacy { "shadow_ai" } else { ENDPOINT };
    let mut rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT s.data FROM source_endpoint_summaries s JOIN source_documents d ON d.id=s.source_id WHERE s.tenant_id=$1 AND s.source_id=$2 AND s.active AND ($3 OR d.metadata->>'collection_status'='Complete') AND ($4::text IS NULL OR lower(s.data->>'AccountObjectId')=lower($4) OR lower(s.data->>'AccountUpn') IN(SELECT upn_key FROM source_entity_current WHERE source_id='users' AND collection='Users' AND tenant_id=$1 AND object_id=lower($4)) OR (coalesce(s.data->>'AccountObjectId','')='' AND coalesce(s.data->>'AccountUpn','')='' AND lower(s.data->>'AadDeviceId') IN(SELECT lower(r.data->>'DeviceId') FROM source_device_profiles r JOIN source_device_people p ON p.row_id=r.row_id WHERE p.tenant_id=$1 AND p.user_id=lower($4) AND r.retired_at IS NULL)))"))
        .bind(tenant).bind(source).bind(legacy).bind(user).fetch_all(connection).await?;
    rows.sort_by_cached_key(|row| ENDPOINT_IDENTITY.map(|field| row[field].to_string()));
    Ok(rows)
}

const ENDPOINT_IDENTITY: [&str; 9] = [
    "DeviceId",
    "DeviceName",
    "AccountObjectId",
    "AccountUpn",
    "Domain",
    "AadDeviceId",
    "OSPlatform",
    "ExposureLevel",
    "OnboardingStatus",
];

#[cfg(test)]
#[derive(Default)]
struct EndpointSummaries {
    buckets: HashMap<u64, Vec<usize>>,
    rows: Vec<Value>,
}

#[cfg(test)]
fn merge_endpoint_summary(summaries: &mut EndpointSummaries, row: Value) {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    for field in ENDPOINT_IDENTITY {
        row[field].hash(&mut hash);
    }
    merge_endpoint_bucket(summaries, row, hash.finish());
}

#[cfg(test)]
fn merge_endpoint_bucket(summaries: &mut EndpointSummaries, row: Value, hash: u64) {
    let bucket = summaries.buckets.entry(hash).or_default();
    // Hash collisions must never merge different device/user/domain identities.
    let matching = bucket.iter().copied().find(|&index| {
        ENDPOINT_IDENTITY
            .iter()
            .all(|field| summaries.rows[index][*field] == row[*field])
    });
    if let Some(index) = matching {
        let current = &mut summaries.rows[index];
        for field in ["Connections", "ObservationCount"] {
            current[field] =
                json!(current[field].as_u64().unwrap_or(0) + row[field].as_u64().unwrap_or(0));
        }
        if row["FirstSeen"].as_str().unwrap_or("") < current["FirstSeen"].as_str().unwrap_or("") {
            current["FirstSeen"] = row["FirstSeen"].clone();
        }
        if row["LastSeen"].as_str().unwrap_or("") > current["LastSeen"].as_str().unwrap_or("") {
            current["LastSeen"] = row["LastSeen"].clone();
        }
    } else {
        bucket.push(summaries.rows.len());
        summaries.rows.push(row);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn instant(day: u32) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-11-{day:02}T00:00:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    }
    fn accepted_day(day: u32) -> Value {
        json!({"Id":format!("day-{day:02}"),"Kind":"Day","Source":ENDPOINT,
            "WindowStart":instant(day).to_rfc3339(),"WindowEnd":instant(day+1).to_rfc3339(),
            "Domains":["example.com"],"_ReuseHash":"accepted","_ReuseGeneration":"generation"})
    }
    #[test]
    fn default_window_starts_at_latest_accepted_matching_boundary() {
        let domains = json!(["example.com"]);
        let anchor = instant(9);
        let mut other = accepted_day(7);
        other["Domains"] = json!(["other.example"]);
        let accepted = vec![accepted_day(2), accepted_day(6), other];
        let (from, to) = QueryWindow::default()
            .bounds(anchor, &domains, &accepted, HUNTING_HORIZON_HOURS)
            .unwrap();
        assert_eq!((from, to), (instant(7), anchor));
        let rows =
            collector_window::window_plan(from, to, anchor, ENDPOINT, &domains, accepted).unwrap();
        assert!(rows.contains_key("day-02") && rows.contains_key("day-06"));
        assert_eq!(
            rows.values()
                .filter(|row| row.get("_ReuseHash").is_none())
                .count(),
            2
        );
        assert_eq!(
            QueryWindow::default()
                .bounds(anchor, &json!(["new.example"]), &[], HUNTING_HORIZON_HOURS)
                .unwrap(),
            (instant(8), anchor)
        );
    }

    #[test]
    fn fixed_window_clips_fresh_requests_and_preserves_newer_evidence() {
        let domains = json!(["example.com"]);
        let anchor = instant(9);
        let query_end = instant(4) + chrono::Duration::hours(6);
        let policy = QueryWindow::Fixed {
            from_utc: instant(4),
            to_utc: query_end,
        };
        let (from, to) = policy
            .bounds(anchor, &domains, &[], HUNTING_HORIZON_HOURS)
            .unwrap();
        let records = collector_window::window_plan(
            from,
            to,
            anchor,
            ENDPOINT,
            &domains,
            vec![accepted_day(2), accepted_day(6)],
        )
        .unwrap();
        assert_eq!(records.len(), 3);
        assert!(records.contains_key("day-02") && records.contains_key("day-06"));
        let new = &records[&interval_id(from, to, &domains)];
        assert_eq!(new["WindowStart"], from.to_rfc3339());
        assert_eq!(new["WindowEnd"], query_end.to_rfc3339());
        let gaps = collector_window::coverage_gaps(&records, &domains, instant(1)).unwrap();
        assert_eq!(gaps.len(), 2);
        assert_eq!(gaps[0]["status"], "Not selected for this collection");
        assert!(policy
            .bounds(instant(4), &domains, &[], HUNTING_HORIZON_HOURS)
            .is_err());
    }

    #[test]
    fn expired_coverage_holes_remain_explicit_and_scope_isolated() {
        let start = DateTime::parse_from_rfc3339("2026-10-13T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let rows = vec![
            json!({"Domains":["a"],"WindowStart":"2026-10-10T00:00:00Z","WindowEnd":"2026-10-11T00:00:00Z"}),
            json!({"Domains":["a"],"WindowStart":"2026-10-12T00:00:00Z","WindowEnd":"2026-10-13T00:00:00Z"}),
            json!({"Domains":["b"],"WindowStart":"2026-10-11T00:00:00Z","WindowEnd":"2026-10-12T00:00:00Z"}),
        ];
        let gaps = unavailable_gaps(start, &json!(["a"]), &rows).unwrap();
        assert_eq!(gaps.len(), 1);
        assert_eq!(gaps[0]["start"], "2026-10-11T00:00:00Z");
        assert_eq!(gaps[0]["end"], "2026-10-12T00:00:00Z");
        assert!(unavailable_gaps(start, &json!(["unknown"]), &rows)
            .unwrap()
            .is_empty());
    }
    #[test]
    fn database_retention_is_180_days_without_historical_queries() {
        let end = instant(10);
        let query_start = end - chrono::Duration::days(30);
        let domains = json!(["example.com"]);
        let accepted=[10,60,179,181].into_iter().map(|age| {
            let from=end-chrono::Duration::days(age);
            json!({"Id":format!("age-{age}"),"Kind":"Day","WindowStart":from.to_rfc3339(),"WindowEnd":(from+chrono::Duration::days(1)).to_rfc3339(),"Domains":domains,"_ReuseHash":"hash","_ReuseGeneration":"generation"})
        }).collect();
        let rows = retained_intervals(query_start, end, &domains, accepted).unwrap();
        assert!(rows.contains_key("age-60") && rows.contains_key("age-179"));
        assert!(!rows.contains_key("age-181"));
        for row in rows.values().filter(|row| row.get("_ReuseHash").is_none()) {
            assert!(DateTime::parse_from_rfc3339(text(row, "WindowStart")).unwrap() >= query_start);
        }
        assert_eq!(
            rows.values()
                .filter(|row| row.get("_ReuseHash").is_none())
                .count(),
            29
        );
    }
    #[test]
    fn endpoint_reuses_accepted_coverage_and_queries_only_tail_and_holes() {
        let domains = json!(["example.com"]);
        let end = instant(5) + chrono::Duration::hours(2);
        let rows = endpoint_intervals(
            instant(1),
            end,
            &domains,
            vec![accepted_day(1), accepted_day(3), accepted_day(4)],
        )
        .unwrap();
        let new: Vec<_> = rows
            .values()
            .filter(|r| r.get("_ReuseHash").is_none())
            .collect();
        assert_eq!(rows.len(), 5);
        assert_eq!(new.len(), 2);
        assert_eq!(new[0]["WindowStart"], instant(2).to_rfc3339());
        assert_eq!(new[0]["WindowEnd"], instant(3).to_rfc3339());
        assert_eq!(new[1]["WindowStart"], instant(5).to_rfc3339());
        assert_eq!(new[1]["WindowEnd"], end.to_rfc3339());
        for row in new {
            let mut complete = row.clone();
            complete["Endpoint"] = json!([]);
            validate(ENDPOINT, &complete).unwrap();
            complete["Id"] = json!("interval-forged");
            assert!(validate(ENDPOINT, &complete).is_err());
        }
    }
    #[test]
    fn endpoint_same_bounds_need_no_queries_and_scope_change_backfills() {
        let accepted = vec![accepted_day(1), accepted_day(2)];
        let same = endpoint_intervals(
            instant(1),
            instant(3),
            &json!(["example.com"]),
            accepted.clone(),
        )
        .unwrap();
        assert!(same.values().all(|r| r.get("_ReuseHash").is_some()));
        let changed =
            endpoint_intervals(instant(1), instant(3), &json!(["new.example"]), accepted).unwrap();
        assert_eq!(changed.len(), 2);
        assert!(changed.values().all(|r| r.get("_ReuseHash").is_none()));
    }
    #[test]
    fn endpoint_retention_keeps_boundary_aggregate_whole_and_rejects_overlap() {
        let domains = json!(["example.com"]);
        let start = instant(2) + chrono::Duration::hours(1);
        let rows = endpoint_intervals(
            start,
            instant(4),
            &domains,
            vec![accepted_day(1), accepted_day(2), accepted_day(3)],
        )
        .unwrap();
        assert_eq!(rows.len(), 2);
        assert_eq!(rows["day-02"]["WindowStart"], instant(2).to_rfc3339());
        assert!(endpoint_intervals(
            instant(1),
            instant(3),
            &domains,
            vec![accepted_day(1), accepted_day(1)]
        )
        .is_err());
        assert!(endpoint_intervals(
            instant(1),
            instant(2) + chrono::Duration::hours(1),
            &domains,
            vec![accepted_day(2)]
        )
        .is_err());
    }
    #[test]
    fn daily_summaries_preserve_counts_bounds_and_identity_changes() {
        let mut summaries = EndpointSummaries::default();
        let first = json!({"DeviceId":"one","Domain":"ai.example.com","AccountObjectId":"person","Connections":3,"ObservationCount":2,"FirstSeen":"2026-11-01T00:00:00Z","LastSeen":"2026-11-01T02:00:00Z"});
        merge_endpoint_summary(&mut summaries, first.clone());
        let mut next = first.clone();
        next["Connections"] = json!(7);
        next["LastSeen"] = json!("2026-11-02T02:00:00Z");
        merge_endpoint_summary(&mut summaries, next);
        let merged = &summaries.rows[0];
        assert_eq!(merged["Connections"], 10);
        assert_eq!(merged["ObservationCount"], 4);
        assert_eq!(merged["FirstSeen"], first["FirstSeen"]);
        assert_eq!(merged["LastSeen"], "2026-11-02T02:00:00Z");
        for field in [
            "DeviceId",
            "AccountObjectId",
            "Domain",
            "ExposureLevel",
            "AccountUpn",
        ] {
            let mut changed = first.clone();
            changed[field] = json!("");
            merge_endpoint_summary(&mut summaries, changed);
        }
        assert_eq!(summaries.rows.len(), 6);
    }
    #[test]
    fn summary_hash_collision_never_merges_distinct_identities() {
        let mut summaries = EndpointSummaries::default();
        for id in ["one", "two", "one"] {
            merge_endpoint_bucket(
                &mut summaries,
                json!({"DeviceId":id,"Connections":1,"ObservationCount":1}),
                7,
            );
        }
        assert_eq!(summaries.rows.len(), 2);
        assert_eq!(summaries.rows[0]["Connections"], 2);
        assert_eq!(summaries.rows[1]["Connections"], 1);
    }
    #[test]
    fn pagination_stops_nonprogress_without_accepting_partial_rows() {
        let mut g = PageGuard::default();
        g.page(&[json!({"id":1})]).unwrap();
        for _ in 0..5 {
            g.page(&[]).unwrap();
        }
        assert_eq!(g.empty, 5);
        g.page(&[json!({"id":2})]).unwrap();
        assert_eq!(g.empty, 0);
        let mut g = PageGuard::default();
        g.page(&[json!({"id":1})]).unwrap();
        assert!(g.page(&[json!({"id":1})]).is_err());
        let mut g = PageGuard::default();
        g.cursor("one").unwrap();
        assert!(g.cursor("one").is_err());
        let mut g = PageGuard::default();
        g.page(&[]).unwrap();
    }

    #[test]
    fn empty_tail_requires_stable_live_count_and_distinct_users() {
        let rows: Vec<_> = (0..803)
            .map(|n| json!({"userIdentifier":format!("user-{n}")}))
            .collect();
        verify_user_count(&rows, Some(803), Some(803)).unwrap();
        assert!(verify_user_count(&rows, Some(804), Some(804)).is_err());
        assert!(verify_user_count(&rows, Some(803), Some(804)).is_err());
        assert!(verify_user_count(&rows, None, Some(803)).is_err());
        assert!(verify_user_count(&rows, Some(803), None).is_err());
        let mut duplicate = rows.clone();
        duplicate[802] = duplicate[0].clone();
        assert!(verify_user_count(&duplicate, Some(803), Some(803)).is_err());
        duplicate[802] = json!({"userIdentifier":" "});
        assert!(verify_user_count(&duplicate, Some(803), Some(803)).is_err());
        verify_user_count(&[], Some(0), Some(0)).unwrap();
        assert!(verify_user_count(&[], None, None).is_err());
    }

    #[test]
    fn five_empty_pages_accept_run_completion_with_auditable_count_mismatch() {
        let mut row = json!({"Source":CLOUD,"Kind":"App","Selected":true,
            "Id":format!("app-{:x}",Sha256::digest("stream1/2")),
            "App":{"id":"2","StreamId":"stream1","domains":[],"Users":[{"userIdentifier":"u1"}]},
            "UserPagination":{"CompletionBasis":"FiveEmptyPages","EmptyPages":5,"Pages":6,"Rows":1,"BeforeUserCount":2,"Warning":"Count equality was not verified"}});
        validate(CLOUD, &row).unwrap();
        row["UserPagination"]["EmptyPages"] = json!(4);
        assert!(validate(CLOUD, &row).is_err());
        row["UserPagination"]["EmptyPages"] = json!(5);
        row["UserPagination"]["Rows"] = json!(2);
        assert!(validate(CLOUD, &row).is_err());
    }
}
#[test]
fn catalog_duplicate_pages_preserve_conflicts() {
    let mut row = json!({"Id":"app-one","App":{"id":"one","StreamId":"stream","userCount":12}});
    let same = row.clone();
    merge_catalog_observation(&mut row, same);
    assert!(row.get("ConflictingObservations").is_none());
    let next = json!({"Id":"app-one","App":{"id":"one","StreamId":"stream","userCount":13}});
    merge_catalog_observation(&mut row, next.clone());
    merge_catalog_observation(&mut row, next);
    assert_eq!(row["App"]["userCount"], 12);
    assert_eq!(row["ConflictingObservations"].as_array().unwrap().len(), 2);
}
