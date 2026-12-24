//! One object-level change read model, including historical authority bundles.
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use uuid::Uuid;

// Read normalized legacy authority changes without expanding retained bundles.
// New authority history already contains one row per object. The run-relative sequence
// supports both offset and cursor pagination, including multiple objects in an old bundle.
pub const CHANGES: &str = r#"WITH object_changes AS (
 SELECT c.id AS storage_id,c.run_id,c.source_id,c.object_id,c.change_type,c.before_data,c.after_data,c.created_at
 FROM collection.changes c WHERE NOT (c.source_id IN ('entra_soa','exchange_soa') AND c.object_id=c.source_id)
 UNION ALL
 SELECT c.storage_id,c.run_id,c.source_id,c.object_id,c.change_type,c.before_data,c.after_data,c.created_at
 FROM collection.change_objects c
), changes AS (
 SELECT CASE WHEN source_id IN ('entra_soa','exchange_soa') THEN row_number() OVER(PARTITION BY run_id ORDER BY storage_id,object_id) ELSE storage_id END AS id,
 run_id,source_id,object_id,change_type,before_data,after_data,created_at FROM object_changes
) "#;

pub async fn counts(pool: &PgPool, run: Uuid) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source_id',source_id,'change_type',change_type,'count',count) FROM collection.change_counts WHERE run_id=$1 ORDER BY source_id,change_type"))
        .bind(run).fetch_all(pool).await
}

pub async fn authority_progress(
    pool: &PgPool,
    run: Uuid,
    sources: &mut [Value],
) -> Result<(), sqlx::Error> {
    for source in sources
        .iter_mut()
        .filter(|s| crate::authority::is_source(s["source_id"].as_str().unwrap_or_default()))
    {
        let id = source["source_id"].as_str().unwrap().to_owned();
        let row = sqlx::query(&crate::tenants::sql(
            "SELECT record_progress FROM collection.plans WHERE run_id=$1 AND source_id=$2",
        ))
        .bind(run)
        .bind(&id)
        .fetch_one(pool)
        .await?;
        let progress: Option<Value> = row.get("record_progress");
        let progress = if let Some(progress) = progress {
            progress
        } else if source["committed"] == true {
            // Before object counters existed, recover this run's accepted bundle from
            // immutable history, including a no-change run following a changed run.
            let count: Option<Option<i32>> = sqlx::query_scalar(&crate::tenants::sql("SELECT c.records FROM collection.change_bundles c JOIN collection.runs r ON r.id=c.run_id WHERE c.source_id=$2 AND r.completed_at <= (SELECT completed_at FROM collection.runs WHERE id=$1) ORDER BY r.completed_at DESC,c.storage_id DESC LIMIT 1"))
                .bind(run).bind(&id).fetch_optional(pool).await?;
            let count = count.flatten();
            json!({"discovered":count,"checked":count})
        } else {
            json!({"discovered":null,"checked":null})
        };
        source["discovered"] = progress["discovered"].clone();
        source["checked"] = progress["checked"].clone();
        source["record_progress"] = progress;
    }
    Ok(())
}
