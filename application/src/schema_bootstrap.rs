//! Idempotent schema provisioning with the existing vaulted database owner.
//! No password/URL changes and no database-wide CREATE grant to the app login.
use anyhow::{ensure, Result};
use serde_json::Value;
use sqlx::postgres::PgPoolOptions;
use std::env;

/// Deployment migrations have their own Job lifetime, not a web startup probe.
/// SQLx retains its database advisory lock, checksums and per-version commits.
/// This command never runs collector recovery, opens HTTP or changes credentials.
pub async fn migrate() -> Result<()> {
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect_with(
            env::var("DATABASE_URL")?
                .parse::<sqlx::postgres::PgConnectOptions>()?
                .application_name("asset-intelligence-migrations"),
        )
        .await?;
    run_migrations(&pool).await?;
    pool.close().await;
    Ok(())
}

fn legacy_software_migration() -> sqlx::migrate::Migration {
    sqlx::migrate::Migration::new(
        61,
        "endpoint software indexes".into(),
        sqlx::migrate::MigrationType::Simple,
        include_str!("../migration-compat/0061_endpoint_software_indexes.sql").into(),
        false,
    )
}

async fn apply_pending(pool: &sqlx::PgPool) -> Result<()> {
    use sqlx::migrate::Migrate;
    if option_env!("SAM_RECIPIENT_BUILD") == Some("1") {
        let edition: Option<String> = sqlx::query_scalar(
            "SELECT edition FROM public.collector_deployment_edition WHERE id=true"
        ).fetch_optional(pool).await?;
        anyhow::ensure!(edition.as_deref() == Some("recipient-v1"), "Recipient database bootstrap required");
    }
    // Own the connection so cancellation cannot return a session-level lock to
    // the pool. Select the exact historical migration under the same SQLx lock.
    let mut connection = pool.acquire().await?.detach();
    connection.lock().await?;
    let result = async {
        connection.ensure_migrations_table().await?;
        let applied = connection.list_applied_migrations().await?;
        let legacy = legacy_software_migration();
        let mut migrator = sqlx::migrate!("./migrations");
        if applied
            .iter()
            .any(|m| m.version == 61 && m.checksum == legacy.checksum)
        {
            // Only the backfill strategy changed; schema and maintenance
            // functions are identical. Already-applied original bytes remain
            // valid and their stored checksum is never rewritten.
            *migrator
                .migrations
                .to_mut()
                .iter_mut()
                .find(|m| m.version == 61)
                .expect("Embedded migration 61") = legacy;
        }
        migrator.set_locking(false);
        migrator.run_direct(&mut connection).await?;
        Ok::<_, anyhow::Error>(())
    }
    .await;
    let unlock = connection.unlock().await;
    result?;
    unlock?;
    Ok(())
}

pub(crate) async fn run_migrations(pool: &sqlx::PgPool) -> Result<()> {
    let started = std::time::Instant::now();
    println!("Database migration job started; waiting for the migration lock and applying pending versions.");
    let migration = apply_pending(pool);
    tokio::pin!(migration);
    loop {
        tokio::select! {
            result = &mut migration => {
                result?;
                break;
            }
            _ = tokio::time::sleep(std::time::Duration::from_secs(30)) => {
                println!("Database migration job still running ({} seconds); completed versions remain committed.", started.elapsed().as_secs());
            }
        }
    }
    println!(
        "Database migrations completed successfully in {} seconds.",
        started.elapsed().as_secs()
    );
    Ok(())
}

