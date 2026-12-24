//! Durable daily jobs. Commands own domain validation, readiness and execution.
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, NaiveTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool, Row};
use std::collections::BTreeSet;
use uuid::Uuid;

pub const LOCK: &str = "collection:DSUS:nightly:dispatcher";
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub schema_version: u32,
    pub enabled: bool,
    pub jobs: Vec<Job>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Job {
    pub id: String,
    pub label: String,
    pub enabled: bool,
    pub command: Command,
    pub schedule: Schedule,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Command {
    pub name: String,
    pub arguments: Value,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Schedule {
    pub timezone: String,
    pub at: String,
    pub delay_minutes: i32,
    pub catch_up_until: String,
    pub deadline: String,
    pub deadline_day_offset: i32,
}
pub fn defaults() -> Configuration {
    serde_json::from_str(include_str!("../config/scheduler.json")).expect("bundled scheduler JSON")
}
pub fn deployment_enabled() -> bool {
    std::env::var("NIGHTLY_COLLECTION_ENABLED").is_ok_and(|v| v == "true")
}
fn minutes(value: &str) -> Result<i32> {
    use chrono::Timelike;
    let time = NaiveTime::parse_from_str(value, "%H:%M").context("Use HH:MM local times")?;
    ensure!(
        time.format("%H:%M").to_string() == value,
        "Use HH:MM local times"
    );
    Ok((time.hour() * 60 + time.minute()) as i32)
}
pub async fn validate(pool: &PgPool, config: &Configuration) -> Result<()> {
    ensure!(
        config.schema_version == 1,
        "Unsupported scheduler schema version"
    );
    ensure!(
        config.jobs.len() <= 100,
        "At most 100 scheduled jobs are supported"
    );
    let mut ids = BTreeSet::new();
    for job in &config.jobs {
        ensure!(
            !job.id.is_empty()
                && job.id.len() <= 64
                && job.id.bytes().all(|b| b.is_ascii_lowercase()
                    || b.is_ascii_digit()
                    || b == b'_'
                    || b == b'-'),
            "Job IDs must use lowercase letters, digits, underscores or hyphens"
        );
        ensure!(ids.insert(&job.id), "Duplicate job ID: {}", job.id);
        ensure!(
            !job.label.trim().is_empty() && job.label.len() <= 120,
            "Job label must contain 1–120 characters"
        );
        let s = &job.schedule;
        let start = minutes(&s.at)?;
        let end = minutes(&s.catch_up_until)?;
        let deadline = minutes(&s.deadline)?;
        ensure!(
            (0..=1).contains(&s.deadline_day_offset) && (0..=720).contains(&s.delay_minutes),
            "Invalid deadline day offset or delay"
        );
        ensure!(
            end > start && start + s.delay_minutes < end,
            "Start and delay must precede the same-day catch-up cutoff"
        );
        ensure!(
            deadline + s.deadline_day_offset * 1440 >= end,
            "Deadline must not precede the catch-up cutoff"
        );
        let known: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM pg_timezone_names WHERE name=$1)",
        ))
        .bind(&s.timezone)
        .fetch_one(pool)
        .await?;
        ensure!(known, "Unknown IANA timezone: {}", s.timezone);
        crate::scheduler_commands::validate(job, config)?;
    }
    Ok(())
}
/// First deployment snapshots old reservations before any Administrator edits.
/// The existing ledger and advisory lock are the cutover boundary.
pub async fn initialize(connection: &mut PgConnection) -> Result<()> {
    let defaults = defaults();
    sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_settings SET configuration=$1,version=1,updated_at=now(),updated_by='Scheduler JSON migration' WHERE id AND configuration IS NULL"))
        .bind(json!(defaults)).execute(&mut *connection).await?;
    for job in defaults.jobs {
        sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_slots SET definition=$2,configuration_version=1 WHERE scenario=$1 AND definition IS NULL"))
            .bind(&job.id).bind(json!(job)).execute(&mut *connection).await?;
    }
    Ok(())
}
pub async fn current(connection: &mut PgConnection) -> Result<Value, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('configuration',configuration,'version',version,'updated_at',updated_at,'updated_by',updated_by,'checked_at',checked_at,'deployment_enabled',deployment_enabled) FROM collection.nightly_settings WHERE id"))
        .fetch_one(connection).await
}
pub async fn reconcile(pool: &PgPool) -> Result<()> {
    ensure!(
        crate::tenants::current().is_none(),
        "Scheduler belongs to DSUS"
    );
    let now = sqlx::query_scalar(&crate::tenants::sql("SELECT now()"))
        .fetch_one(pool)
        .await?;
    tick(pool, now, deployment_enabled()).await
}
pub async fn tick(pool: &PgPool, now: DateTime<Utc>, deployment_allowed: bool) -> Result<()> {
    ensure!(
        crate::tenants::current().is_none(),
        "Scheduler belongs to DSUS"
    );
    let mut guard = pool.begin().await?;
    let locked: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(LOCK)
    .fetch_one(&mut *guard)
    .await?;
    if !locked {
        return Ok(());
    }
    initialize(&mut *pool.acquire().await?).await?;
    let saved = current(&mut *pool.acquire().await?).await?;
    let config: Configuration = serde_json::from_value(saved["configuration"].clone())?;
    let enabled = deployment_allowed && config.enabled;
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.nightly_settings SET enabled=$1,checked_at=$2,deployment_enabled=$3 WHERE id",
    ))
    .bind(enabled)
    .bind(now)
    .bind(deployment_allowed)
    .execute(pool)
    .await?;
    // Hold the shared dispatcher/save lock while commands use their own atomic
    // queue transactions. Reservations must be visible to those connections.
    if enabled {
        for job in config.jobs.iter().filter(|j| j.enabled) {
            let s = &job.schedule;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.nightly_slots(day,scenario,run_id,not_before,expires_at,definition,configuration_version)
                SELECT local::date,$2,$3,((local::date+$5::text::time) AT TIME ZONE $4)+make_interval(mins=>$6),
                  ((local::date+$9::int+$8::text::time) AT TIME ZONE $4),$10,$11
                FROM (SELECT $1::timestamptz AT TIME ZONE $4 AS local) t
                WHERE local::time >= $5::text::time AND local::time < $7::text::time
                ON CONFLICT(day,scenario) DO NOTHING"))
                .bind(now).bind(&job.id).bind(Uuid::new_v4()).bind(&s.timezone).bind(&s.at)
                .bind(s.delay_minutes).bind(&s.catch_up_until).bind(&s.deadline).bind(s.deadline_day_offset)
                .bind(json!(job)).bind(saved["version"].as_i64().unwrap_or(1)).execute(pool).await?;
        }
    }
    if enabled {
        let slots = sqlx::query(&crate::tenants::sql("SELECT *,day<($1::timestamptz AT TIME ZONE coalesce(definition->'schedule'->>'timezone','America/Chicago'))::date AS superseded FROM collection.nightly_slots WHERE state='Waiting' AND (retry_after IS NULL OR retry_after<=$1) ORDER BY coalesce(retry_after,not_before),not_before,scenario LIMIT 100"))
            .bind(now).fetch_all(pool).await?;
        for slot in slots {
            let id: Uuid = slot.get("run_id");
            let job: Job = serde_json::from_value(slot.get("definition"))?;
            // Recover an accepted command before expiry or pause checks.
            let result = if crate::scheduler_commands::accepted(pool, &job.command, id).await? {
                crate::scheduler_commands::Outcome::Accepted
            } else if slot.get::<bool, _>("superseded")
                || slot.get::<DateTime<Utc>, _>("expires_at") <= now
            {
                crate::scheduler_commands::Outcome::Skipped(
                    "Occurrence expired or superseded by the next daily schedule".into(),
                )
            } else if !config.jobs.iter().any(|j| j.id == job.id && j.enabled) {
                crate::scheduler_commands::Outcome::Waiting(
                    "Job disabled or removed; reservation paused".into(),
                )
            } else if slot.get::<DateTime<Utc>, _>("not_before") > now {
                continue;
            } else {
                match crate::scheduler_commands::execute(pool, &job, slot.get("day"), id).await {
                    Ok(outcome) => outcome,
                    Err(error) => {
                        sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_slots SET message=$2,retry_after=$3::timestamptz+interval '15 minutes' WHERE run_id=$1 AND state='Waiting'"))
                            .bind(id).bind(format!("Could not queue {}: {error:#}",job.label)).bind(now).execute(pool).await?;
                        continue;
                    }
                }
            };
            use crate::scheduler_commands::Outcome;
            let (state, message) = match result {
                Outcome::Accepted => ("Queued", None),
                Outcome::Waiting(message) => ("Waiting", Some(message)),
                Outcome::Skipped(message) => ("Skipped", Some(message)),
            };
            sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_slots SET state=$2,message=$3,retry_after=CASE WHEN $2='Waiting' THEN $4 ELSE NULL END WHERE run_id=$1 AND state='Waiting'"))
                .bind(id).bind(state).bind(message).bind(now).execute(pool).await?;
        }
    }
    guard.commit().await?;
    Ok(())
}

pub async fn preview(pool: &PgPool, config: &Configuration) -> Result<Value> {
    validate(pool, config).await?;
    let mut jobs = Vec::new();
    for job in &config.jobs {
        let s = &job.schedule;
        let next: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('not_before',((local::date+CASE WHEN local::time >= $3::text::time THEN 1 ELSE 0 END+$2::text::time) AT TIME ZONE $1)+make_interval(mins=>$4),'catch_up_until',(local::date+CASE WHEN local::time >= $3::text::time THEN 1 ELSE 0 END+$3::text::time) AT TIME ZONE $1) FROM (SELECT now() AT TIME ZONE $1 AS local) t"))
            .bind(&s.timezone).bind(&s.at).bind(&s.catch_up_until).bind(s.delay_minutes).fetch_one(pool).await?;
        jobs.push(json!({"id":job.id,"enabled":job.enabled,"next_window":next}));
    }
    Ok(
        json!({"jobs":jobs,"note":"Daily windows. Already reserved occurrences retain their definition and ID. Disabling or removing a job pauses unqueued reservations; accepted collector runs continue. Times use an IANA timezone with elapsed-minute delays after the daily anchor."}),
    )
}
