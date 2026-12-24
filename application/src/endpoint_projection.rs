//! Persistent, transactionally maintained network summaries and bounded drill-down.
use serde_json::Value;
use sqlx::PgConnection;

const PAGE_SQL: &str = "WITH scope AS (SELECT metadata->>'tenant_id' AS tenant FROM source_documents WHERE id='users'), chosen AS (SELECT CASE WHEN EXISTS(SELECT 1 FROM source_current_records r JOIN source_documents d ON d.id=r.source_id,scope WHERE r.source_id='defender_cloud_apps' AND r.collection='Resources' AND r.object_id='000-manifest' AND r.tenant_id=scope.tenant AND d.metadata->>'collection_status'='Complete') THEN 'defender_endpoint' ELSE 'shadow_ai' END AS source) SELECT s.data FROM scope,chosen,unnest($1::text[]) WITH ORDINALITY wanted(id,n) JOIN source_endpoint_summaries s ON s.identity_key=wanted.id JOIN source_documents d ON d.id=s.source_id WHERE s.tenant_id=scope.tenant AND s.source_id=chosen.source AND s.active AND (s.source_id='shadow_ai' OR d.metadata->>'collection_status'='Complete') ORDER BY wanted.n";

pub async fn page(
    connection: &mut PgConnection,
    ids: &[String],
) -> Result<Vec<Value>, sqlx::Error> {
    if ids.len() > 25 {
        return Err(sqlx::Error::Protocol(
            "Endpoint detail pages are limited to 25 summaries".into(),
        ));
    }
    if ids.is_empty() {
        return Ok(vec![]);
    }
    // Authorization is enforced by the report handler. Retain the same source
    // completeness and legacy precedence as the summary, within this workspace.
    let mut rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(PAGE_SQL))
        .bind(ids)
        .fetch_all(&mut *connection)
        .await?;
    let directory_ids: Vec<String> = rows
        .iter()
        .filter_map(|row| row["AadDeviceId"].as_str())
        .map(str::to_lowercase)
        .collect();
    let devices: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT p.data FROM source_device_profiles p JOIN source_documents d ON d.id=p.source_id WHERE p.source_id='entra_devices' AND p.collection='Resources' AND p.retired_at IS NULL AND p.tenant_id=(SELECT metadata->>'tenant_id' FROM source_documents WHERE id='users') AND lower(p.data->>'DeviceId')=ANY($1) AND d.metadata->>'collection_status'='Complete'"))
        .bind(&directory_ids).fetch_all(connection).await?;
    let index = crate::entra_devices::DeviceIndex::new(&devices);
    for row in &mut rows {
        index.link_in_place(row);
    }
    Ok(rows)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{ensure, Result};
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn persistent_summary_publication() -> Result<()> {
        let pool =
            sqlx::PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "endpoint_projection_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let ids:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT identity_key FROM source_endpoint_summaries WHERE tenant_id='projection-fixture' AND active ORDER BY identity_key LIMIT 25")).fetch_all(&mut *tx).await?;
        // Exercise the direct reader with the independent source manifest present.
        sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('defender_cloud_apps','Fixture','Fixture','fixture','{\"collection_status\":\"Complete\"}') ON CONFLICT(id) DO UPDATE SET metadata=EXCLUDED.metadata")).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('defender_cloud_apps','Resources',0,'projection-fixture','000-manifest','','{\"Kind\":\"Manifest\"}')")).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("ANALYZE source_endpoint_summaries"))
            .execute(&mut *tx)
            .await?;
        let plan: Value = sqlx::query_scalar(&crate::tenants::sql(&format!(
            "EXPLAIN (ANALYZE,FORMAT JSON) {PAGE_SQL}"
        )))
        .bind(&ids)
        .fetch_one(&mut *tx)
        .await?;
        assert!(
            plan.to_string().contains("source_endpoint_summaries_pkey"),
            "Detail must use the maintained identity index: {plan}"
        );
        let records = page(&mut tx, &ids).await?;
        assert_eq!(records.len(), 25);
        for (row, id) in records.iter().zip(&ids) {
            assert_eq!(row["SummaryId"].as_str(), Some(id.as_str()));
        }
        assert!(page(&mut tx, &["0".repeat(32)]).await?.is_empty());
        let foreign:String=sqlx::query_scalar(&crate::tenants::sql("SELECT identity_key FROM source_endpoint_summaries WHERE tenant_id='projection-other' AND active LIMIT 1")).fetch_one(&mut *tx).await?;
        assert!(page(&mut tx, &[foreign]).await?.is_empty());

        // A rollback restores both the accepted observation and its index.
        sqlx::query(&crate::tenants::sql("SAVEPOINT projection_rollback"))
            .execute(&mut *tx)
            .await?;
        sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=clock_timestamp() WHERE tenant_id='projection-fixture' AND object_id='day-3'")).execute(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("ROLLBACK TO projection_rollback"))
            .execute(&mut *tx)
            .await?;
        assert_eq!(page(&mut tx, &ids).await?, records);
        // Initial backfill is idempotent and preserves the same reduced values.
        sqlx::query(&crate::tenants::sql(
            "SELECT public.backfill_endpoint_projection('public','')",
        ))
        .execute(&mut *tx)
        .await?;
        assert_eq!(page(&mut tx, &ids).await?, records);
        tx.rollback().await?;
        Ok(())
    }
}
