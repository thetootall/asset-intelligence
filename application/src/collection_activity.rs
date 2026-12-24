//! Daily Graph event partitions: durable staging, accepted cache, exact user facts.
use crate::collection_contract::{guid, text, Inputs};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, TimeZone, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::{
    collections::{BTreeMap, BTreeSet},
    io::Write,
    path::Path,
};
use uuid::Uuid;

// Query a whole-second envelope, then retain the exact uncovered interval.
pub(crate) fn graph_bounds(
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> (DateTime<Utc>, DateTime<Utc>) {
    let from = DateTime::from_timestamp(start.timestamp(), 0).unwrap();
    let mut to = DateTime::from_timestamp(end.timestamp(), 0).unwrap();
    if end.timestamp_subsec_nanos() != 0 {
        to += Duration::seconds(1);
    }
    (from, to)
}

fn in_exact_interval(at: DateTime<Utc>, start: DateTime<Utc>, end: DateTime<Utc>) -> Result<bool> {
    let (from, to) = graph_bounds(start, end);
    ensure!(at >= from && at < to,
        "Sign-in timestamp {at} outside Graph query interval [{from}, {to}); exact UTC partition [{start}, {end}). Accepted evidence retained");
    Ok(at >= start && at < end)
}

// A gone sign-in page can be transient. Replay this date's original query,
// never the failed continuation token, and never combine partial attempts.
async fn read_day(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    key: &str,
    completed: usize,
    query: &str,
) -> Result<Vec<Value>> {
    for attempt in 1..=3 {
        match graph.pages(query).await {
            Ok((rows, _)) => return Ok(rows),
            Err(error) => {
                let gone = error
                    .downcast_ref::<crate::graph::GraphStatus>()
                    .is_some_and(|status| status.0 == 410);
                if !gone || attempt == 3 {
                    return Err(error.context(format!(
                        "Sign-in UTC day {key} failed on attempt {attempt}/3; {completed} completed days retained"
                    )));
                }
                let message = format!("Sign-in UTC day {key}: HTTP 410; restarting this unfinished day from its original query (attempt {}/3). Partial pages discarded; {completed} completed days retained. {error:#}", attempt + 1);
                crate::delta::progress(pool, run, "access", "Hydrating", completed, 31, &message)
                    .await?;
                // Routine progress persists only boundary events. Recovery must
                // remain in history even when it happens midway through a source.
                if completed != 0 && completed != 31 {
                    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'access','Hydrating',$2)"))
                        .bind(run).bind(&message).execute(pool).await?;
                }
                tokio::time::sleep(std::time::Duration::from_secs(2 * attempt)).await;
            }
        }
    }
    unreachable!("Last failed attempt returns its error")
}

// A sign-in can finish after midnight with the same ID and a revised timestamp.
// Select the later observation only when attribution agrees. Conflicts retain
// the earlier observation and both payloads, never silently change attribution.
fn reconcile_event(prior: &Value, next: &Value) -> Result<Value> {
    ensure!(
        prior["Id"] == next["Id"],
        "Cannot reconcile different event IDs"
    );
    let strip = |v: &Value| {
        let mut v = v.clone();
        if let Some(o) = v.as_object_mut() {
            o.remove("PreviousObservations");
            o.remove("ObservationConflict");
        }
        v
    };
    let a = strip(prior);
    let b = strip(next);
    if a == b {
        return Ok(prior.clone());
    }
    let same_identity = !text(prior, "AppId").is_empty()
        && !text(prior, "UserId").is_empty()
        && ["AppId", "UserId", "IsInteractive"]
            .iter()
            .all(|field| !prior[*field].is_null() && prior[*field] == next[*field]);
    let later = DateTime::parse_from_rfc3339(text(next, "CreatedDateTime"))?
        > DateTime::parse_from_rfc3339(text(prior, "CreatedDateTime"))?;
    let mut result = if same_identity && later {
        b.clone()
    } else {
        a.clone()
    };
    let mut history = Vec::new();
    for item in prior["PreviousObservations"]
        .as_array()
        .into_iter()
        .flatten()
        .chain(
            next["PreviousObservations"]
                .as_array()
                .into_iter()
                .flatten(),
        )
        .chain([&a, &b])
    {
        if item != &result && !history.contains(item) {
            history.push(item.clone());
        }
    }
    result["PreviousObservations"] = json!(history);
    if !same_identity || (!later && prior["CreatedDateTime"] == next["CreatedDateTime"]) {
        result["ObservationConflict"] =
            json!("Conflicting observation retained for review; earlier attribution preserved");
    } else if let Some(conflict) = prior.get("ObservationConflict") {
        result["ObservationConflict"] = conflict.clone();
    }
    Ok(result)
}

fn optional_identity(raw: &Value, field: &str, event: &str) -> Result<Value> {
    let Some(value) = raw.get(field).filter(|v| !v.is_null()) else {
        return Ok(Value::Null);
    };
    let text = value
        .as_str()
        .with_context(|| format!("Sign-in {event}: {field} must be a string or null"))?;
    if text.trim().is_empty() {
        return Ok(Value::Null);
    }
    let Ok(id) = Uuid::parse_str(text) else {
        return Ok(Value::Null);
    };
    Ok(if id.is_nil() {
        Value::Null
    } else {
        json!(id.to_string())
    })
}

