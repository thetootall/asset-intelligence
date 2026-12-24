//! Daily DSUS collection scenarios, dispatched by the existing collection service.
//! Durable reservations survive restarts; source claims still own worker admission.
use anyhow::Result;
#[cfg(test)]
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;
#[cfg(test)]
use uuid::Uuid;

#[cfg(test)]
#[path = "nightly_collection_tests.rs"]
mod tests;

#[cfg(test)]
pub struct Scenario {
    pub id: &'static str,
    pub label: &'static str,
    pub hour: i32,
    pub parents: &'static [&'static str],
    pub sources: &'static [&'static str],
}
#[cfg(test)]
pub const SCENARIOS: &[Scenario] = &[
    Scenario {
        id: "entra",
        label: "Entra",
        hour: 1,
        parents: &[],
        sources: &["users", "groups", "access", "entra_soa", "exchange_soa"],
    },
    Scenario {
        id: "identity",
        label: "Identity",
        hour: 1,
        parents: &["entra"],
        sources: &["defender_identity_logons", "defender_identity_queries"],
    },
    Scenario {
        id: "apps",
        label: "Apps",
        hour: 2,
        parents: &["entra"],
        sources: &[
            "enterprise",
            "assignments",
            "provisioning",
            "packages",
            "governance",
            "defender_cloud_apps",
        ],
    },
    Scenario {
        id: "m365",
        label: "M365",
        hour: 3,
        parents: &["entra"],
        sources: &["m365"],
    },
    Scenario {
        id: "devices",
        label: "Devices",
        hour: 1,
        parents: &["entra", "apps"],
        sources: &[
            "entra_devices",
            "intune_devices",
            "defender_devices",
            "defender_peripherals",
        ],
    },
    Scenario {
        id: "jira",
        label: "Jira",
        hour: 2,
        parents: &["apps"],
        sources: &["svr", "sdhc_guests"],
    },
    Scenario {
        id: "binary",
        label: "Binary execution evidence",
        hour: 3,
        parents: &["devices", "jira", "m365"],
        sources: &["defender_software_evidence"],
    },
    Scenario {
        id: "endpoint",
        label: "Defender for Endpoint",
        hour: 3,
        parents: &["binary"],
        sources: &["defender_endpoint"],
    },
];

pub async fn reconcile(pool: &PgPool) -> Result<()> {
    crate::job_scheduler::reconcile(pool).await
}
#[cfg(test)]
async fn dispatch(pool: &PgPool, now: DateTime<Utc>) -> Result<()> {
    crate::job_scheduler::tick(pool, now, true).await
}
#[cfg(test)]
async fn reserve(pool: &PgPool, now: DateTime<Utc>) -> Result<()> {
    dispatch(pool, now).await
}

pub(crate) async fn parent_ready(
    pool: &PgPool,
    day: chrono::NaiveDate,
    parent: &str,
) -> Result<bool> {
    // Entra's authority follow-ups are part of the prerequisite, not just its
    // primary run. Endpoint is a separate final lane; legacy Apps follow-ups
    // remain visible and resumable, but are not prerequisites of Jira/Devices.
    Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.nightly_slots s
      JOIN collection.runs r ON r.id=s.run_id WHERE s.day=$1 AND s.scenario=$2 AND s.state<>'Skipped' AND r.status='Succeeded'
      AND NOT EXISTS(SELECT 1 FROM collection.enhancements e LEFT JOIN collection.runs c ON c.id=e.child_run
        WHERE e.parent_run=r.id AND NOT ($2='apps' AND e.source_id='defender_endpoint')
        AND c.status IS DISTINCT FROM 'Succeeded'))"))
        .bind(day).bind(parent).fetch_one(pool).await?)
}

