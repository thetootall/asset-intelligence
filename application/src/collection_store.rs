//! Incremental current projections backed by retained rows and revision history.
//! Callers hold the shared source publication lock. No collector deletes evidence.
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

pub const SCHEMA: &str = "ALTER TABLE collection.plans ADD COLUMN observed_removals jsonb NOT NULL DEFAULT '[]';
ALTER TABLE collection.batches ADD COLUMN publication_metadata jsonb NOT NULL DEFAULT '{}';
ALTER TABLE source_records ADD COLUMN retired_at timestamptz;
ALTER TABLE source_records ADD COLUMN retirement_reason text;
CREATE VIEW source_current_records AS SELECT row_id,source_id,collection,ordinal,tenant_id,object_id,parent_id,data FROM source_records WHERE retired_at IS NULL;
CREATE TABLE collection.record_versions(version_id bigserial PRIMARY KEY,row_id bigint NOT NULL,run_id uuid NOT NULL,source_id text NOT NULL,collection text NOT NULL,tenant_id text NOT NULL,object_id text NOT NULL,parent_id text NOT NULL,data jsonb NOT NULL,reason text NOT NULL,recorded_at timestamptz NOT NULL DEFAULT clock_timestamp());
CREATE INDEX record_versions_identity_idx ON collection.record_versions(source_id,collection,tenant_id,object_id,version_id);
CREATE TABLE collection.coverage(source_id text NOT NULL,scope text NOT NULL,window_start timestamptz NOT NULL,window_end timestamptz NOT NULL,run_id uuid NOT NULL,metadata jsonb NOT NULL DEFAULT '{}',PRIMARY KEY(source_id,scope,window_start,window_end),CHECK(window_end>=window_start));";

pub fn row(id: &str, parent: &str, ordinal: i64, data: &Value) -> Value {
    json!({"object_id":id,"parent_id":parent,"ordinal":ordinal,"data":data})
}

/// Seek each collection's last indexed ordinal instead of scanning retained
/// payload rows. Include retired rows so historical ordinals are never reused.
/// Discover collections from the index, including unfinished publication whose
/// collection summary has not yet been registered.
pub async fn max_ordinal<'e>(
    executor: impl sqlx::Executor<'e, Database = Postgres>,
    source: &str,
) -> Result<i64, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("WITH RECURSIVE collections(name) AS ((SELECT collection FROM source_records WHERE source_id=$1 ORDER BY collection LIMIT 1) UNION ALL SELECT n.collection FROM collections c CROSS JOIN LATERAL (SELECT collection FROM source_records WHERE source_id=$1 AND collection>c.name ORDER BY collection LIMIT 1) n) SELECT coalesce(max(r.ordinal),0) FROM collections c CROSS JOIN LATERAL (SELECT ordinal FROM source_records WHERE source_id=$1 AND collection=c.name ORDER BY ordinal DESC LIMIT 1) r"))
        .bind(source).fetch_one(executor).await
}

/// Daily identities must not depend on whichever user happened to access last.
pub fn identity(collection: &str, data: &Value, fallback: &str) -> String {
    let text = |key: &str| data[key].as_str().unwrap_or("");
    match collection {
        "DailyActivity" => text("Date").to_owned(),
        "UserActivity" => format!("{}/{}", text("Date"), text("UserId")),
        _ => fallback.to_owned(),
    }
}

