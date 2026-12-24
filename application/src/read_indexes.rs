//! Database acceptance for transactional read indexes. Never runs against production.
#[cfg(test)]
mod tests {
    use anyhow::{ensure, Result};
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn compact_index_publication() -> Result<()> {
        let pool =
            sqlx::PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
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
        let mut tx = pool.begin().await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "shadow_catalog_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let full = crate::defender::bundle(&mut tx, "shadow-index-fixture", None, false).await?;
        ensure!(
            full["Catalog"].as_array().unwrap().len() == 2
                && full["Apps"].as_array().unwrap().len() == 1
                && full["Apps"][0]["Users"].as_array().unwrap().len() == 2,
            "Discovery catalog/selection changed: {full}"
        );
        let exact = crate::defender::catalog_app(&mut tx, "shadow-index-fixture", "one").await?;
        ensure!(
            exact
                .as_ref()
                .is_some_and(|v| v["displayName"] == "One" && v.get("Users").is_none()),
            "Exact catalog validation must not hydrate users"
        );
        ensure!(
            crate::defender::catalog_app(&mut tx, "shadow-index-fixture", "missing")
                .await?
                .is_none(),
            "Unknown catalog id was accepted"
        );
        let scoped = crate::defender::bundle(
            &mut tx,
            "shadow-index-fixture",
            Some("10000000-0000-0000-0000-000000000001"),
            false,
        )
        .await?;
        ensure!(
            scoped["Catalog"].as_array().unwrap().len() == 1
                && scoped["Apps"][0]["Users"].as_array().unwrap().len() == 1
                && scoped["Apps"][0]["Users"][0]["userIdentifier"] == "Person@example.invalid",
            "Person discovery lookup changed: {scoped}"
        );
        let legacy = crate::defender::bundle(&mut tx, "shadow-index-legacy", None, false).await?;
        ensure!(
            legacy["Catalog"][0]["id"] == "legacy"
                && legacy["Apps"][0]["Users"][0]["userIdentifier"] == "legacy@example.invalid",
            "Legacy discovery catalog missing: {legacy}"
        );
        let shadow_before:serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(p) ORDER BY row_id,slot,role,identifier) FROM source_shadow_people p")).fetch_one(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER source_shadow_catalog ON source_records; DROP TABLE source_shadow_people; DROP TABLE source_shadow_apps; DROP INDEX source_endpoint_actor_idx; DROP INDEX source_endpoint_upn_idx; DROP INDEX source_endpoint_directory_device_idx;")).execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("shadow_catalog.sql")))
            .execute(&mut *tx)
            .await?;
        let shadow_after:serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(p) ORDER BY row_id,slot,role,identifier) FROM source_shadow_people p")).fetch_one(&mut *tx).await?;
        ensure!(
            shadow_before == shadow_after,
            "Discovery backfill differs from maintained identities"
        );

        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "ad_projection_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let browser_before:serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY storage,record_key),'[]') FROM ad_browser_records r")).fetch_one(&mut *tx).await?;
        let members_before:serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY storage,record_key,member_dn,relation),'[]') FROM ad_membership_refs r")).fetch_one(&mut *tx).await?;
        crate::ad::verify_indexed_correlations(&mut tx).await?;
        let ad_before: serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(s) ORDER BY storage,tenant_id,collection,name) FROM ad_query_fields s")).fetch_one(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER ad_cloud_identity ON source_entity_profiles; DROP TABLE ad_cloud_identities; DROP TABLE ad_browser_records; DROP TABLE ad_membership_refs; DROP TRIGGER ad_query_platform ON platform_ad_records; DROP TRIGGER ad_query_source_insert ON source_records; DROP TRIGGER ad_query_source_update ON source_records; DROP TRIGGER ad_query_source_delete ON source_records; DROP TABLE ad_query_records; DROP TABLE ad_query_fields;")).execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("ad_projection.sql")))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("ad_browser.sql")))
            .execute(&mut *tx)
            .await?;
        let browser_after:serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY storage,record_key),'[]') FROM ad_browser_records r")).fetch_one(&mut *tx).await?;
        let members_after:serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_agg(to_jsonb(r) ORDER BY storage,record_key,member_dn,relation),'[]') FROM ad_membership_refs r")).fetch_one(&mut *tx).await?;
        ensure!(
            browser_before == browser_after && members_before == members_after,
            "AD browser/member backfill differs from maintained rows"
        );
        let ad_after: serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(s) ORDER BY storage,tenant_id,collection,name) FROM ad_query_fields s")).fetch_one(&mut *tx).await?;
        ensure!(
            ad_before == ad_after,
            "AD schema backfill differs from correction/retirement maintenance"
        );
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "change_projection_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let legacy_count: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.change_objects",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(legacy_count > 0, "Legacy object change fixture missing");
        let projected: i64 = sqlx::query_scalar(&crate::tenants::sql(&format!(
            "{} SELECT count(*) FROM changes",
            crate::collection_reporting::CHANGES
        )))
        .fetch_one(&mut *tx)
        .await?;
        let tallied: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT sum(count)::bigint FROM collection.change_counts",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            projected == tallied,
            "Normalized legacy history differs from maintained counts"
        );
        let counts_before: serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(s) ORDER BY run_id,source_id,change_type) FROM collection.change_counts s")).fetch_one(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER collection_change_counts ON collection.changes; DROP TABLE collection.change_counts; DROP TABLE collection.change_bundles; DROP TABLE collection.change_objects;")).execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("change_projection.sql")))
            .execute(&mut *tx)
            .await?;
        let counts_after: serde_json::Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(s) ORDER BY run_id,source_id,change_type) FROM collection.change_counts s")).fetch_one(&mut *tx).await?;
        ensure!(
            counts_before == counts_after,
            "Change counts backfill differs from incremental correction"
        );
        sqlx::raw_sql(&crate::tenants::sql(include_str!("read_indexes_tests.sql")))
            .execute(&mut *tx)
            .await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "hardware_projection_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "endpoint_catalog_tests.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let old_devices: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(&format!(
            "SELECT jsonb_agg(public.endpoint_jamf_data(data,NULL,0) ORDER BY data->>'id') FROM ({}) legacy",
            include_str!("endpoint_devices_legacy_test.sql")
        )))
        .fetch_one(&mut *tx)
        .await?;
        let new_devices: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(data ORDER BY data->>'id') FROM endpoint_device_index",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(old_devices == new_devices, "Indexed device payload differs from original projection: {old_devices} / {new_devices}");
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER endpoint_directory_key ON source_device_profiles; DROP TABLE endpoint_inventory_links; DROP TABLE endpoint_device_index; DROP INDEX source_device_directory_key_idx;")).execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("endpoint_catalog.sql")))
            .execute(&mut *tx)
            .await?;
        let rebuilt_devices: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(data ORDER BY data->>'id') FROM endpoint_device_index",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            new_devices == rebuilt_devices,
            "Endpoint backfill differs from maintained metadata"
        );
        let hardware_before: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_hardware_summaries s",
        ))
        .fetch_one(&mut *tx)
        .await?;
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER source_device_links_insert ON source_records; DROP TRIGGER source_device_links_update ON source_records; DROP TABLE source_legacy_software; DROP TABLE source_device_people; DROP INDEX source_device_link_idx; DROP TRIGGER source_hardware_insert ON source_records; DROP TRIGGER source_hardware_update ON source_records; DROP TABLE source_hardware_contributions; DROP TABLE source_hardware_summaries;"))
            .execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!(
            "hardware_projection.sql"
        )))
        .execute(&mut *tx)
        .await?;
        let hardware_after: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(to_jsonb(s) ORDER BY id) FROM source_hardware_summaries s",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            hardware_before == hardware_after,
            "Hardware backfill differs from incremental corrections"
        );
        let all = crate::technical::Current::load(&mut tx).await?;
        let scoped = crate::technical::Current::load_for_apps(
            &mut tx,
            "dashboard-fixture",
            &["principal-a".into()],
        )
        .await?;
        let source = serde_json::json!({"tenant":"dashboard-fixture"});
        let proposed = serde_json::json!({"mapping_status":"Accepted","service_principal_ids":["principal-a"]});
        ensure!(
            all.project(&source, &proposed) == scoped.project(&source, &proposed),
            "Scoped portfolio preview must preserve technical facts"
        );
        crate::insights_dashboard::verify_migration_summary(&mut tx).await?;
        let meta = serde_json::json!({"tenant_id":"dashboard-fixture","ThirtyDayWindowStartUtc":"2026-11-01T12:00:00Z","ThirtyDayWindowEndUtc":"2026-11-03T12:00:00Z","ThirtyDaySignInCountStatus":"Complete","UserActivityAvailable":true});
        let report =
            crate::insights_dashboard::indexed_summary(&mut tx, &meta, false, None, true).await?;
        ensure!(
            report["successful_logins"] == 2
                && report["failed_attempts"] == 1
                && report["active_users"] == 1
                && report["active_apps"] == 1,
            "Dashboard counts/window/duplicate principals changed: {report}"
        );
        ensure!(
            report["daily"][0]["coverage"] == "Partial"
                && report["daily"][1]["coverage"] == "Complete"
                && report["applications"].as_array().unwrap().len() == 1,
            "Dashboard shape changed: {report}"
        );
        let report = crate::insights_dashboard::indexed_summary(
            &mut tx,
            &meta,
            false,
            Some("example.invalid"),
            true,
        )
        .await?;
        ensure!(
            report["successful_logins"] == 2
                && report["failed_attempts"] == 0
                && report["active_users"] == 1,
            "Exact domain attribution changed: {report}"
        );
        let report = crate::insights_dashboard::indexed_summary(
            &mut tx,
            &meta,
            false,
            Some("Unknown"),
            true,
        )
        .await?;
        ensure!(
            report["successful_logins"] == 0
                && report["failed_attempts"] == 1
                && report["active_users"] == 0,
            "Missing-user attribution changed: {report}"
        );
        let before: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(d) ORDER BY tenant_id,app_id,activity_date,person_key) FROM source_signin_days d"))
            .fetch_one(&mut *tx).await?;
        // Exercise actual backfill DDL over existing observations, not an empty schema.
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER source_signin_insert ON source_records; DROP TRIGGER source_signin_update ON source_records; DROP TRIGGER source_signin_delete ON source_records; DROP TABLE source_signin_events; DROP TABLE source_signin_days;"))
            .execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("signin_projection.sql")))
            .execute(&mut *tx)
            .await?;
        let after: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_agg(to_jsonb(d) ORDER BY tenant_id,app_id,activity_date,person_key) FROM source_signin_days d"))
            .fetch_one(&mut *tx).await?;
        ensure!(
            before == after,
            "Backfill must equal incrementally maintained counters"
        );
        let before: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(to_jsonb(p) ORDER BY row_id) FROM source_entity_profiles p",
        ))
        .fetch_one(&mut *tx)
        .await?;
        sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER source_authority_profile ON source_records; DROP TABLE source_authority_records; DROP TRIGGER source_entity_insert ON source_records; DROP TRIGGER source_entity_update ON source_records; DROP VIEW platform_entra_applications; DROP VIEW source_entity_current; DROP TABLE source_application_fields; DROP TABLE source_activity_observers; DROP TABLE source_entity_profiles;"))
            .execute(&mut *tx).await?;
        sqlx::raw_sql(&crate::tenants::sql(include_str!("entity_projection.sql")))
            .execute(&mut *tx)
            .await?;
        let after: serde_json::Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT jsonb_agg(to_jsonb(p) ORDER BY row_id) FROM source_entity_profiles p",
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            before == after,
            "Entity backfill differs from transactional maintenance"
        );
        tx.rollback().await?;
        Ok(())
    }
}
