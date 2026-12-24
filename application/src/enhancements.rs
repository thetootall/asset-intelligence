//! Durable follow-up requests. Only the service launches jobs; workers never do.
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

pub const SCHEMA: &str = "CREATE TABLE collection.enhancements (
 parent_run uuid NOT NULL REFERENCES collection.runs(id),
 source_id text NOT NULL CHECK(source_id IN ('entra_soa','exchange_soa','defender_endpoint')),
 child_run uuid UNIQUE REFERENCES collection.runs(id),
 created_at timestamptz NOT NULL DEFAULT now(), PRIMARY KEY(parent_run,source_id));";

pub fn split(requested: &[String]) -> Result<(Vec<String>, Vec<String>)> {
    let mut seen = std::collections::BTreeSet::new();
    ensure!(
        requested.iter().all(|s| seen.insert(s)),
        "Duplicate source selection"
    );
    let mut expanded = Vec::new();
    for source in requested {
        if source == "shadow_ai" {
            expanded.extend(
                [crate::defender::CLOUD, crate::defender::ENDPOINT]
                    .iter()
                    .map(|s| s.to_string()),
            );
        } else {
            expanded.push(source.clone());
        }
    }
    let both = expanded.iter().any(|s| s == crate::defender::CLOUD);
    let (enhancements, primary): (Vec<_>, Vec<_>) = expanded
        .iter()
        .cloned()
        .partition(|s| crate::authority::is_source(s) || (both && s == crate::defender::ENDPOINT));
    ensure!(!primary.is_empty(), "Select at least one primary collection source; enhancements follow its successful completion");
    Ok((primary, enhancements))
}

pub async fn list(pool: &PgPool, parent: Uuid) -> Result<Vec<Value>, sqlx::Error> {
    let mut jobs: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source_id',e.source_id,'run_id',e.child_run,'status',coalesce(c.status,CASE WHEN p.status='Succeeded' THEN 'Waiting for worker' ELSE 'Waiting for successful collection' END),'stage',c.stage,'message',c.message,'updated_at',c.updated_at) FROM collection.enhancements e JOIN collection.runs p ON p.id=e.parent_run LEFT JOIN collection.runs c ON c.id=e.child_run WHERE e.parent_run=$1 ORDER BY e.source_id"))
        .bind(parent).fetch_all(pool).await?;
    for job in &mut jobs {
        if let Some(id) = job["run_id"].as_str().and_then(|s| Uuid::parse_str(s).ok()) {
            job["source"] = crate::delta::source_progress(pool, id)
                .await?
                .into_iter()
                .next()
                .unwrap_or(Value::Null);
            job["counts"] = json!(crate::collection_reporting::counts(pool, id).await?);
        }
    }
    Ok(jobs)
}

/// Serialize only follow-up creation in this workspace. Source scheduling and
/// worker admission are shared with normal collection jobs.
pub async fn next(pool: &PgPool) -> Result<Option<Uuid>> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key(
        "enhancements",
        "dispatcher",
    ))
    .execute(&mut *tx)
    .await?;
    let request = sqlx::query(&crate::tenants::sql("SELECT e.parent_run,e.source_id,p.actor FROM collection.enhancements e JOIN collection.runs p ON p.id=e.parent_run WHERE e.child_run IS NULL AND p.status='Succeeded' ORDER BY e.created_at,e.source_id LIMIT 1 FOR UPDATE OF e"))
        .fetch_optional(&mut *tx).await?;
    let Some(request) = request else {
        return Ok(None);
    };
    let parent: Uuid = request.get("parent_run");
    let source: String = request.get("source_id");
    let id = Uuid::new_v4();
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,requested_sources,message,job_group) VALUES($1,$2,$3,$3,$4,'Follow-up')"))
        .bind(id).bind(request.get::<String,_>("actor")).bind(json!([source]))
        .bind(format!("Enhancement after successful collection {parent}"))
        .execute(&mut *tx).await?;
    crate::job_configuration::inherit(&mut tx, parent, id, &source).await?;
    if source == crate::defender::ENDPOINT {
        let frozen=sqlx::query(&crate::tenants::sql("INSERT INTO platform_defender_run_scopes(workspace,run_id,selection) SELECT workspace,$2,selection FROM platform_defender_run_scopes WHERE workspace=$3 AND run_id=$1"))
            .bind(parent).bind(id).bind(crate::tenants::current().map(|t|t.code).unwrap_or_else(||"DSUS".into())).execute(&mut *tx).await?;
        ensure!(
            frozen.rows_affected() == 1,
            "Endpoint follow-up is missing its frozen parent selection"
        );
    }
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.enhancements SET child_run=$3 WHERE parent_run=$1 AND source_id=$2",
    ))
    .bind(parent)
    .bind(source)
    .bind(id)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(Some(id))
}