// Graph occasionally reports Guid.Empty as the event ID. It cannot identify an
// event. Keep the reported value and use a deterministic observation key, never
// a fabricated directory GUID. Apply after hash verification as well so saved
// partitions from older workers remain resumable without rewriting their files.
fn normalize_event_key(event: &mut Value) -> Result<bool> {
    let reported = event.get("ReportedEventId").unwrap_or(&event["Id"]);
    let id = reported
        .as_str()
        .filter(|v| !v.trim().is_empty())
        .context("Missing or non-string sign-in event ID")?;
    if !Uuid::parse_str(id).is_ok_and(|v| v.is_nil()) {
        return Ok(false);
    }
    let reported = reported.clone();
    let evidence = json!([
        "sign-in-observation-v1",
        event["CreatedDateTime"],
        event.get("ReportedAppId").unwrap_or(&event["AppId"]),
        event.get("ReportedUserId").unwrap_or(&event["UserId"]),
        event["DisplayName"],
        event["UserPrincipalName"],
        event["ErrorCode"],
        event["IsInteractive"]
    ]);
    event["Id"] = json!(format!(
        "unidentified:{:x}",
        Sha256::digest(serde_json::to_vec(&evidence)?)
    ));
    event["ReportedEventId"] = reported;
    event["EventIdentityStatus"] = json!(
        "Reported all-zero event ID; content-derived internal key, source identity unavailable"
    );
    Ok(true)
}

// Coverage is the successfully accepted query interval, not the newest event's
// timestamp or the transaction commit time. Empty intervals are covered too.
// Trim the moving report boundary locally and fetch only an uncovered suffix.
fn accepted_prefix(
    events: Value,
    window_start: DateTime<Utc>,
    window_end: DateTime<Utc>,
    start: DateTime<Utc>,
    end: DateTime<Utc>,
) -> Result<(Vec<Value>, DateTime<Utc>)> {
    ensure!(
        window_start < window_end,
        "Invalid accepted activity coverage"
    );
    if window_start > start || window_end <= start {
        return Ok((Vec::new(), start));
    }
    let covered_end = window_end.min(end);
    let retained: Vec<Value> = serde_json::from_value(events)?;
    let mut values = Vec::new();
    for event in retained {
        let at = DateTime::parse_from_rfc3339(text(&event, "CreatedDateTime"))?;
        ensure!(
            at >= window_start && at < window_end,
            "Accepted sign-in outside its stored coverage"
        );
        if at >= start && at < covered_end {
            values.push(event);
        }
    }
    Ok((values, covered_end))
}

// Graph pagination may repeat an observation. Count the identical shaped event
// once, but never choose between conflicting payloads sharing an event key.
fn append_event(
    values: &mut Vec<Value>,
    ids: &mut BTreeMap<String, usize>,
    cached: &mut BTreeSet<String>,
    mut value: Value,
    day: &str,
) -> Result<&'static str> {
    let id = text(&value, "Id").to_owned();
    let from_cache = cached.remove(&id);
    if let Some(index) = ids.get(&id) {
        let prior = &values[*index];
        let mut observation = prior.clone();
        observation
            .as_object_mut()
            .context("Invalid sign-in observation")?
            .remove("PreviousObservations");
        if observation == value {
            return Ok("Repeated");
        }
        // Older partitions did not retain appDisplayName. Enrich an otherwise
        // identical cached event without recounting it or relaxing identity checks.
        let mut without_name = value.clone();
        without_name
            .as_object_mut()
            .unwrap()
            .remove("AppDisplayName");
        let name_enrichment = from_cache
            && !observation
                .as_object()
                .unwrap()
                .contains_key("AppDisplayName")
            && !text(&value, "AppDisplayName").is_empty()
            && observation == without_name;
        // A live suffix can contain a later revision of an accepted event (for
        // example an unfinished authentication now succeeding). Only replace
        // a cached observation, never resolve conflicting live pages by order.
        if name_enrichment
            || (from_cache
                && !text(prior, "AppId").is_empty()
                && !text(prior, "UserId").is_empty()
                && prior["AppId"] == value["AppId"]
                && prior["UserId"] == value["UserId"]
                && prior["IsInteractive"] == value["IsInteractive"]
                && prior["Date"] == value["Date"]
                && DateTime::parse_from_rfc3339(text(prior, "CreatedDateTime"))?
                    < DateTime::parse_from_rfc3339(text(&value, "CreatedDateTime"))?)
        {
            let mut history = prior
                .get("PreviousObservations")
                .and_then(Value::as_array)
                .cloned()
                .unwrap_or_default();
            history.push(observation);
            value["PreviousObservations"] = json!(history);
            values[*index] = value;
            return Ok("Refreshed");
        }
        ensure!(
            observation == value,
            "Conflicting sign-in event key {id} in UTC partition {day} (timestamps {} and {}); accepted evidence retained",
            text(prior, "CreatedDateTime"),
            text(&value, "CreatedDateTime")
        );
    }
    ids.insert(id, values.len());
    values.push(value);
    Ok("Added")
}