/// Save a bounded batch, updating existing identities only when content changed.
/// Matching legacy daily rows by their natural identity permits same-run resume
/// without rewriting old staging files or resetting accepted checkpoints.
pub async fn put(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    source: &str,
    collection: &str,
    tenant: &str,
    rows: &[Value],
) -> Result<u64> {
    let mut saved = 0;
    for chunk in rows.chunks(200) {
        let mut keys = std::collections::BTreeSet::new();
        for row in chunk {
            ensure!(
                keys.insert((
                    row["parent_id"].clone().to_string(),
                    row["object_id"].clone().to_string()
                )),
                "Duplicate publication identity"
            );
        }
        let predicate = match collection {
            "AttributeColumns" => "r.data->>'Value'=i.data->>'Value'",
            "ResourceRoles" => "r.data->>'Id'=i.data->>'Id'",
            "Software" => "r.data - ARRAY['SoftwareId','Name','Publisher','Version','InventoryDeviceId','EntraObjectId','EntraDeviceId','DeviceName','SoftwareCollectedAt'] = i.data - ARRAY['SoftwareId','Name','Publisher','Version','InventoryDeviceId','EntraObjectId','EntraDeviceId','DeviceName','SoftwareCollectedAt']",
            "DailyActivity" => "r.data->>'Date'=i.data->>'Date'",
            "UserActivity" => {
                "r.object_id IN (i.object_id,i.data->>'UserId') AND r.data->>'Date'=i.data->>'Date' AND r.data->>'UserId'=i.data->>'UserId'"
            }
            _ => "r.object_id=i.object_id",
        };
        // User activity uses indexed current or legacy user identities before
        // comparing dates; scanning every app/day row per user is quadratic.
        // Daily totals use the much smaller source/parent day set.
        let lookup = if collection == "Software" {
            format!("SELECT * FROM (SELECT r.row_id,r.data,r.object_id,r.retired_at FROM source_records r WHERE r.source_id=$1 AND r.collection=$2 AND r.tenant_id=$3 AND r.parent_id=i.parent_id AND r.object_id=i.object_id UNION ALL SELECT r.row_id,r.data,r.object_id,r.retired_at FROM source_records r WHERE r.source_id=$1 AND r.collection=$2 AND r.tenant_id=$3 AND r.parent_id=i.parent_id AND {predicate} AND NOT EXISTS(SELECT 1 FROM source_records keyed WHERE keyed.source_id=$1 AND keyed.collection=$2 AND keyed.tenant_id=$3 AND keyed.parent_id=i.parent_id AND keyed.object_id=i.object_id)) candidates ORDER BY retired_at NULLS FIRST,row_id LIMIT 1")
        } else {
            format!("SELECT r.row_id,r.data,r.object_id,r.retired_at FROM source_records r WHERE r.source_id=$1 AND r.collection=$2 AND r.tenant_id=$3 AND r.parent_id=i.parent_id AND {predicate} ORDER BY r.retired_at NULLS FIRST,r.row_id LIMIT 1")
        };
        // Refresh time belongs to the parent/source observation. Re-observing
        // an unchanged software identity must not rewrite every child/history row.
        // Native evidence timestamps remain in raw and therefore still compare.
        let ignored = if crate::device_inventory::is_source(source) {
            match collection {
                "Software" => Some("ARRAY['SoftwareCollectedAt']"),
                "SoftwareReleases" | "SoftwareInstallations" => Some("ARRAY['collected_at']"),
                "SoftwareEvidence" => Some("CASE WHEN nullif(coalesce($row#>>'{raw,LastSeenTime}',$row#>>'{raw,source_record,LastSeenTime}'),'') IS NULL THEN ARRAY['collected_at','observed_at'] ELSE ARRAY['collected_at'] END"),
                _ => None,
            }
        } else {
            None
        };
        let differs = ignored
            .map(|keys| {
                let keys = keys.replace("$row", "data");
                format!("(before_data - ({keys})) IS DISTINCT FROM (data - ({keys}))")
            })
            .unwrap_or_else(|| "before_data IS DISTINCT FROM data".into());
        let update_differs = ignored
            .map(|keys| {
                let keys = keys.replace("$row", "m.data");
                format!("(m.before_data - ({keys})) IS DISTINCT FROM (m.data - ({keys}))")
            })
            .unwrap_or_else(|| "m.before_data IS DISTINCT FROM m.data".into());
        let query = format!("WITH incoming AS MATERIALIZED (SELECT * FROM jsonb_to_recordset($5) AS i(object_id text,parent_id text,ordinal bigint,data jsonb)), matched AS MATERIALIZED (SELECT i.*,old.row_id,old.data AS before_data,old.object_id AS before_object_id,old.retired_at FROM incoming i LEFT JOIN LATERAL ({lookup}) old ON true), history AS (INSERT INTO collection.record_versions(row_id,run_id,source_id,collection,tenant_id,object_id,parent_id,data,reason) SELECT row_id,$4,$1,$2,$3,before_object_id,parent_id,before_data,CASE WHEN retired_at IS NULL THEN 'Revised' ELSE 'ObservedAgain' END FROM matched WHERE row_id IS NOT NULL AND ({differs} OR before_object_id IS DISTINCT FROM object_id OR retired_at IS NOT NULL)), updated AS (UPDATE source_records r SET data=m.data,object_id=m.object_id,retired_at=NULL,retirement_reason=NULL FROM matched m WHERE r.row_id=m.row_id AND ({update_differs} OR m.before_object_id IS DISTINCT FROM m.object_id OR m.retired_at IS NOT NULL) RETURNING r.row_id), added AS (INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) SELECT $1,$2,ordinal,$3,object_id,parent_id,data FROM matched WHERE row_id IS NULL RETURNING row_id) SELECT (SELECT count(*) FROM updated)+(SELECT count(*) FROM added)");
        let count: i64 = sqlx::query_scalar(&crate::tenants::sql(&query))
            .bind(source)
            .bind(collection)
            .bind(tenant)
            .bind(run)
            .bind(json!(chunk))
            .fetch_one(&mut **tx)
            .await?;
        saved += count as u64;
    }
    // Discover columns from the bounded incoming values, never by decoding all
    // retained historical payloads again during source finalization.
    let columns: std::collections::BTreeSet<&str> = rows
        .iter()
        .flat_map(|row| {
            row["data"]
                .as_object()
                .into_iter()
                .flat_map(|data| data.keys().map(String::as_str))
        })
        .collect();
    if !columns.is_empty() {
        let prefix = crate::tenants::current()
            .map(|t| format!("{}_", t.code.to_ascii_lowercase()))
            .unwrap_or_default();
        sqlx::query(&crate::tenants::sql(
            "SELECT public.record_source_columns('public',$1,$2,$3,$4)",
        ))
        .bind(prefix)
        .bind(source)
        .bind(collection)
        .bind(json!(columns))
        .execute(&mut **tx)
        .await?;
    }
    crate::collector_watchdog::progress();
    Ok(saved)
}