pub async fn prepare() -> Result<()> {
    let client_id = env::var("AZURE_CLIENT_ID")?;
    let tenant_id = env::var("AZURE_TENANT_ID")?;
    uuid::Uuid::parse_str(&client_id)?;
    uuid::Uuid::parse_str(&tenant_id)?;
    let token_file = env::var("AZURE_FEDERATED_TOKEN_FILE")?;
    let vault = env::var("KEY_VAULT_URI")?;
    ensure!(
        vault.trim_end_matches('/') == "https://kv-datasite-platform-pro.vault.azure.net",
        "Unexpected schema provisioning vault"
    );
    let token = crate::curl_json(
        &[
            "--max-time".into(),
            "60".into(),
            "-X".into(),
            "POST".into(),
            format!("https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/token"),
            "--data-urlencode".into(),
            "grant_type=client_credentials".into(),
            "--data-urlencode".into(),
            format!("client_id={client_id}"),
            "--data-urlencode".into(),
            "scope=https://vault.azure.net/.default".into(),
            "--data-urlencode".into(),
            "client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-bearer".into(),
            "--data-urlencode".into(),
            format!("client_assertion@{token_file}"),
        ],
        None,
    )?;
    let bearer = token["access_token"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Key Vault token response missing access token"))?;
    let get = |name: &str| -> Result<String> {
        let response: Value = crate::curl_json(
            &[
                "--max-time".into(),
                "60".into(),
                "-H".into(),
                format!("Authorization: Bearer {bearer}"),
                format!(
                    "{}/secrets/{name}?api-version=7.4",
                    vault.trim_end_matches('/')
                ),
            ],
            None,
        )?;
        Ok(response["value"]
            .as_str()
            .ok_or_else(|| anyhow::anyhow!("Schema provisioning secret has no value"))?
            .into())
    };
    let owner = get("software-asset-manager-db-owner-url")?;
    let app = get("software-asset-manager-db-url")?;
    let (owner_login, _, owner_host, owner_db) = crate::pg_url_parts(&owner)?;
    let (app_login, _, app_host, app_db) = crate::pg_url_parts(&app)?;
    ensure!(
        owner_login == "sam_bootstrap_admin"
            && app_login == "software_asset_manager_app"
            && owner_host == app_host
            && owner_db == app_db
            && app_db == "software_asset_manager",
        "Schema provisioning credentials do not target the expected SAM database/accounts"
    );
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&owner)
        .await?;
    provision(&pool).await?;
    pool.close().await;
    let pool = PgPoolOptions::new()
        .max_connections(1)
        .connect(&app)
        .await?;
    let verified:bool=sqlx::query_scalar("SELECT has_schema_privilege(current_user,'collection','USAGE') AND has_schema_privilege(current_user,'collection','CREATE')").fetch_one(&pool).await?;
    pool.close().await;
    ensure!(verified, "App schema privileges were not verified");
    println!("Collection schema is provisioned; application USAGE/CREATE verified. Database credentials were unchanged.");
    Ok(())
}
pub async fn provision(pool: &sqlx::PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query("CREATE SCHEMA IF NOT EXISTS collection")
        .execute(&mut *tx)
        .await?;
    sqlx::query("GRANT USAGE,CREATE ON SCHEMA collection TO software_asset_manager_app")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(())
}

