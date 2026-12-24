//! Resumable private summary preparation; published partitions remain atomic.
use anyhow::{ensure, Context, Result};
use serde_json::Value;
use sqlx::PgPool;
use uuid::Uuid;

pub async fn prepare(
    pool: &PgPool,
    run: Uuid,
    tenant: &str,
    object: &str,
    digest: &str,
    payload: &Value,
) -> Result<()> {
    ensure!(
        crate::tenants::current().is_none(),
        "Endpoint day preparation belongs to DSUS"
    );
    ensure!(payload["Kind"] == "Day", "Endpoint day payload is missing");
    let mut tx = transaction(pool).await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT public.init_endpoint_day($1,$2,$3,$4,$5)",
    ))
    .bind(run)
    .bind(tenant)
    .bind(object)
    .bind(digest)
    .bind(payload)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    crate::collector_watchdog::progress();
    loop {
        let mut tx = transaction(pool).await?;
        let count: i32 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT public.prepare_endpoint_day($1,$2)",
        ))
        .bind(run)
        .bind(object)
        .fetch_one(&mut *tx)
        .await?;
        sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET message='Prepared '||(SELECT prepared_count::text FROM collection.endpoint_day_work WHERE run_id=$1 AND object_id=$2)||' Endpoint daily summaries; progress retained for resume',updated_at=clock_timestamp() WHERE id=$1"))
            .bind(run).bind(object).execute(&mut *tx).await?;
        tx.commit().await?;
        crate::collector_watchdog::progress();
        if count == 0 {
            return Ok(());
        }
    }
}

pub async fn transaction(pool: &PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>> {
    let mut tx = pool
        .begin()
        .await
        .context("Endpoint publication connection unavailable")?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='10min'"))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}
