//! Registered job commands. Collection policy lives here, outside the scheduler.
use crate::job_scheduler::{Command, Configuration, Job};
use anyhow::{bail, ensure, Result};
use chrono::NaiveDate;
use serde::Deserialize;
use sqlx::PgPool;
use std::collections::BTreeSet;
use uuid::Uuid;

pub enum Outcome {
    Accepted,
    Waiting(String),
    Skipped(String),
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CollectorArgs {
    pub sources: Vec<String>,
    pub depends_on: Vec<String>,
    pub overlap_jobs: Vec<String>,
    #[serde(default)]
    pub include_enabled_jamf: bool,
    #[serde(default)]
    pub wait_for_legacy_endpoint: bool,
    #[serde(default)]
    pub windows: std::collections::BTreeMap<String, crate::collector_window::QueryWindow>,
    #[serde(default)]
    pub m365_periods: Option<Vec<String>>,
}
fn arguments(command: &Command) -> Result<CollectorArgs> {
    ensure!(
        command.name == "collector.run",
        "Unknown registered command: {}",
        command.name
    );
    Ok(serde_json::from_value(command.arguments.clone())?)
}
pub fn validate(job: &Job, config: &Configuration) -> Result<()> {
    #[cfg(test)]
    if job.command.name == "fixture.record" {
        return Ok(());
    }
    let args = arguments(&job.command)?;
    for (source, window) in &args.windows {
        ensure!(
            args.sources.contains(source),
            "Window override requires the requested source: {source}"
        );
        window.validate_for(source)?;
    }
    if let Some(periods) = &args.m365_periods {
        ensure!(
            args.sources.iter().any(|s| s == "m365"),
            "M365 periods require the m365 source"
        );
        crate::m365_snapshots::requested_periods(Some(periods))?;
    }
    ensure!(
        !args.sources.is_empty() && args.sources.len() <= 50,
        "collector.run requires 1–50 sources"
    );
    let mut seen = BTreeSet::new();
    for source in &args.sources {
        ensure!(
            crate::sources::collector_source(source) && crate::delta::source_available(source),
            "Unsupported collector source: {source}"
        );
        ensure!(seen.insert(source), "Duplicate collector source: {source}");
    }
    ensure!(
        args.depends_on.len() <= 100 && args.overlap_jobs.len() <= 100,
        "Too many collector job references"
    );
    for id in args.depends_on.iter().chain(&args.overlap_jobs) {
        let target = config.jobs.iter().find(|j| &j.id == id);
        ensure!(
            target.is_some_and(|j| j.command.name == "collector.run"),
            "Collector job reference does not exist: {id}"
        );
        ensure!(
            target.is_some_and(|j| j.schedule.timezone == job.schedule.timezone),
            "Collector job references must share a timezone: {id}"
        );
    }
    // Dependencies are a collector execution concern, not scheduler semantics.
    let mut pending = args.depends_on;
    let mut visited = BTreeSet::new();
    while let Some(id) = pending.pop() {
        ensure!(
            id != job.id,
            "Collector dependency cycle involving {}",
            job.id
        );
        if visited.insert(id.clone()) {
            let target = config
                .jobs
                .iter()
                .find(|j| j.id == id)
                .ok_or_else(|| anyhow::anyhow!("Unknown dependency: {id}"))?;
            pending.extend(arguments(&target.command)?.depends_on);
        }
    }
    Ok(())
}
pub async fn accepted(pool: &PgPool, command: &Command, id: Uuid) -> Result<bool> {
    match command.name.as_str() {
        #[cfg(test)]
        "fixture.record" => Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM audit WHERE entity_type='scheduler-fixture' AND entity_id=$1)"))
            .bind(id.to_string()).fetch_one(pool).await?),
        "collector.run" => Ok(sqlx::query_scalar(&crate::tenants::sql(
            "SELECT EXISTS(SELECT 1 FROM collection.runs WHERE id=$1)",
        ))
        .bind(id)
        .fetch_one(pool)
        .await?),
        _ => bail!("Unknown registered command: {}", command.name),
    }
}
pub async fn execute(pool: &PgPool, job: &Job, day: NaiveDate, id: Uuid) -> Result<Outcome> {
    #[cfg(test)]
    if job.command.name == "fixture.record" {
        sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('scheduler-fixture',$1,'fixture','Record opaque arguments',$2)"))
            .bind(id.to_string()).bind(&job.command.arguments).execute(pool).await?;
        return Ok(Outcome::Accepted);
    }
    let args = arguments(&job.command)?;
    let skipped: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.nightly_slots WHERE day=$1 AND scenario=ANY($2) AND state='Skipped')"))
        .bind(day).bind(&args.depends_on).fetch_one(pool).await?;
    if skipped {
        return Ok(Outcome::Skipped("Prerequisite schedule was skipped; the next daily chain will collect the remaining delta".into()));
    }
    let mut pending = Vec::new();
    for parent in &args.depends_on {
        if !crate::nightly_collection::parent_ready(pool, day, parent).await? {
            pending.push(parent.as_str());
        }
    }
    if !pending.is_empty() {
        return Ok(Outcome::Waiting(format!(
            "Waiting for successful {} collection and follow-ups",
            pending.join(", ")
        )));
    }
    if crate::nightly_collection::overlaps(pool, &args, day).await? {
        return Ok(Outcome::Waiting(
            "Waiting for the active collection or recovery of the failed owning run".into(),
        ));
    }
    let mut sources = args.sources;
    if args.include_enabled_jamf
        && crate::jamf_service::enabled(pool).await?
        && !sources.iter().any(|s| s == crate::jamf::SOURCE)
    {
        sources.push(crate::jamf::SOURCE.into());
    }
    let actor = format!(
        "Scheduled {} · {day} · {}",
        job.label, job.schedule.timezone
    );
    crate::delta::enqueue_configured(
        pool,
        &sources,
        &actor,
        id,
        args.m365_periods.as_deref(),
        &args.windows,
    )
    .await?;
    Ok(Outcome::Accepted)
}
