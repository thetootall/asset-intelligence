//! Keep report-to-summary references server-side; reads return only the requested page.
use serde::Serialize;
use sqlx::{PgConnection, PgPool};

#[derive(Serialize)]
pub struct Reference {
    pub evidence_key: String,
    pub summary_ids: Vec<String>,
}

pub async fn lookup(
    connection: &mut PgConnection,
    revision: &str,
    key: &str,
    page: usize,
) -> Result<Option<(i64, Vec<String>)>, sqlx::Error> {
    if !(1..=100_000).contains(&page) {
        return Err(sqlx::Error::Protocol("Invalid detail page".into()));
    }
    sqlx::query_as(&crate::tenants::sql("SELECT summary_count::bigint,ARRAY(SELECT summary_id FROM shadow_endpoint_ref_items i WHERE i.evidence_key=r.evidence_key AND ordinal BETWEEN $3 AND $4 ORDER BY ordinal) FROM shadow_endpoint_refs r WHERE evidence_key=$1 AND revision=$2"))
        .bind(key).bind(revision).bind(((page-1)*25+1) as i64).bind((page*25) as i64).fetch_optional(connection).await
}

/// Separate from the read-only evidence transaction. A fresh generation check
/// under a workspace lock prevents an older report replacing newer references.
pub async fn publish(
    pool: &PgPool,
    revision: &str,
    refs: &[Reference],
) -> Result<bool, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='30s'"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!(
        "shadow-detail-refs:{}",
        crate::tenants::workspace_key("DSUS")
    ))
    .execute(&mut *tx)
    .await?;
    if crate::shadow_ai::generation(&mut tx).await? != revision {
        tx.rollback().await?;
        return Ok(false);
    }
    for chunk in refs.chunks(200) {
        sqlx::query(&crate::tenants::sql("INSERT INTO shadow_endpoint_refs AS target(evidence_key,revision,summary_ids) SELECT evidence_key,$1,summary_ids FROM jsonb_to_recordset($2) AS r(evidence_key text,summary_ids text[]) ON CONFLICT(evidence_key) DO UPDATE SET revision=EXCLUDED.revision,summary_ids=EXCLUDED.summary_ids WHERE (target.revision,target.summary_ids) IS DISTINCT FROM (EXCLUDED.revision,EXCLUDED.summary_ids)"))
            .bind(revision).bind(serde_json::json!(chunk)).execute(&mut *tx).await?;
    }
    // Only obsolete derived references are discarded. Source observations,
    // contribution history and persistent endpoint summaries are untouched.
    sqlx::query(&crate::tenants::sql(
        "DELETE FROM shadow_endpoint_refs WHERE revision<>$1",
    ))
    .bind(revision)
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{ensure, Result};
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn reference_index_paging_and_stale_generation() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let mut connection = pool.acquire().await?;
        let revision = crate::shadow_ai::generation(&mut connection).await?;
        let key = format!(
            "{}{}",
            uuid::Uuid::new_v4().simple(),
            uuid::Uuid::new_v4().simple()
        );
        let ids: Vec<_> = (0..61).map(|n| format!("{n:032x}")).collect();
        let refs = vec![Reference {
            evidence_key: key.clone(),
            summary_ids: ids.clone(),
        }];
        assert!(publish(&pool, &revision, &refs).await?);
        let before: String = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT xmin::text FROM shadow_endpoint_refs WHERE evidence_key=$1",
        ))
        .bind(&key)
        .fetch_one(&mut *connection)
        .await?;
        assert!(publish(&pool, &revision, &refs).await?);
        let after: String = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT xmin::text FROM shadow_endpoint_refs WHERE evidence_key=$1",
        ))
        .bind(&key)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(
            before, after,
            "Same-generation replay must not rewrite references"
        );
        assert!(!publish(&pool, "stale", &refs).await?);
        assert!(lookup(&mut connection, "stale", &key, 1).await?.is_none());
        let mut combined = vec![];
        for page in 1..=3 {
            let (total, rows) = lookup(&mut connection, &revision, &key, page)
                .await?
                .unwrap();
            assert_eq!(total, 61);
            assert!(rows.len() <= 25);
            combined.extend(rows);
        }
        assert_eq!(combined, ids);
        assert!(lookup(&mut connection, &revision, &key, 4)
            .await?
            .unwrap()
            .1
            .is_empty());
        assert!(lookup(&mut connection, &revision, &key, 0).await.is_err());
        let shortened = vec![Reference {
            evidence_key: key.clone(),
            summary_ids: ids[..26].to_vec(),
        }];
        assert!(publish(&pool, &revision, &shortened).await?);
        assert_eq!(
            lookup(&mut connection, &revision, &key, 2).await?.unwrap(),
            (26, vec![ids[25].clone()])
        );
        let count: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM shadow_endpoint_ref_items WHERE evidence_key=$1",
        ))
        .bind(&key)
        .fetch_one(&mut *connection)
        .await?;
        assert_eq!(
            count, 26,
            "Superseded derived pages must not leak into a shorter revision"
        );

        sqlx::query(&crate::tenants::sql(
            "DELETE FROM shadow_endpoint_refs WHERE evidence_key=$1",
        ))
        .bind(&key)
        .execute(&mut *connection)
        .await?;
        Ok(())
    }
}