pub(crate) async fn overlaps(
    pool: &PgPool,
    args: &crate::scheduler_commands::CollectorArgs,
    day: chrono::NaiveDate,
) -> Result<bool> {
    let mut sources = args.sources.clone();
    if args.include_enabled_jamf && crate::jamf_service::enabled(pool).await? {
        sources.push(crate::jamf::SOURCE.into());
    }
    Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.source_claims c JOIN collection.runs r ON r.id=c.run_id WHERE c.source_id=ANY($1) AND r.status='Failed') OR EXISTS(SELECT 1 FROM collection.runs WHERE status IN ('Queued','Running') AND requested_sources ?| $1)
      OR EXISTS(SELECT 1 FROM collection.nightly_slots s JOIN collection.runs r ON r.id=s.run_id
        WHERE s.day<$2 AND s.scenario=ANY($3) AND (r.status IN ('Queued','Running') OR EXISTS(
          SELECT 1 FROM collection.enhancements e LEFT JOIN collection.runs c ON c.id=e.child_run
          WHERE e.parent_run=r.id AND ($4 OR e.source_id<>'defender_endpoint')
          AND (c.status IN ('Queued','Running') OR (c.id IS NULL AND r.status='Succeeded')))))"))
        .bind(sources).bind(day).bind(&args.overlap_jobs).bind(args.wait_for_legacy_endpoint).fetch_one(pool).await?)
}

#[cfg(test)]
async fn overlap(pool: &PgPool, scenario: &Scenario, day: chrono::NaiveDate) -> Result<bool> {
    let job = crate::job_scheduler::defaults()
        .jobs
        .into_iter()
        .find(|j| j.id == scenario.id)
        .unwrap();
    let args = serde_json::from_value(job.command.arguments)?;
    overlaps(pool, &args, day).await
}

pub async fn status(pool: &PgPool) -> Result<Value, sqlx::Error> {
    if crate::tenants::current().is_some() {
        return Ok(Value::Null);
    }
    let settings: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(s) FROM collection.nightly_settings s WHERE id",
    ))
    .fetch_one(pool)
    .await?;
    let slots: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(s)||jsonb_build_object(
        'status',CASE WHEN r.status='Cancelled' THEN 'Cancelled' WHEN s.state='Skipped' THEN 'Skipped' WHEN r.status='Succeeded' AND f.failed THEN 'Failed' WHEN r.status='Succeeded' AND f.unfinished>0 THEN 'Running' ELSE coalesce(r.status,s.state) END,
        'run_id',r.id,'created_at',r.created_at,
        'completed_at',CASE WHEN r.status='Succeeded' AND f.unfinished>0 AND NOT coalesce(f.failed,false) THEN NULL ELSE greatest(r.completed_at,f.completed_at) END,
        'updated_at',r.updated_at,'message',coalesce(s.message,r.message),'changes',
        (SELECT coalesce(jsonb_object_agg(t.change_type,t.total),'{}'::jsonb) FROM
          (SELECT change_type,sum(count) AS total FROM collection.change_counts WHERE run_id=r.id OR run_id IN
            (SELECT child_run FROM collection.enhancements WHERE parent_run=r.id) GROUP BY change_type) t))
      FROM collection.nightly_slots s LEFT JOIN collection.runs r ON r.id=s.run_id
      LEFT JOIN LATERAL (SELECT bool_or(c.status='Failed') AS failed,
        count(*) FILTER(WHERE c.status IS DISTINCT FROM 'Succeeded') AS unfinished,max(c.completed_at) AS completed_at
        FROM collection.enhancements e LEFT JOIN collection.runs c ON c.id=e.child_run WHERE e.parent_run=r.id) f ON true
      WHERE s.day=(SELECT max(day) FROM collection.nightly_slots) ORDER BY s.not_before,s.scenario",
    ))
    .fetch_all(pool)
    .await?;
    let config: crate::job_scheduler::Configuration = if settings["configuration"].is_null() {
        crate::job_scheduler::defaults()
    } else {
        serde_json::from_value(settings["configuration"].clone())
            .map_err(|e| sqlx::Error::Protocol(e.to_string()))?
    };
    Ok(
        json!({"enabled":settings["enabled"],"checked_at":settings["checked_at"],"timezone":"America/Chicago",
      "scenarios":config.jobs.iter().map(|j|json!({"id":j.id,"label":j.label,"hour":j.schedule.at[..2].parse::<i32>().unwrap_or(0)+j.schedule.delay_minutes/60,"timezone":j.schedule.timezone,"schedule":j.schedule,"parent":j.command.arguments["depends_on"].get(0),"parents":j.command.arguments["depends_on"],"sources":j.command.arguments["sources"]})).collect::<Vec<_>>(),"slots":slots}),
    )
}