#[cfg(test)]
pub(crate) async fn test_database<F, Fut>(test: F) -> Result<()>
where
    F: FnOnce(sqlx::PgPool) -> Fut,
    Fut: std::future::Future<Output = Result<()>>,
{
    let admin = PgPoolOptions::new()
        .max_connections(1)
        .connect(&env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?)
        .await?;
    let db: String = sqlx::query_scalar("SELECT current_database()")
        .fetch_one(&admin)
        .await?;
    ensure!(
        db.starts_with("sam_mcp_test"),
        "Disposable database required"
    );
    let name = format!("sam_mcp_test_devices_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&format!("CREATE DATABASE {name}"))
        .execute(&admin)
        .await?;
    let result = async {
        let pool = PgPoolOptions::new()
            .max_connections(5)
            .connect_with((*admin.connect_options()).clone().database(&name))
            .await?;
        let result = test(pool.clone()).await;
        pool.close().await;
        result
    }
    .await;
    let cleanup = sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
        .execute(&admin)
        .await;
    result?;
    cleanup?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn tenant_change_projection_upgrade_preserves_history() -> Result<()> {
        test_database(|pool| async move {
            sqlx::query("CREATE SCHEMA collection").execute(&pool).await?;
            let mut initial = sqlx::migrate!("./migrations");
            initial.migrations = initial.iter().filter(|m| m.version < 71).cloned().collect::<Vec<_>>().into();
            initial.run(&pool).await?;
            // Reproduce a pre-existing tenant skipped by 0050's public-schema check.
            for code in ["VALU8", "1ABC"] {
                let prefix=code.to_ascii_lowercase();
                sqlx::query("INSERT INTO platform_tenants(id,code,name,directory_id,client_id,status,created_by) VALUES($1,$2,$2,$1,$1,'Ready','fixture')")
                    .bind(uuid::Uuid::new_v4()).bind(code).execute(&pool).await?;
                sqlx::raw_sql(&format!("CREATE TABLE collection.\"{prefix}_runs\" (LIKE collection.runs INCLUDING ALL); CREATE TABLE collection.\"{prefix}_changes\" (LIKE collection.changes INCLUDING ALL);")).execute(&pool).await?;
                let fixture=include_str!("change_projection_tests.sql");
                let inserts=fixture.split("DO $test$").next().unwrap()
                    .replace("collection.runs",&format!("collection.\"{prefix}_runs\""))
                    .replace("collection.changes",&format!("collection.\"{prefix}_changes\""));
                sqlx::raw_sql(&inserts).execute(&pool).await?;
            }
            let before:serde_json::Value=sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM collection.valu8_changes c").fetch_one(&pool).await?;
            run_migrations(&pool).await?;
            for prefix in ["valu8","1abc"] {
                let count:i64=sqlx::query_scalar(&format!("SELECT sum(count)::bigint FROM collection.\"{prefix}_change_counts\"")).fetch_one(&pool).await?;
                ensure!(count==3,"Backfill must count individual legacy changes");
                let mut tx=pool.begin().await?;
                sqlx::raw_sql(&format!("UPDATE collection.\"{prefix}_changes\" SET after_data='{{\"Records\":[{{\"Id\":\"person-a\",\"IsCloudManaged\":true}}]}}' WHERE source_id='entra_soa';")).execute(&mut *tx).await?;
                let corrected:i64=sqlx::query_scalar(&format!("SELECT sum(count)::bigint FROM collection.\"{prefix}_change_counts\"")).fetch_one(&mut *tx).await?;
                ensure!(corrected==2,"Tenant trigger must maintain corrections in its own namespace");
                tx.rollback().await?;
            }
            let after:serde_json::Value=sqlx::query_scalar("SELECT jsonb_agg(to_jsonb(c) ORDER BY id) FROM collection.valu8_changes c").fetch_one(&pool).await?;
            ensure!(before==after,"Upgrade or rolled-back correction changed accepted history");
            // Existing projections are left untouched on another deployment.
            run_migrations(&pool).await?;
            let root:i64=sqlx::query_scalar("SELECT count(*) FROM collection.change_counts").fetch_one(&pool).await?;
            ensure!(root==0,"Tenant changes leaked into DSUS");
            Ok(())
        }).await
    }

    #[test]
    fn released_software_migration_bytes_are_immutable() {
        let hash: String = legacy_software_migration()
            .checksum
            .iter()
            .map(|byte| format!("{byte:02x}"))
            .collect();
        assert_eq!(hash, "abc98172410d3e32d1bd6de78dbb327e4b2127fc1dcaab1034c6cfed505e5e0a7ffd06a93fd176227a43ccda886a82cb");
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn software_backfill_scale_and_legacy_checksum() -> Result<()> {
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?)
            .await?;
        let db: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&admin)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        for legacy in [false, true] {
            let name = format!("sam_mcp_test_software_{}", uuid::Uuid::new_v4().simple());
            sqlx::query(&format!("CREATE DATABASE {name}"))
                .execute(&admin)
                .await?;
            let pool = PgPoolOptions::new()
                .max_connections(2)
                .connect_with((*admin.connect_options()).clone().database(&name))
                .await?;
            let result = async {
                sqlx::query("CREATE SCHEMA collection").execute(&pool).await?;
                let mut initial = sqlx::migrate!("./migrations");
                if legacy {
                    *initial.migrations.to_mut().iter_mut().find(|m| m.version==61).unwrap() = legacy_software_migration();
                    initial.run(&pool).await?;
                } else {
                    initial.migrations = initial.iter().filter(|m| m.version<61).cloned().collect::<Vec<_>>().into();
                    initial.run(&pool).await?;
                    let mut tx = pool.begin().await?;
                    sqlx::raw_sql(include_str!("endpoint_catalog_tests.sql")).execute(&mut *tx).await?;
                    sqlx::raw_sql("UPDATE source_records SET data=data||'{\"InstalledSoftware\":[{\"id\":\"legacy\",\"displayName\":\"Legacy\",\"version\":\"1\"},{\"id\":\"legacy\",\"displayName\":\"Legacy\",\"version\":\"1\"}]}' WHERE tenant_id='endpoint-index' AND object_id='intune-one';
                    INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data)
                    SELECT 'defender_devices','SoftwareInstallations',70000+n,'endpoint-index','scale-'||n,'defender-one',
                    jsonb_build_object('id','scale-'||n,'release_id','scale-release-'||(n%100),'name','Software '||(n%100),'version','1','source','defender_devices','source_priority',1,'inventory_id','defender-one') FROM generate_series(1,40000) n;").execute(&mut *tx).await?;
                    tx.commit().await?;
                }
                let accepted: i64 = sqlx::query_scalar("SELECT count(*) FROM source_records").fetch_one(&pool).await?;
                run_migrations(&pool).await?;
                if !legacy {
                    let installed: i64 = sqlx::query_scalar("SELECT count(*) FROM endpoint_installations").fetch_one(&pool).await?;
                    let releases: i64 = sqlx::query_scalar("SELECT count(*) FROM endpoint_releases WHERE devices=1").fetch_one(&pool).await?;
                    ensure!(installed==40001 && releases==101, "Bulk backfill lost installations, duplicate reduction or release counts");
                    sqlx::query("UPDATE source_records SET data=data||'{\"release_id\":\"changed-release\",\"name\":\"Changed\"}' WHERE tenant_id='endpoint-index' AND object_id='scale-1'").execute(&pool).await?;
                    let changed: i64 = sqlx::query_scalar("SELECT devices FROM endpoint_releases WHERE release_id='changed-release'").fetch_one(&pool).await?;
                    ensure!(changed==1, "Incremental maintenance was not restored after bulk seed");
                }
                let after: i64 = sqlx::query_scalar("SELECT count(*) FROM source_records").fetch_one(&pool).await?;
                ensure!(accepted==after, "Backfill altered accepted history");
                let checksum: Vec<u8> = sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=61").fetch_one(&pool).await?;
                if legacy { ensure!(checksum==legacy_software_migration().checksum.as_ref(), "Legacy checksum changed"); }
                run_migrations(&pool).await?;
                let rerun: Vec<u8> = sqlx::query_scalar("SELECT checksum FROM _sqlx_migrations WHERE version=61").fetch_one(&pool).await?;
                ensure!(checksum==rerun, "Rerun rewrote migration history");
                sqlx::query("UPDATE _sqlx_migrations SET checksum=decode('00','hex') WHERE version=61").execute(&pool).await?;
                ensure!(run_migrations(&pool).await.is_err(), "Unknown migration 61 checksum was accepted");
                Ok::<_,anyhow::Error>(())
            }.await;
            pool.close().await;
            let cleanup = sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
                .execute(&admin)
                .await;
            result?;
            cleanup?;
        }
        Ok(())
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn migration_job_lock_checksums_and_no_recovery() -> Result<()> {
        use sqlx::migrate::Migrate;
        let admin = PgPoolOptions::new()
            .max_connections(1)
            .connect(&env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?)
            .await?;
        let db: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&admin)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        let name = format!("sam_mcp_test_migration_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&format!("CREATE DATABASE {name}"))
            .execute(&admin)
            .await?;
        let pool = PgPoolOptions::new()
            .max_connections(3)
            .connect_with((*admin.connect_options()).clone().database(&name))
            .await?;
        let result = async {
            sqlx::query("CREATE SCHEMA collection").execute(&pool).await?;
            let mut blocker = pool.acquire().await?;
            blocker.lock().await?;
            let waiting_pool = pool.clone();
            let task = tokio::spawn(async move { run_migrations(&waiting_pool).await });
            tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            ensure!(!task.is_finished(), "Migration bypassed the database lock");
            blocker.unlock().await?;
            drop(blocker);
            task.await??;
            sqlx::query("INSERT INTO source_ingestion_runs(id,source_label,actor,kind,status) VALUES('migration-recovery-guard','Fixture','test','Fixture','Running')").execute(&pool).await?;
            run_migrations(&pool).await?;
            let status: String = sqlx::query_scalar("SELECT status FROM source_ingestion_runs WHERE id='migration-recovery-guard'").fetch_one(&pool).await?;
            ensure!(status == "Running", "Migration command performed collector recovery");
            sqlx::query("UPDATE _sqlx_migrations SET checksum=decode('00','hex') WHERE version=1").execute(&pool).await?;
            ensure!(run_migrations(&pool).await.is_err(), "Changed migration checksum was accepted");
            Ok::<_,anyhow::Error>(())
        }.await;
        pool.close().await;
        let cleanup = sqlx::query(&format!("DROP DATABASE {name} WITH (FORCE)"))
            .execute(&admin)
            .await;
        result?;
        cleanup?;
        Ok(())
    }

    // Run only against a disposable local database owned by the test operator.
    #[tokio::test]
    #[ignore = "requires isolated SAM_SCHEMA_TEST_DATABASE_URL"]
    async fn restricted_app_can_migrate_after_owner_provisions_schema() -> Result<()> {
        let pool = PgPoolOptions::new()
            .max_connections(1)
            .connect(&env::var("SAM_SCHEMA_TEST_DATABASE_URL")?)
            .await?;
        let name: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&pool)
            .await?;
        ensure!(
            name.starts_with("sam_schema_test_"),
            "Disposable test database required"
        );
        sqlx::query("SET ROLE software_asset_manager_app")
            .execute(&pool)
            .await?;
        ensure!(
            sqlx::query("CREATE SCHEMA collection")
                .execute(&pool)
                .await
                .is_err(),
            "Test application unexpectedly has database CREATE"
        );
        sqlx::query("RESET ROLE").execute(&pool).await?;
        provision(&pool).await?;
        provision(&pool).await?;
        sqlx::query("SET ROLE software_asset_manager_app")
            .execute(&pool)
            .await?;
        let broad_create: bool = sqlx::query_scalar(
            "SELECT has_database_privilege(current_user,current_database(),'CREATE')",
        )
        .fetch_one(&pool)
        .await?;
        ensure!(!broad_create, "Provisioning granted overly broad CREATE");
        sqlx::raw_sql(include_str!("../migrations/0007_live_delta.sql"))
            .execute(&pool)
            .await?;
        sqlx::query("SELECT id FROM collection.runs LIMIT 1")
            .fetch_optional(&pool)
            .await?;
        pool.close().await;
        Ok(())
    }
}