pub async fn prepare(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    tenant: &str,
    root: &Path,
    inputs: &Inputs,
) -> Result<BTreeMap<String, Value>> {
    let end: DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT created_at FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    let start = end - Duration::days(30);
    let coverage: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('Domains','[]'::jsonb,'WindowStart',window_start,'WindowEnd',window_end) FROM collection.activity_days WHERE tenant_id=$1 AND window_start IS NOT NULL"))
        .bind(tenant).fetch_all(pool).await?;
    let gaps = crate::defender::unavailable_gaps(start, &json!([]), &coverage)?;
    if !gaps.is_empty() {
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) SELECT $1,'access','Coverage gap',$2 WHERE NOT EXISTS(SELECT 1 FROM collection.events WHERE run_id=$1 AND source_id='access' AND stage='Coverage gap')"))
            .bind(run).bind(serde_json::to_string(&gaps)?).execute(pool).await?;
    }
    let mut day = start;
    let mut events = BTreeMap::new();
    let mut dates = Vec::new();
    let mut reused_days = 0usize;
    let mut queried_intervals = 0usize;
    let mut resumed_days = 0usize;
    while day < end {
        let finish = Utc
            .from_utc_datetime(
                &(day.date_naive() + Duration::days(1))
                    .and_hms_opt(0, 0, 0)
                    .unwrap(),
            )
            .min(end);
        let key = day.format("%Y-%m-%d").to_string();
        let path = root.join(format!("access-{key}.jsonl"));
        let staged:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='access' AND partition_key=$2")).bind(run).bind(&key).fetch_optional(pool).await?;
        let values: Vec<Value> = if let Some(hash) = staged {
            resumed_days += 1;
            let bytes = std::fs::read(&path)?;
            ensure!(
                format!("{:x}", Sha256::digest(&bytes)) == hash,
                "Activity day hash mismatch"
            );
            serde_json::from_slice(&bytes)?
        } else {
            let cached = sqlx::query(&crate::tenants::sql("SELECT events,window_start,window_end FROM collection.activity_days WHERE tenant_id=$1 AND day=$2"))
                .bind(tenant).bind(day.date_naive()).fetch_optional(pool).await?;
            let (mut values, fetch_start) = if let Some(row) = cached {
                accepted_prefix(
                    row.get("events"),
                    row.get("window_start"),
                    row.get("window_end"),
                    day,
                    finish,
                )?
            } else {
                (Vec::new(), day)
            };
            if fetch_start > day {
                reused_days += 1;
            }
            if fetch_start < finish {
                queried_intervals += 1;
                let message = format!("Reading uncovered interactive sign-in interval {} to {} (UTC day {key}); {} accepted events reused. No automatic two-day replay", fetch_start.to_rfc3339_opts(chrono::SecondsFormat::Micros,true), finish.to_rfc3339_opts(chrono::SecondsFormat::Micros,true), values.len());
                crate::delta::progress(pool, run, "access", "Hydrating", dates.len(), 31, &message)
                    .await?;
                if !dates.is_empty() {
                    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'access','Hydrating',$2)"))
                        .bind(run).bind(&message).execute(pool).await?;
                }
                let (query_start, query_end) = graph_bounds(fetch_start, finish);
                let query=format!("auditLogs/signIns?$filter=createdDateTime ge {} and createdDateTime lt {} and isInteractive eq true&$select=id,appId,appDisplayName,userId,userDisplayName,userPrincipalName,createdDateTime,status,isInteractive",query_start.to_rfc3339_opts(chrono::SecondsFormat::Secs,true),query_end.to_rfc3339_opts(chrono::SecondsFormat::Secs,true));
                let raw = read_day(pool, graph, run, &key, dates.len(), &query).await?;
                let mut ids = BTreeMap::new();
                for (index, value) in values.iter_mut().enumerate() {
                    normalize_event_key(value)?;
                    ensure!(
                        ids.insert(text(value, "Id").to_owned(), index).is_none(),
                        "Duplicate accepted sign-in event key in UTC partition {key}"
                    );
                }
                let mut repeated = 0usize;
                let mut refreshed = 0usize;
                let mut cached: BTreeSet<String> = ids.keys().cloned().collect();
                for r in raw {
                    let id = text(&r, "id");
                    ensure!(
                        !id.is_empty(),
                        "Missing or non-string sign-in event ID in date partition"
                    );
                    let at = DateTime::parse_from_rfc3339(text(&r, "createdDateTime"))?;
                    if !in_exact_interval(at.with_timezone(&Utc), fetch_start, finish)? {
                        continue;
                    }
                    let app_id = optional_identity(&r, "appId", id)?;
                    let user_id = optional_identity(&r, "userId", id)?;
                    let mut attribution = Vec::new();
                    if app_id.is_null() {
                        attribution.push("Application identifier is absent or is not a directory GUID; reported value retained");
                    }
                    if user_id.is_null() {
                        attribution.push("User identifier is absent or is not a directory GUID; reported value retained");
                    }
                    ensure!(
                        r["status"]["errorCode"].is_i64() && r["isInteractive"] == true,
                        "Sign-in outcome or interactive scope missing"
                    );
                    let mut value = json!({"Id":id,"AppId":app_id,"UserId":user_id,"ReportedAppId":r["appId"],"ReportedUserId":r["userId"],"AttributionIssues":attribution,"DisplayName":r["userDisplayName"],"UserPrincipalName":r["userPrincipalName"],"CreatedDateTime":at.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Micros,true),"Date":key,"ErrorCode":r["status"]["errorCode"],"Successful":r["status"]["errorCode"]==0,"IsInteractive":true});
                    if let Some(name) = r["appDisplayName"]
                        .as_str()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                    {
                        value["AppDisplayName"] = json!(name);
                    }
                    normalize_event_key(&mut value)?;
                    match append_event(&mut values, &mut ids, &mut cached, value, &key)? {
                        "Repeated" => repeated += 1,
                        "Refreshed" => refreshed += 1,
                        _ => {}
                    }
                }
                if repeated > 0 {
                    let message = format!("UTC day {key}: {repeated} identical repeated sign-in observations counted once; conflicting event keys still stop collection");
                    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'access','Hydrating',$2)"))
                        .bind(run).bind(message).execute(pool).await?;
                }
                if refreshed > 0 {
                    let message = format!("UTC day {key}: {refreshed} accepted sign-in observations updated from the live interval; prior observations retained for audit, each event counted once");
                    sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'access','Hydrating',$2)"))
                        .bind(run).bind(message).execute(pool).await?;
                }
            } else {
                crate::delta::progress(
                    pool,
                    run,
                    "access",
                    "Hydrating",
                    dates.len(),
                    31,
                    &format!("Reusing accepted sign-in coverage for UTC day {key}; no Graph read"),
                )
                .await?;
            }
            values.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
            let mut bytes = serde_json::to_vec(&values)?;
            bytes.push(b'\n');
            let mut file = std::fs::File::create(&path)?;
            file.write_all(&bytes)?;
            file.sync_all()?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,'access',$2,$3)")).bind(run).bind(&key).bind(format!("{:x}",Sha256::digest(&bytes))).execute(pool).await?;
            values
        };
        for mut v in values {
            normalize_event_key(&mut v)?;
            let id = text(&v, "Id").to_owned();
            if let Some(prior) = events.get(&id) {
                v = reconcile_event(prior, &v)?;
            }
            events.insert(id, v);
        }
        dates.push(key);
        day = finish;
    }
    crate::delta::progress(pool,run,"access","Hydrating",dates.len(),dates.len(),&format!("Activity window assembled: {reused_days} accepted UTC days reused, {resumed_days} staged days resumed, {queried_intervals} uncovered intervals fetched; accepted coverage advances only after commit")).await?;
    let mut by_app: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    for v in events.values() {
        by_app
            .entry(text(v, "AppId").to_lowercase())
            .or_default()
            .push(v);
    }
    let mut result = BTreeMap::new();
    for app in inputs.values("enterprise") {
        let sp = guid(app, "ServicePrincipalId")?;
        let appid = guid(app, "AppId")?;
        let rows = by_app.get(&appid).cloned().unwrap_or_default();
        let mut daily: BTreeMap<String, Value> = BTreeMap::new();
        let mut users: BTreeMap<(String, String), Value> = BTreeMap::new();
        let mut successful = BTreeSet::new();
        let mut last: Option<&Value> = None;
        for e in &rows {
            let date = text(e, "Date");
            let uid = text(e, "UserId");
            let d=daily.entry(date.to_owned()).or_insert(json!({"Date":date,"AppId":appid,"Count":0,"SuccessfulCount":0,"LastAccessedDateTime":""}));
            d["Count"] = json!(d["Count"].as_u64().unwrap() + 1);
            if e["Successful"] == true {
                d["SuccessfulCount"] = json!(d["SuccessfulCount"].as_u64().unwrap() + 1);
                if !uid.is_empty() {
                    successful.insert(uid.to_owned());
                }
            }
            if text(e, "CreatedDateTime") > text(d, "LastAccessedDateTime") {
                d["LastAccessedDateTime"] = e["CreatedDateTime"].clone();
                d["LastAccessedUserId"] = e["UserId"].clone();
                d["LastAccessedByDisplayName"] = e["DisplayName"].clone();
                d["LastAccessedByUserPrincipalName"] = e["UserPrincipalName"].clone();
            }
            if !uid.is_empty() {
                let u=users.entry((date.to_owned(),uid.to_owned())).or_insert(json!({"Date":date,"AppId":appid,"UserId":uid,"DisplayName":e["DisplayName"],"UserPrincipalName":e["UserPrincipalName"],"Count":0,"SuccessfulCount":0,"LastAccessedDateTime":""}));
                u["Count"] = json!(u["Count"].as_u64().unwrap() + 1);
                if e["Successful"] == true {
                    u["SuccessfulCount"] = json!(u["SuccessfulCount"].as_u64().unwrap() + 1);
                }
                if text(e, "CreatedDateTime") > text(u, "LastAccessedDateTime") {
                    u["LastAccessedDateTime"] = e["CreatedDateTime"].clone();
                }
            }
            if last.is_none_or(|v| text(e, "CreatedDateTime") > text(v, "CreatedDateTime")) {
                last = Some(e);
            }
        }
        let last = last.cloned().unwrap_or(Value::Null);
        result.insert(sp.clone(),json!({"ServicePrincipalId":sp,"AppId":appid,"DisplayName":app["DisplayName"],"AccountEnabled":app["AccountEnabled"],"ServicePrincipalType":app["ServicePrincipalType"],"ThirtyDayInteractiveSignInCount":rows.len(),"ThirtyDaySuccessfulSignInCount":rows.iter().filter(|e|e["Successful"]==true).count(),"ThirtyDayDistinctActiveUserCount":successful.len(),"ThirtyDayLastAccessedDateTime":last["CreatedDateTime"],"ThirtyDayLastAccessedUserId":last["UserId"],"ThirtyDayLastAccessedByDisplayName":last["DisplayName"],"ThirtyDayLastAccessedByUserPrincipalName":last["UserPrincipalName"],"ThirtyDaySignInCountSource":"Microsoft Graph interactive sign-in events; current accepted UTC window","DailyActivity":daily.into_values().collect::<Vec<_>>(),"UserActivity":users.into_values().collect::<Vec<_>>(),"BetaActivitySource":"Not part of this v1.0 sign-in collection"}));
    }
    Ok(result)
}

