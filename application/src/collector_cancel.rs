//! Terminal cancellation for inactive jobs. No deletion or lowering of the
//! ownership fence for a job that has started publishing a source.
use crate::{invalid, ApiError, ApiResult};
use axum::http::StatusCode;
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Request {
    pub(crate) reason: String,
}

fn conflict(message: &str) -> ApiError {
    ApiError(StatusCode::CONFLICT, message.into())
}

pub(crate) async fn cancel(
    pool: &PgPool,
    run: Uuid,
    actor: &str,
    reason: &str,
) -> ApiResult<Value> {
    let reason = reason.trim();
    if reason.is_empty() || reason.chars().count() > 400 || reason.chars().any(char::is_control) {
        return Err(invalid(
            "Enter a cancellation reason of 1–400 characters on one line.",
        ));
    }
    let mut tx = pool.begin().await?;
    // Same order as dispatch: first prevent new launches, then prevent or detect
    // an active worker. Do not interrupt an existing Kubernetes job.
    let launch_free: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key("dispatch", "workspace"))
    .fetch_one(&mut *tx)
    .await?;
    if !launch_free {
        return Err(conflict(
            "A collection worker is being launched. Refresh the run and try again.",
        ));
    }
    if !crate::collection_schedule::run_lock(&mut tx, run).await? {
        return Err(conflict("This collection worker is still running."));
    }
    let (status, stage): (String, String) = sqlx::query_as(&crate::tenants::sql(
        "SELECT status,stage FROM collection.runs WHERE id=$1 FOR UPDATE",
    ))
    .bind(run)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Collection job not found.".into()))?;
    if status == "Cancelled" {
        return Ok(
            json!({"run_id":run,"status":"Cancelled","already_cancelled":true,"released_claims":0}),
        );
    }
    if !matches!(status.as_str(), "Queued" | "Failed") || stage == "Launching" && status == "Queued"
    {
        return Err(conflict(
            "Only inactive queued or failed collection jobs can be cancelled.",
        ));
    }

    let in_publication: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM source_documents WHERE metadata->>'PublishingRun'=$1::uuid::text)",
    ))
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    if in_publication {
        return Err(conflict("This run owns an incomplete publication. Resume it to finish safely; no ownership was released."));
    }
    let message = format!("Cancelled by {actor}: {reason}");
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET status='Cancelled',stage='Cancelled',waiting_for=NULL,message=$2,completed_at=now(),updated_at=now() WHERE id=$1",
    ))
    .bind(run).bind(&message).execute(&mut *tx).await?;
    let claims = sqlx::query(&crate::tenants::sql(
        "DELETE FROM collection.source_claims WHERE run_id=$1",
    ))
    .bind(run)
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.events(run_id,source_id,stage,message)
         SELECT id,source_id,'Cancelled',$2 FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .bind(&message)
    .execute(&mut *tx)
    .await?;
    // Do not report a cancelled prerequisite as successful. Keep its night's
    // downstream reservations eligible only for the existing skip propagation.
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.nightly_slots s SET state='Skipped',retry_after=NULL,message=$2
         WHERE s.run_id=$1 OR EXISTS(
            SELECT 1 FROM collection.enhancements e WHERE e.parent_run=s.run_id AND e.child_run=$1
            AND NOT (s.scenario='apps' AND e.source_id='defender_endpoint')
         )",
    ))
    .bind(run)
    .bind(&message)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(
        json!({"run_id":run,"status":"Cancelled","already_cancelled":false,"released_claims":claims}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn cancellation_releases_only_safe_claims_and_never_restarts() -> anyhow::Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let queued = Uuid::new_v4();
            let failed = Uuid::new_v4();
            let partial = Uuid::new_v4();
            let live = Uuid::new_v4();
            let launching = Uuid::new_v4();
            let done = Uuid::new_v4();
            for (id, status, stage) in [
                (queued,"Queued","Waiting"), (failed,"Failed","Hydrating"),
                (partial,"Failed","Committing"), (live,"Queued","Waiting"),
                (launching,"Queued","Launching"), (done,"Succeeded","Completed"),
            ] {
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status,stage) VALUES($1,'fixture','[]',$2,$3)"))
                    .bind(id).bind(status).bind(stage).execute(&pool).await?;
            }
            for (id, source) in [(queued,"users"),(failed,"groups"),(partial,"enterprise"),(live,"access")] {
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.source_claims(run_id,source_id) VALUES($1,$2)"))
                    .bind(id).bind(source).execute(&pool).await?;
            }
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata)
                VALUES('enterprise','Fixture','Fixture','fixture',jsonb_build_object('PublishingRun',$1::uuid::text,'collection_status','Partial'))"))
                .bind(partial).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.checkpoints(source_id,tenant_id,version,run_id) VALUES('groups','fixture',1,$1)"))
                .bind(done).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.partitions(run_id,source_id,object_id,sha256) VALUES($1,'groups','saved-partition','fixture')"))
                .bind(failed).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.nightly_slots(day,scenario,run_id,not_before,expires_at,state) VALUES(current_date,'entra',$1,now(),now()+interval '1 hour','Queued')"))
                .bind(queued).execute(&pool).await?;

            let mut worker = pool.begin().await?;
            assert!(crate::collection_schedule::run_lock(&mut worker, live).await?);
            assert_eq!(cancel(&pool, live, "operator", "fixture").await.unwrap_err().0, StatusCode::CONFLICT);
            worker.rollback().await?;
            for id in [partial, launching, done] {
                assert_eq!(cancel(&pool, id, "operator", "fixture").await.unwrap_err().0, StatusCode::CONFLICT);
            }
            assert_eq!(cancel(&pool, queued, "operator", "").await.unwrap_err().0, StatusCode::UNPROCESSABLE_ENTITY);
            assert_eq!(cancel(&pool, Uuid::new_v4(), "operator", "fixture").await.unwrap_err().0, StatusCode::NOT_FOUND);
            for id in [queued, failed] {
                let result=cancel(&pool, id, "operator", "superseded")
                    .await.map_err(|error| anyhow::anyhow!(error.1))?;
                assert_eq!(result["released_claims"],1);
                assert_eq!(result["status"],"Cancelled");
                let retry=cancel(&pool, id, "operator", "duplicate")
                    .await.map_err(|error| anyhow::anyhow!(error.1))?;
                assert_eq!(retry["already_cancelled"],true);
                assert!(crate::collection_schedule::worker(&pool,id).await?.is_none());
                crate::collection_schedule::wait(&pool,id,"groups",None,"stale launcher").await?;
                let state: (String,i64) = sqlx::query_as(&crate::tenants::sql("SELECT status,(SELECT count(*) FROM collection.events e WHERE e.run_id=r.id AND e.stage='Cancelled') FROM collection.runs r WHERE id=$1"))
                    .bind(id).fetch_one(&pool).await?;
                assert_eq!(state,("Cancelled".into(),1));
            }
            let claims: Vec<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT source_id FROM collection.source_claims ORDER BY source_id")).fetch_all(&pool).await?;
            assert_eq!(claims,["access","enterprise"]);
            let slot: String = sqlx::query_scalar(&crate::tenants::sql("SELECT state FROM collection.nightly_slots WHERE run_id=$1")).bind(queued).fetch_one(&pool).await?;
            assert_eq!(slot,"Skipped");
            let checkpoint: Uuid = sqlx::query_scalar(&crate::tenants::sql("SELECT run_id FROM collection.checkpoints WHERE source_id='groups'")).fetch_one(&pool).await?;
            assert_eq!(checkpoint,done);
            let partition: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.partitions WHERE run_id=$1")).bind(failed).fetch_one(&pool).await?;
            assert_eq!(partition,1);
            Ok(())
        }).await
    }
}