/// A complete relationship snapshot can stop presenting old associations as
/// current without deleting them. Time-series callers never invoke this.
#[allow(clippy::too_many_arguments)]
pub async fn retire_missing(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    source: &str,
    collection: &str,
    tenant: &str,
    parent: &str,
    ids: &[String],
) -> Result<()> {
    sqlx::query(&crate::tenants::sql("WITH missing AS MATERIALIZED (SELECT * FROM source_records WHERE source_id=$1 AND collection=$2 AND tenant_id=$3 AND parent_id=$4 AND retired_at IS NULL AND NOT(object_id=ANY($5))), history AS (INSERT INTO collection.record_versions(row_id,run_id,source_id,collection,tenant_id,object_id,parent_id,data,reason) SELECT row_id,$6,source_id,collection,tenant_id,object_id,parent_id,data,'NotObservedInCompleteRead' FROM missing) UPDATE source_records r SET retired_at=clock_timestamp(),retirement_reason='NotObservedInCompleteRead' FROM missing m WHERE r.row_id=m.row_id"))
        .bind(source).bind(collection).bind(tenant).bind(parent).bind(ids).bind(run).execute(&mut **tx).await?;
    Ok(())
}

pub async fn retire_object(
    tx: &mut Transaction<'_, Postgres>,
    run: Uuid,
    source: &str,
    collection: &str,
    tenant: &str,
    id: &str,
    reason: &str,
) -> Result<()> {
    sqlx::query(&crate::tenants::sql("WITH missing AS MATERIALIZED (SELECT * FROM source_records WHERE source_id=$1 AND tenant_id=$3 AND retired_at IS NULL AND ((collection=$2 AND object_id=$4) OR parent_id=$4)), history AS (INSERT INTO collection.record_versions(row_id,run_id,source_id,collection,tenant_id,object_id,parent_id,data,reason) SELECT row_id,$5,source_id,collection,tenant_id,object_id,parent_id,data,$6 FROM missing) UPDATE source_records r SET retired_at=clock_timestamp(),retirement_reason=$6 FROM missing m WHERE r.row_id=m.row_id"))
        .bind(source).bind(collection).bind(tenant).bind(id).bind(run).bind(reason).execute(&mut **tx).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use sqlx::PgPool;

    async fn current_count(pool: &PgPool, source: &str, collection: &str) -> Result<i64> {
        Ok(sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count FROM source_collections WHERE source_id=$1 AND name=$2",
        ))
        .bind(source)
        .bind(collection)
        .fetch_one(pool)
        .await?)
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn additive_publication_replay_history_and_recovery() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        sqlx::query(&crate::tenants::sql(
            "CREATE SCHEMA IF NOT EXISTS collection",
        ))
        .execute(&pool)
        .await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let source = format!("fixture-{}", Uuid::new_v4());
        let run = Uuid::new_v4();
        let mut tx = pool.begin().await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture','Fixture','fixture','{}')")).bind(&source).execute(&mut *tx).await?;
        let first = row("user", "group", 1, &json!({"Id":"user","Name":"Before"}));
        assert_eq!(
            put(
                &mut tx,
                run,
                &source,
                "Members",
                "tenant-a",
                std::slice::from_ref(&first)
            )
            .await?,
            1
        );
        assert_eq!(
            put(
                &mut tx,
                run,
                &source,
                "Members",
                "tenant-a",
                std::slice::from_ref(&first)
            )
            .await?,
            0
        );
        tx.commit().await?;
        assert_eq!(current_count(&pool, &source, "Members").await?, 1);

        // A failed batch cannot replace accepted data or advance coverage.
        let mut failed = pool.begin().await?;
        let second = row("user", "group", 2, &json!({"Id":"user","Name":"After"}));
        assert_eq!(
            put(
                &mut failed,
                run,
                &source,
                "Members",
                "tenant-a",
                std::slice::from_ref(&second)
            )
            .await?,
            1
        );
        failed.rollback().await?;
        let name: String = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT data->>'Name' FROM source_current_records WHERE source_id=$1",
        ))
        .bind(&source)
        .fetch_one(&pool)
        .await?;
        assert_eq!(name, "Before");
        assert_eq!(current_count(&pool, &source, "Members").await?, 1);
        let mut tx = pool.begin().await?;
        assert_eq!(
            put(
                &mut tx,
                run,
                &source,
                "Members",
                "tenant-a",
                std::slice::from_ref(&second)
            )
            .await?,
            1
        );
        assert_eq!(
            put(&mut tx, run, &source, "Members", "tenant-a", &[second]).await?,
            0
        );
        let versions: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.record_versions WHERE source_id=$1",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(
            versions, 1,
            "Rollback and replay must not add revision duplicates"
        );
        put(
            &mut tx,
            run,
            &source,
            "Members",
            "tenant-b",
            std::slice::from_ref(&first),
        )
        .await?;
        retire_missing(&mut tx, run, &source, "Members", "tenant-a", "group", &[]).await?;
        let current: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM source_current_records WHERE source_id=$1",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        let retained: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM source_records WHERE source_id=$1",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(
            (current, retained),
            (1, 2),
            "Retirement must retain data and isolate tenant identity"
        );
        put(&mut tx, run, &source, "Members", "tenant-a", &[first]).await?;
        let retained: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM source_records WHERE source_id=$1",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(retained, 2, "Reappearance must reuse the retained identity");
        let counted: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count FROM source_collections WHERE source_id=$1 AND name='Members'",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(
            counted, 2,
            "Retirement, reactivation and replay must maintain exact counts"
        );

        // Existing daily identities used last-user IDs. Change that user without
        // adding a second row for the same app/day, and preserve another day.
        let day = json!({"Date":"2026-11-10","LastAccessedUserId":"old","Count":1});
        sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES($1,'DailyActivity',1,'tenant-a','old','app',$2)")).bind(&source).bind(&day).execute(&mut *tx).await?;
        put(
            &mut tx,
            run,
            &source,
            "DailyActivity",
            "tenant-a",
            &[
                row(
                    "2026-11-10",
                    "app",
                    2,
                    &json!({"Date":"2026-11-10","LastAccessedUserId":"new","Count":2}),
                ),
                row(
                    "2026-11-11",
                    "app",
                    3,
                    &json!({"Date":"2026-11-11","Count":1}),
                ),
            ],
        )
        .await?;
        let dates:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id=$1 AND collection='DailyActivity'")).bind(&source).fetch_one(&mut *tx).await?;
        assert_eq!(dates, 2);
        // Legacy user-only keys and new user/date keys describe the same
        // observation. Resolve via the object index without merging other days,
        // users or applications; replay must not create duplicate history.
        for (parent, date, user) in [
            ("app", "2026-11-10", "user"),
            ("app", "2026-11-11", "user"),
            ("other-app", "2026-11-10", "user"),
            ("app", "2026-11-10", "other-user"),
        ] {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES($1,'UserActivity',1,'tenant-a',$2,$3,$4)"))
                .bind(&source).bind(user).bind(parent).bind(json!({"Date":date,"UserId":user,"Count":1})).execute(&mut *tx).await?;
        }
        let observation = row(
            "2026-11-10/user",
            "app",
            1,
            &json!({"Date":"2026-11-10","UserId":"user","Count":2}),
        );
        assert_eq!(
            put(
                &mut tx,
                run,
                &source,
                "UserActivity",
                "tenant-a",
                std::slice::from_ref(&observation)
            )
            .await?,
            1
        );
        assert_eq!(
            put(
                &mut tx,
                run,
                &source,
                "UserActivity",
                "tenant-a",
                &[observation]
            )
            .await?,
            0
        );
        let observations: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM source_records WHERE source_id=$1 AND collection='UserActivity'",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(observations, 4);
        let old_keys: Vec<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT object_id FROM collection.record_versions WHERE source_id=$1 AND collection='UserActivity'"))
            .bind(&source).fetch_all(&mut *tx).await?;
        assert_eq!(old_keys, vec!["user"]);
        // Two role scopes on one resource are different relationships. Legacy
        // object IDs used ResourceOriginId for both; migrate by the role-scope Id.
        for id in ["role-a", "role-b"] {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES($1,'ResourceRoles',1,'tenant-a','same-resource','package',$2)"))
                .bind(&source).bind(json!({"Id":id,"ResourceOriginId":"same-resource","Name":"Before"})).execute(&mut *tx).await?;
        }
        let roles = ["role-a", "role-b"].map(|id| {
            row(
                id,
                "package",
                1,
                &json!({"Id":id,"ResourceOriginId":"same-resource","Name":"After"}),
            )
        });
        assert_eq!(
            put(&mut tx, run, &source, "ResourceRoles", "tenant-a", &roles).await?,
            2
        );
        assert_eq!(
            put(&mut tx, run, &source, "ResourceRoles", "tenant-a", &roles).await?,
            0
        );
        let roles: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM source_records WHERE source_id=$1 AND collection='ResourceRoles'",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(roles, 2);
        let columns: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT columns FROM source_collections WHERE source_id=$1 AND name='ResourceRoles'",
        ))
        .bind(&source)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(columns, json!(["Id", "Name", "ResourceOriginId"]));
        assert_eq!(max_ordinal(&mut *tx, &source).await?, 3);
        // An unfinished collection can have no summary row yet. Retired rows
        // still reserve their ordinal; unrelated sources must not influence it.
        sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data,retired_at) VALUES($1,'UnregisteredFixture',9999,'tenant-a','retained','','{}',clock_timestamp())"))
            .bind(&source).execute(&mut *tx).await?;
        assert_eq!(max_ordinal(&mut *tx, &source).await?, 9999);
        assert_eq!(max_ordinal(&mut *tx, "missing-source").await?, 0);
        tx.rollback().await?;
        Ok(())
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn additive_publication_read_projections() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let mut tx = pool.begin().await?;
        for source in [
            "intune_devices",
            "m365",
            "defender_cloud_apps",
            "defender_software_evidence",
        ] {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture','Fixture','fixture','{}') ON CONFLICT(id) DO NOTHING")).bind(source).execute(&mut *tx).await?;
        }
        let id = Uuid::new_v4().to_string();
        let run = Uuid::new_v4();
        let device = row(
            &id,
            "",
            1,
            &json!({"Id":id,"Model":"Before","InstalledSoftware":[{"name":"retained-app"}],"SoftwareInventory":{"raw":"retained-evidence"}}),
        );
        put(
            &mut tx,
            run,
            "intune_devices",
            "Resources",
            "fixture",
            std::slice::from_ref(&device),
        )
        .await?;
        let profile:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_device_profiles WHERE source_id='intune_devices' AND object_id=$1")).bind(&id).fetch_one(&mut *tx).await?;
        assert_eq!(profile, json!({"Id":id,"Model":"Before"}));
        let software_count: Option<i32> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT software_count FROM source_device_profiles WHERE object_id=$1",
        ))
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(
            software_count,
            Some(1),
            "Sources must retain their reported software count"
        );
        let raw:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='intune_devices' AND object_id=$1")).bind(&id).fetch_one(&mut *tx).await?;
        assert_eq!(
            raw, device["data"],
            "The projection must not strip retained software"
        );
        let mut changed = device.clone();
        changed["data"]["Model"] = json!("After");
        put(
            &mut tx,
            run,
            "intune_devices",
            "Resources",
            "fixture",
            &[changed],
        )
        .await?;
        retire_object(
            &mut tx,
            run,
            "intune_devices",
            "Resources",
            "fixture",
            &id,
            "Fixture",
        )
        .await?;
        let retired:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT retired_at IS NOT NULL AND data->>'Model'='After' FROM source_device_profiles WHERE object_id=$1")).bind(&id).fetch_one(&mut *tx).await?;
        assert!(retired);
        put(
            &mut tx,
            run,
            "intune_devices",
            "Resources",
            "fixture",
            &[device],
        )
        .await?;
        let active: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT retired_at IS NULL FROM source_device_profiles WHERE object_id=$1",
        ))
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
        assert!(active);
        put(&mut tx,run,"m365","Resources","fixture",&[row(&id,"",1,&json!({"Users":[{"Exchange":{}},{"OneDrive":{},"Teams":{}}],"Subscriptions":[{}],"Capabilities":{"Teams":"available"}}))]).await?;
        let summary: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT summary FROM source_resource_summaries WHERE source_id='m365' AND object_id=$1",
        ))
        .bind(&id)
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(summary["user_profiles"], 2);
        assert_eq!(summary["subscriptions"], 1);
        assert_eq!(summary["exchange"], 1);
        assert_eq!(summary["onedrive"], 1);
        assert_eq!(summary["teams"], 1);
        // Bulk child publication updates one collection counter per statement.
        let before:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce((SELECT count FROM source_collections WHERE source_id='defender_software_evidence' AND name='BinaryEvidence'),0)")).fetch_one(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO source_current_records(source_id,collection,ordinal,object_id,data) SELECT 'defender_software_evidence','BinaryEvidence',n,$1 || n::text,'{}'::jsonb FROM generate_series(1,10000) n")).bind(&id).execute(&mut *tx).await?;
        let after:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count FROM source_collections WHERE source_id='defender_software_evidence' AND name='BinaryEvidence'")).fetch_one(&mut *tx).await?;
        assert_eq!(after - before, 10000);
        tx.rollback().await?;
        let absent: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM source_device_profiles WHERE object_id=$1",
        ))
        .bind(&id)
        .fetch_one(&pool)
        .await?;
        assert_eq!(absent, 0, "Projection and evidence roll back together");
        Ok(())
    }
}