pub async fn reconcile(pool: &PgPool) -> Result<()> {
    crate::delta_job::reconcile(pool).await?;
    next(pool).await?;
    crate::collection_schedule::dispatch_queued(pool).await
}

pub async fn require_successful_parent(pool: &PgPool, child: Uuid, source: &str) -> Result<()> {
    let allowed: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.enhancements e JOIN collection.runs p ON p.id=e.parent_run WHERE e.child_run=$1 AND e.source_id=$2 AND p.status='Succeeded')"))
        .bind(child).bind(source).fetch_one(pool).await?;
    ensure!(
        allowed,
        "Authority enhancements require a successfully completed parent collection"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::Context;
    #[test]
    fn enhancements_never_enter_primary_plan() {
        let (primary, extra) =
            split(&["users".into(), "entra_soa".into(), "exchange_soa".into()]).unwrap();
        assert_eq!(primary, vec!["users"]);
        assert_eq!(extra, vec!["entra_soa", "exchange_soa"]);
        assert!(split(&["entra_soa".into()]).is_err());
        assert!(split(&["users".into(), "entra_soa".into(), "entra_soa".into()]).is_err());
    }

    #[test]
    fn defender_jobs_are_separate_and_endpoint_can_run_independently() {
        let (primary, extra) = split(&[
            crate::defender::CLOUD.into(),
            crate::defender::ENDPOINT.into(),
        ])
        .unwrap();
        assert_eq!(primary, vec![crate::defender::CLOUD]);
        assert_eq!(extra, vec![crate::defender::ENDPOINT]);
        assert_eq!(
            split(&[crate::defender::ENDPOINT.into()]).unwrap(),
            (vec![crate::defender::ENDPOINT.into()], vec![])
        );
        assert_eq!(split(&["shadow_ai".into()]).unwrap(), (primary, extra));
    }

    /// Exercised by Test-ShadowAI.py against its isolated PostgreSQL fixture.
    #[tokio::test]
    #[ignore = "requires isolated SAM_DEFENDER_TEST_DATABASE_URL and SAM_DEFENDER_TEST_PARENT"]
    async fn defender_dispatcher_fixture() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_DEFENDER_TEST_DATABASE_URL")?).await?;
        let parent = Uuid::parse_str(&std::env::var("SAM_DEFENDER_TEST_PARENT")?)?;
        let state: String = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT status FROM collection.runs WHERE id=$1",
        ))
        .bind(parent)
        .fetch_one(&pool)
        .await?;
        if state != "Succeeded" {
            ensure!(
                next(&pool).await?.is_none(),
                "Failed/active parent launched a child"
            );
            return Ok(());
        }
        let child = next(&pool)
            .await?
            .context("Expected queued Endpoint follow-up")?;
        let linked:Uuid=sqlx::query_scalar(&crate::tenants::sql("SELECT child_run FROM collection.enhancements WHERE parent_run=$1 AND source_id='defender_endpoint'"))
            .bind(parent).fetch_one(&pool).await?;
        ensure!(
            child == linked && child != parent,
            "Endpoint must be a distinct durable job"
        );
        let scopes:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT selection FROM platform_defender_run_scopes WHERE workspace='DSUS' AND run_id=ANY($1)"))
            .bind(vec![parent,child]).fetch_all(&pool).await?;
        ensure!(
            scopes.len() == 2 && scopes[0] == scopes[1],
            "Endpoint did not inherit frozen parent selection"
        );
        ensure!(
            next(&pool).await?.is_none(),
            "Dispatcher restart must not create another child"
        );
        Ok(())
    }
}