pub async fn publish_events(pool: &PgPool, run: Uuid, tenant: &str) -> Result<Value> {
    let end: DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT created_at FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    let rows=sqlx::query(&crate::tenants::sql("SELECT partition_key,sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='access' ORDER BY partition_key")).bind(run).fetch_all(pool).await?;
    ensure!(!rows.is_empty(), "Activity date partitions are missing");
    let root = crate::tenants::staging_root()?.join(run.to_string());
    // Only duplicate payloads are retained here; ordinary evidence stays in its
    // bounded day file. Derive from hash-verified staging on every resume.
    let mut seen = BTreeSet::new();
    let mut duplicate_ids = BTreeSet::new();
    for row in &rows {
        let day: String = row.get("partition_key");
        let bytes = std::fs::read(root.join(format!("access-{day}.jsonl")))?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == row.get::<String, _>("sha256"),
            "Activity staging hash mismatch"
        );
        for mut event in serde_json::from_slice::<Vec<Value>>(&bytes)? {
            normalize_event_key(&mut event)?;
            let id = text(&event, "Id").to_owned();
            if !seen.insert(id.clone()) {
                duplicate_ids.insert(id);
            }
        }
    }
    drop(seen);
    let mut reconciled: BTreeMap<String, Value> = BTreeMap::new();
    if !duplicate_ids.is_empty() {
        for row in &rows {
            let day: String = row.get("partition_key");
            let bytes = std::fs::read(root.join(format!("access-{day}.jsonl")))?;
            ensure!(
                format!("{:x}", Sha256::digest(&bytes)) == row.get::<String, _>("sha256"),
                "Activity staging hash mismatch"
            );
            for mut event in serde_json::from_slice::<Vec<Value>>(&bytes)? {
                normalize_event_key(&mut event)?;
                let id = text(&event, "Id").to_owned();
                if duplicate_ids.contains(&id) {
                    if let Some(prior) = reconciled.get(&id) {
                        event = reconcile_event(prior, &event)?;
                    }
                    reconciled.insert(id, event);
                }
            }
        }
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'access','Reconciled',$2)"))
            .bind(run).bind(format!("Reconciled {} repeated event IDs across date partitions; original observations retained",reconciled.len())).execute(pool).await?;
    }
    let mut ordinal = crate::collection_store::max_ordinal(pool, "access").await?;
    let receipts:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT publication_receipts FROM collection.batches WHERE run_id=$1 AND source_id='access'")).bind(run).fetch_one(pool).await?;
    let mut total = 0usize;
    let mut missing_app = 0usize;
    let mut missing_user = 0usize;
    let mut placeholder_ids = 0usize;
    let mut days = Vec::new();
    for row in rows {
        let day: String = row.get("partition_key");
        let date = chrono::NaiveDate::parse_from_str(&day, "%Y-%m-%d")?;
        let bytes = std::fs::read(root.join(format!("access-{day}.jsonl")))?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == row.get::<String, _>("sha256"),
            "Activity staging hash mismatch before commit"
        );
        let mut events: Vec<Value> = serde_json::from_slice(&bytes)?;
        for event in &mut events {
            placeholder_ids += usize::from(normalize_event_key(event)?);
        }
        events = events
            .into_iter()
            .filter_map(|event| match reconciled.get(text(&event, "Id")) {
                Some(winner) if text(winner, "Date") != day => None,
                Some(winner) => Some(winner.clone()),
                None => Some(event),
            })
            .collect();
        let mut day_ids = BTreeSet::new();
        events.retain(|event| day_ids.insert(text(event, "Id").to_owned()));
        total += events.len();
        missing_app += events
            .iter()
            .filter(|e| text(e, "AppId").is_empty())
            .count();
        missing_user += events
            .iter()
            .filter(|e| text(e, "UserId").is_empty())
            .count();
        let finish = Utc
            .from_utc_datetime(&(date + Duration::days(1)).and_hms_opt(0, 0, 0).unwrap())
            .min(end);
        let start = Utc
            .from_utc_datetime(&date.and_hms_opt(0, 0, 0).unwrap())
            .max(end - Duration::days(30));
        let receipt = format!("events:{day}");
        let hash: String = row.get("sha256");
        if let Some(accepted_hash) = receipts.get(&receipt) {
            ensure!(
                accepted_hash.as_str() == Some(&hash),
                "Published activity partition differs from staging"
            );
            days.push(day);
            continue;
        }
        let accepted=sqlx::query(&crate::tenants::sql("SELECT events,window_start,window_end FROM collection.activity_days WHERE tenant_id=$1 AND day=$2")).bind(tenant).bind(date).fetch_optional(pool).await?;
        let mut retained: BTreeMap<String, Value> = accepted
            .as_ref()
            .map(|r| {
                r.get::<Value, _>("events")
                    .as_array()
                    .cloned()
                    .unwrap_or_default()
                    .into_iter()
                    .map(|event| (text(&event, "Id").to_owned(), event))
                    .collect()
            })
            .unwrap_or_default();
        let mut changed = Vec::new();
        for event in &events {
            let id = text(event, "Id").to_owned();
            if retained.get(&id) != Some(event) {
                ordinal += 1;
                changed.push(crate::collection_store::row(
                    &id,
                    text(event, "AppId"),
                    ordinal,
                    event,
                ));
                retained.insert(id, event.clone());
            }
        }
        // Each bounded write is durable. Replaying after interruption is a no-op
        // by identity; coverage advances only after every write for the day saved.
        for chunk in changed.chunks(200) {
            let mut tx = pool.begin().await?;
            let saved =
                crate::collection_store::put(&mut tx, run, "access", "SignInEvents", tenant, chunk)
                    .await?;
            sqlx::query(&crate::tenants::sql(
                "UPDATE collection.runs SET message=$2,updated_at=now() WHERE id=$1",
            ))
            .bind(run)
            .bind(format!(
                "Saving sign-in events for {day}; {saved} new or revised records saved"
            ))
            .execute(&mut *tx)
            .await?;
            tx.commit().await?;
            crate::collector_watchdog::progress();
        }
        let mut tx = pool.begin().await?;
        let retained_start = accepted
            .as_ref()
            .and_then(|r| r.get::<Option<DateTime<Utc>>, _>("window_start"))
            .map_or(start, |old| old.min(start));
        let retained_end = accepted
            .as_ref()
            .map(|r| r.get::<DateTime<Utc>, _>("window_end"))
            .map_or(finish, |old| old.max(finish));
        if !changed.is_empty()
            || accepted
                .as_ref()
                .is_none_or(|r| r.get::<DateTime<Utc>, _>("window_end") < finish)
        {
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.activity_days(tenant_id,day,window_end,events,run_id,window_start) VALUES($1,$2,$3,$4,$5,$6) ON CONFLICT(tenant_id,day) DO UPDATE SET window_start=EXCLUDED.window_start,window_end=EXCLUDED.window_end,events=EXCLUDED.events,run_id=EXCLUDED.run_id")).bind(tenant).bind(date).bind(retained_end).bind(json!(retained.into_values().collect::<Vec<_>>())).bind(run).bind(retained_start).execute(&mut *tx).await?;
        }
        sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET status='Publishing',publication_receipts=publication_receipts || jsonb_build_object($2::text,$3::text) WHERE run_id=$1 AND source_id='access'")).bind(run).bind(&receipt).bind(&hash).execute(&mut *tx).await?;
        tx.commit().await?;
        crate::collector_watchdog::progress();
        days.push(day);
    }
    let mut warnings = Vec::new();
    if placeholder_ids > 0 {
        warnings.push(json!({"SourceId":"access","ObjectId":"SignInEvents:EventId","ObjectName":"Sign-in event identity","DependencySource":"event identity","DependencyObjectId":null,"Field":"Id","EventCount":placeholder_ids,"Reason":format!("{placeholder_ids} sign-in observations reported an all-zero event ID. Original ReportedEventId retained; deterministic content-derived internal keys keep distinct observations separate. Source event identity remains unavailable and cannot be repaired by directory refresh.")}));
    }
    for (field, count) in [("AppId", missing_app), ("UserId", missing_user)] {
        if count > 0 {
            warnings.push(json!({"SourceId":"access","ObjectId":format!("SignInEvents:{field}"),"ObjectName":"Sign-in event attribution","DependencySource":"event attribution","DependencyObjectId":null,"Field":field,"EventCount":count,"Reason":format!("{count} sign-in events have no usable directory GUID in {field}. Raw events and reported identifiers are retained; no identity is invented. Inspect the SignInEvents collection; missing or non-GUID event identifiers cannot be repaired by directory refresh alone.")}));
        }
    }
    Ok(
        json!({"ThirtyDayWindowStartUtc":end-Duration::days(30),"ThirtyDayWindowEndUtc":end,"ThirtyDaySignInCountStatus":"Complete","ThirtyDayInteractiveSignInEventCount":total,"CompletedPartitions":days,"WindowCoverage":"All requested UTC partitions read successfully; subject to upstream Graph retention","UserActivityAvailable":true,"UnattributedApplicationEventCount":missing_app,"MissingUserIdentityEventCount":missing_user,"PlaceholderEventIdCount":placeholder_ids,"EventIdentityStatus":if placeholder_ids==0 {"Complete"} else {"Partial; reported placeholder IDs retained with internal observation keys"},"AttributionWarnings":warnings}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    fn at(value: &str) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(value)
            .unwrap()
            .with_timezone(&Utc)
    }
    #[test]
    fn graph_whole_second_envelope_preserves_exact_half_open_coverage() {
        let start = at("2026-11-03T21:37:39.253585Z");
        let end = at("2026-11-03T23:59:59.800001Z");
        assert_eq!(
            graph_bounds(start, end),
            (at("2026-11-03T21:37:39Z"), at("2026-11-04T00:00:00Z"))
        );
        assert!(!in_exact_interval(at("2026-11-03T21:37:39Z"), start, end).unwrap());
        assert!(in_exact_interval(start, start, end).unwrap());
        assert!(in_exact_interval(at("2026-11-03T23:59:59.800000Z"), start, end).unwrap());
        assert!(!in_exact_interval(end, start, end).unwrap());
        assert!(in_exact_interval(at("2026-11-03T21:37:38Z"), start, end).is_err());
        assert!(in_exact_interval(at("2026-11-04T00:00:00Z"), start, end).is_err());
        let midnight = at("2026-11-04T00:00:00Z");
        assert_eq!(graph_bounds(start, midnight).1, midnight);
        assert_eq!(
            graph_bounds(midnight, midnight + Duration::seconds(1)),
            (midnight, midnight + Duration::seconds(1))
        );
    }
    #[test]
    fn cached_application_name_enrichment_does_not_recount_or_change_identity() {
        let event = json!({"Id":"event","AppId":"app","UserId":"user","CreatedDateTime":"2026-11-06T00:00:00Z"});
        let mut values = vec![event.clone()];
        let mut ids = BTreeMap::from([("event".into(), 0)]);
        let mut cached = BTreeSet::from(["event".into()]);
        let mut named = event.clone();
        named["AppDisplayName"] = json!("Recorded client");
        assert_eq!(
            append_event(
                &mut values,
                &mut ids,
                &mut cached,
                named.clone(),
                "2026-11-06"
            )
            .unwrap(),
            "Refreshed"
        );
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["PreviousObservations"][0], event);
        assert_eq!(
            append_event(
                &mut values,
                &mut ids,
                &mut cached,
                named.clone(),
                "2026-11-06"
            )
            .unwrap(),
            "Repeated"
        );
        named["UserId"] = json!("other");
        assert!(append_event(&mut values, &mut ids, &mut cached, named, "2026-11-06").is_err());
    }
    #[test]
    fn replay_and_cached_revision_preserve_identity_and_audit() {
        let event = json!({"Id":"event-1","CreatedDateTime":"2026-10-12T23:42:39.000000Z","Date":"2026-10-12","AppId":"app","UserId":"user","ErrorCode":50203,"Successful":false,"IsInteractive":true});
        let mut values = Vec::new();
        let mut ids = BTreeMap::new();
        let mut cached = BTreeSet::new();
        assert_eq!(
            append_event(
                &mut values,
                &mut ids,
                &mut cached,
                event.clone(),
                "2026-10-12"
            )
            .unwrap(),
            "Added"
        );
        assert_eq!(
            append_event(
                &mut values,
                &mut ids,
                &mut cached,
                event.clone(),
                "2026-10-12"
            )
            .unwrap(),
            "Repeated"
        );
        for field in ["UserId", "AppId", "CreatedDateTime"] {
            let mut conflict = event.clone();
            conflict[field] = json!("different");
            assert!(
                append_event(&mut values, &mut ids, &mut cached, conflict, "2026-10-12").is_err()
            );
        }
        let mut revised = event.clone();
        revised["CreatedDateTime"] = json!("2026-10-12T23:44:46.000000Z");
        revised["ErrorCode"] = json!(0);
        revised["Successful"] = json!(true);
        assert!(append_event(
            &mut values,
            &mut ids,
            &mut cached,
            revised.clone(),
            "2026-10-12"
        )
        .is_err());
        cached.insert("event-1".into());
        let mut wrong_user = revised.clone();
        wrong_user["UserId"] = json!("different");
        assert!(
            append_event(&mut values, &mut ids, &mut cached, wrong_user, "2026-10-12").is_err()
        );
        cached.insert("event-1".into());
        assert_eq!(
            append_event(
                &mut values,
                &mut ids,
                &mut cached,
                revised.clone(),
                "2026-10-12"
            )
            .unwrap(),
            "Refreshed"
        );
        assert_eq!(values.len(), 1);
        assert_eq!(values[0]["PreviousObservations"], json!([event]));
        assert_eq!(
            append_event(&mut values, &mut ids, &mut cached, revised, "2026-10-12").unwrap(),
            "Repeated"
        );
        assert_eq!(
            values[0]["PreviousObservations"].as_array().unwrap().len(),
            1
        );
    }
    #[test]
    fn accepted_coverage_trims_report_boundary_without_rereading_graph() {
        let values = json!([
            {"Id":"expired","CreatedDateTime":"2026-09-08T01:30:00Z"},
            {"Id":"retained","CreatedDateTime":"2026-09-08T18:00:00Z"}
        ]);
        let (rows, next) = accepted_prefix(
            values,
            at("2026-09-08T01:27:00Z"),
            at("2026-09-09T00:00:00Z"),
            at("2026-09-08T17:45:00Z"),
            at("2026-09-09T00:00:00Z"),
        )
        .unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["Id"], "retained");
        assert_eq!(next, at("2026-09-09T00:00:00Z"));
    }
    #[test]
    fn accepted_empty_and_recent_intervals_advance_by_coverage_not_event_time() {
        let start = at("2026-10-08T00:00:00Z");
        let watermark = at("2026-10-08T01:27:00Z");
        let end = at("2026-10-08T17:45:00Z");
        let (rows, next) = accepted_prefix(json!([]), start, watermark, start, end).unwrap();
        assert!(rows.is_empty());
        assert_eq!(next, watermark);
        let (_, next) = accepted_prefix(json!([]), start, end, start, watermark).unwrap();
        assert_eq!(next, watermark);
    }
    #[test]
    fn missing_prefix_is_not_claimed_as_covered_and_bad_cache_fails() {
        let start = at("2026-10-08T00:00:00Z");
        let middle = at("2026-10-08T01:27:00Z");
        let end = at("2026-10-08T17:45:00Z");
        assert_eq!(
            accepted_prefix(json!([]), middle, end, start, end)
                .unwrap()
                .1,
            start
        );
        assert!(accepted_prefix(json!([]), end, start, start, end).is_err());
        assert!(accepted_prefix(
            json!([{"CreatedDateTime":"2026-10-09T00:00:00Z"}]),
            start,
            end,
            start,
            end
        )
        .is_err());
    }
    #[test]
    fn zero_event_ids_get_stable_observation_keys_without_replacing_reported_identity() {
        let mut first = json!({"Id":Uuid::nil().to_string(),"CreatedDateTime":"2026-09-16T17:35:33.000000Z","AppId":"app","UserId":"user","ErrorCode":0,"IsInteractive":true});
        let mut second = first.clone();
        second["CreatedDateTime"] = json!("2026-10-01T15:14:23.000000Z");
        assert!(normalize_event_key(&mut first).unwrap());
        assert!(normalize_event_key(&mut second).unwrap());
        assert_ne!(first["Id"], second["Id"]);
        assert_eq!(first["ReportedEventId"], Uuid::nil().to_string());
        let before = first.clone();
        normalize_event_key(&mut first).unwrap();
        assert_eq!(first, before);
        let mut valid = json!({"Id":"reported-event"});
        let before = valid.clone();
        assert!(!normalize_event_key(&mut valid).unwrap());
        assert_eq!(valid, before);
        for id in [Value::Null, json!(""), json!(42), json!([])] {
            assert!(normalize_event_key(&mut json!({"Id":id})).is_err());
        }
    }
    #[test]
    fn reported_event_identifiers_need_not_be_directory_guids() {
        for raw in [
            json!({}),
            json!({"appId":null}),
            json!({"appId":"https://example.test/reporting/application"}),
            json!({"appId":"external-application"}),
            json!({"appId":""}),
            json!({"appId":"00000000-0000-0000-0000-000000000000"}),
        ] {
            assert!(optional_identity(&raw, "appId", "event-1")
                .unwrap()
                .is_null());
        }
        assert_eq!(
            optional_identity(
                &json!({"appId":"AAAAAAAA-AAAA-4AAA-8AAA-AAAAAAAAAAAA"}),
                "appId",
                "event-1"
            )
            .unwrap(),
            "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa"
        );
        for raw in [json!({"appId":42}), json!({"appId":{}})] {
            assert!(optional_identity(&raw, "appId", "event-1")
                .unwrap_err()
                .to_string()
                .contains("event-1"));
        }
    }
}
#[test]
fn cross_midnight_revision_counts_once_and_preserves_observations() {
    let first = json!({"Id":"event","Date":"2026-11-30","CreatedDateTime":"2026-11-30T23:59:58Z","AppId":"app","UserId":"user","IsInteractive":true,"Successful":false});
    let next = json!({"Id":"event","Date":"2026-12-01","CreatedDateTime":"2026-12-01T00:00:02Z","AppId":"app","UserId":"user","IsInteractive":true,"Successful":true});
    let merged = reconcile_event(&first, &next).unwrap();
    assert_eq!(merged["Date"], "2026-12-01");
    assert_eq!(merged["PreviousObservations"], json!([first]));
    assert_eq!(reconcile_event(&merged, &next).unwrap(), merged);
    let mut conflict = next.clone();
    conflict["UserId"] = json!("other");
    let flagged = reconcile_event(&merged, &conflict).unwrap();
    assert_eq!(flagged["UserId"], "user");
    assert!(flagged["ObservationConflict"].is_string());
    assert!(flagged["PreviousObservations"]
        .as_array()
        .unwrap()
        .contains(&conflict));
}

#[cfg(test)]
#[path = "collection_activity_recovery_tests.rs"]
mod recovery_tests;
