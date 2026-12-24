//! Cooperative source scheduling. Workers yield blocked jobs to the dispatcher.
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use sqlx::{PgPool, Postgres, Transaction};
use uuid::Uuid;

pub const SCHEMA: &str = "DROP INDEX IF EXISTS collection.collection_one_active;
ALTER TABLE collection.runs ADD COLUMN job_group text NOT NULL DEFAULT 'Custom';
ALTER TABLE collection.runs ADD COLUMN waiting_for jsonb;
ALTER TABLE collection.runs ADD COLUMN reused_sources jsonb NOT NULL DEFAULT '{}';
CREATE TABLE collection.source_claims(source_id text PRIMARY KEY,run_id uuid NOT NULL REFERENCES collection.runs(id));
CREATE TABLE collection.input_snapshots(run_id uuid NOT NULL REFERENCES collection.runs(id),source_id text NOT NULL,tenant_id text NOT NULL,inputs jsonb NOT NULL,PRIMARY KEY(run_id,source_id));";

pub fn limit() -> usize {
    std::env::var("COLLECTION_CONCURRENCY")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(4)
        .clamp(1, 8)
}
pub fn key(kind: &str, id: impl std::fmt::Display) -> String {
    format!(
        "collection:{}:{kind}:{id}",
        crate::tenants::current()
            .map(|t| t.code)
            .unwrap_or_else(|| "DSUS".into())
    )
}
pub fn group(sources: &[String]) -> String {
    let mut groups = Vec::new();
    for source in sources {
        let name = match source.as_str() {
            "users" | "groups" | "access" | "entra_soa" | "exchange_soa" => "Entra",
            "enterprise"
            | "assignments"
            | "provisioning"
            | "packages"
            | "governance"
            | "defender_cloud_apps"
            | "defender_endpoint"
            | "shadow_ai" => "Applications",
            "entra_devices"
            | "jamf_devices"
            | "intune_devices"
            | "defender_devices"
            | "defender_peripherals"
            | "defender_software_evidence" => "Devices",
            "defender_identity_logons" | "defender_identity_queries" => "Identity",
            "m365" => "M365",
            "svr" | "sdhc_guests" => "Jira",
            _ => source,
        };
        if !groups.contains(&name) {
            groups.push(name);
        }
    }
    if groups.is_empty() {
        "Collection".into()
    } else {
        groups.join(" + ")
    }
}
pub fn describe_run(run: &mut Value) {
    let sources = run["requested_sources"]
        .as_array()
        .filter(|v| !v.is_empty())
        .or_else(|| run["sources"].as_array());
    let sources: Vec<String> = sources
        .into_iter()
        .flatten()
        .filter_map(Value::as_str)
        .map(str::to_owned)
        .collect();
    let group = group(&sources);
    let label = if sources.len() == 1 {
        match sources[0].as_str() {
            "users" => "Entra users",
            "groups" => "Entra groups",
            "access" => "Entra activity",
            "enterprise" => "Entra applications",
            "assignments" => "Application assignments",
            "provisioning" => "Provisioning",
            "packages" => "Access packages",
            "governance" => "Governance",
            "entra_soa" => "Entra authority",
            "exchange_soa" => "Exchange authority",
            "entra_devices" => "Entra devices",
            "jamf_devices" => "Jamf computers",
            "intune_devices" => "Intune devices",
            "defender_devices" => "Defender devices",
            "defender_identity_logons" => "Defender identity authentication",
            "defender_identity_queries" => "Defender directory queries (LDAP)",
            "defender_peripherals" => "Observed USB peripherals",
            "defender_software_evidence" => "Binary execution evidence",
            "defender_cloud_apps" => "Defender for Cloud Apps",
            "defender_endpoint" => "Defender for Endpoint",
            "shadow_ai" => "Defender discovery",
            "svr" => "SVR",
            "sdhc_guests" => "SDHC guest access",
            _ => &group,
        }
        .to_owned()
    } else {
        group.clone()
    };
    run["job_group"] = json!(group);
    run["job_label"] = json!(label);
}
/// Jira owns its enrichment manifest; keep its optional directory inputs stable
/// while it reads and validates them instead of creating an unrelated snapshot.
fn jira_dependencies(source: &str) -> &'static [&'static str] {
    if source == "svr" {
        &["enterprise", "users"]
    } else {
        &[]
    }
}
pub async fn run_lock(tx: &mut Transaction<'_, Postgres>, run: Uuid) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(key("run", run))
    .fetch_one(&mut **tx)
    .await
}
pub async fn wait(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    owner: Option<Uuid>,
    message: &str,
) -> Result<()> {
    let failed = if let Some(owner) = owner {
        sqlx::query_scalar::<_, bool>(&crate::tenants::sql(
            "SELECT status='Failed' FROM collection.runs WHERE id=$1",
        ))
        .bind(owner)
        .fetch_optional(pool)
        .await?
        .unwrap_or(false)
    } else {
        false
    };
    let message = if failed {
        format!(
            "Blocked by failed {source} run {}; resume its saved work first",
            owner.unwrap()
        )
    } else {
        message.to_owned()
    };
    sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Queued',stage='Waiting',source_id=NULLIF($2,''),waiting_for=$3,message=$4,updated_at=now(),completed_at=NULL WHERE id=$1 AND status IN ('Queued','Running','Failed')"))
        .bind(run).bind(source).bind(json!({"source":source,"run_id":owner,"reason":message})).bind(message).execute(pool).await?;
    Ok(())
}
pub async fn worker(pool: &PgPool, run: Uuid) -> Result<Option<Transaction<'_, Postgres>>> {
    sqlx::query(&crate::tenants::sql("DELETE FROM collection.input_snapshots i WHERE EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=i.run_id AND b.source_id=i.source_id AND b.status='Committed')")).execute(pool).await?;
    let mut tx = pool.begin().await?;
    ensure!(
        run_lock(&mut tx, run).await?,
        "This collection worker is already active"
    );
    // A pod admitted just before a cancellation must not write a waiting state
    // or begin ingestion after the terminal decision.
    let pending: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM collection.runs WHERE id=$1 AND status IN ('Queued','Running','Failed'))",
    ))
    .bind(run)
    .fetch_one(&mut *tx)
    .await?;
    if !pending {
        return Ok(None);
    }
    let imports: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock_shared(724631909)",
    ))
    .fetch_one(&mut *tx)
    .await?;
    if !imports {
        wait(pool, run, "", None, "Waiting for an import to finish").await?;
        return Ok(None);
    }
    for slot in 0..limit() {
        let free: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
        ))
        .bind(key("slot", slot))
        .fetch_one(&mut *tx)
        .await?;
        if free {
            return Ok(Some(tx));
        }
    }
    wait(pool, run, "", None, "Waiting for collection capacity").await?;
    Ok(None)
}
pub enum Source<'a> {
    Ready(Transaction<'a, Postgres>),
    Reused,
    Waiting,
}
pub async fn source<'a>(
    pool: &'a PgPool,
    run: Uuid,
    source: &str,
    tenant: &str,
) -> Result<Source<'a>> {
    let done:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.batches WHERE run_id=$1 AND source_id=$2 AND status='Committed') OR EXISTS(SELECT 1 FROM collection.runs WHERE id=$1 AND reused_sources ? $2)"))
        .bind(run).bind(source).fetch_one(pool).await?;
    if done {
        release(pool, run, source).await?;
        return Ok(Source::Reused);
    }
    let mut tx = pool.begin().await?;
    let free: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(key("source", source))
    .fetch_one(&mut *tx)
    .await?;
    if !free {
        wait(
            pool,
            run,
            source,
            owner(pool, source).await?,
            &format!("Waiting for {source} collection"),
        )
        .await?;
        return Ok(Source::Waiting);
    }
    // Auto-added prerequisites may use work completed since this request queued.
    let reused:Option<Uuid>=sqlx::query_scalar(&crate::tenants::sql("SELECT c.run_id FROM source_documents d JOIN collection.checkpoints c ON c.source_id=d.id JOIN collection.runs r ON r.id=$1 WHERE d.id=$2 AND NOT r.requested_sources ? $2 AND d.metadata->>'collection_status'='Complete' AND c.tenant_id=$3 AND d.metadata->>'tenant_id'=$3 AND d.imported_at>=r.created_at AND NOT EXISTS(SELECT 1 FROM collection.plans p WHERE p.run_id=$1 AND p.source_id=$2)"))
        .bind(run).bind(source).bind(tenant).fetch_optional(pool).await?;
    let reused = if let Some(provider) = reused {
        let requested = crate::job_configuration::load(pool, run).await?;
        let supplied = crate::job_configuration::load(pool, provider).await?;
        (requested.profiles.get(source) == supplied.profiles.get(source)).then_some(provider)
    } else {
        None
    };
    if let Some(provider) = reused {
        sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET reused_sources=reused_sources || jsonb_build_object($2::text,$3::text) WHERE id=$1"))
            .bind(run).bind(source).bind(provider.to_string()).execute(pool).await?;
        release(pool, run, source).await?;
        return Ok(Source::Reused);
    }
    sqlx::query(&crate::tenants::sql("DELETE FROM collection.source_claims c WHERE source_id=$1 AND EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=c.run_id AND b.source_id=c.source_id AND b.status='Committed')"))
        .bind(source).execute(pool).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.source_claims(source_id,run_id) VALUES($1,$2) ON CONFLICT DO NOTHING"))
        .bind(source).bind(run).execute(pool).await?;
    let claimed = owner(pool, source).await?;
    if claimed != Some(run) {
        wait(
            pool,
            run,
            source,
            claimed,
            &format!("Waiting for the owning {source} job to finish or resume"),
        )
        .await?;
        return Ok(Source::Waiting);
    }
    for dep in jira_dependencies(source) {
        let free: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT pg_try_advisory_xact_lock_shared(hashtextextended($1,0))",
        ))
        .bind(key("publish", dep))
        .fetch_one(&mut *tx)
        .await?;
        if !free {
            wait(
                pool,
                run,
                dep,
                owner(pool, dep).await?,
                "Waiting for directory publication before SVR enrichment",
            )
            .await?;
            return Ok(Source::Waiting);
        }
    }
    if !capture(pool, run, source, tenant).await? {
        return Ok(Source::Waiting);
    }
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET waiting_for=NULL WHERE id=$1",
    ))
    .bind(run)
    .execute(pool)
    .await?;
    Ok(Source::Ready(tx))
}
async fn owner(pool: &PgPool, source: &str) -> Result<Option<Uuid>> {
    Ok(sqlx::query_scalar(&crate::tenants::sql(
        "SELECT run_id FROM collection.source_claims WHERE source_id=$1",
    ))
    .bind(source)
    .fetch_optional(pool)
    .await?)
}
pub async fn release(pool: &PgPool, run: Uuid, source: &str) -> Result<()> {
    sqlx::query(&crate::tenants::sql(
        "DELETE FROM collection.source_claims WHERE source_id=$1 AND run_id=$2",
    ))
    .bind(source)
    .bind(run)
    .execute(pool)
    .await?;
    sqlx::query(&crate::tenants::sql("DELETE FROM collection.input_snapshots i WHERE run_id=$1 AND source_id=$2 AND EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=i.run_id AND b.source_id=i.source_id AND b.status='Committed')"))
        .bind(run).bind(source).execute(pool).await?;
    Ok(())
}
async fn capture(pool: &PgPool, run: Uuid, source: &str, tenant: &str) -> Result<bool> {
    crate::delta::progress(
        pool,
        run,
        source,
        "Dependencies",
        0,
        0,
        "Preparing prerequisite snapshot",
    )
    .await?;
    crate::collector_watchdog::bounded(
        "prerequisite snapshot",
        300,
        capture_inner(pool, run, source, tenant),
    )
    .await
}
async fn capture_inner(pool: &PgPool, run: Uuid, source: &str, tenant: &str) -> Result<bool> {
    if matches!(source, "svr" | "sdhc_guests") {
        return Ok(true);
    }
    if inputs(pool, run, source, tenant).await?.is_some() {
        return Ok(true);
    }
    let mut tx = pool.begin().await?;
    let mut deps = crate::collection_contract::dependencies(source).to_vec();
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='120s'"))
        .execute(&mut *tx)
        .await?;
    deps.sort();
    for dep in deps {
        let free: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT pg_try_advisory_xact_lock_shared(hashtextextended($1,0))",
        ))
        .bind(key("publish", dep))
        .fetch_one(&mut *tx)
        .await?;
        let complete:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_documents WHERE id=$1 AND metadata->>'collection_status'='Complete')"))
            .bind(dep).fetch_one(pool).await?;
        if !free || !complete {
            wait(
                pool,
                run,
                dep,
                owner(pool, dep).await?,
                &format!("Waiting for completed {dep} prerequisite"),
            )
            .await?;
            return Ok(false);
        }
    }
    let snapshot = crate::collection_contract::Inputs::load(pool, source, tenant).await?;
    crate::delta::progress(
        pool,
        run,
        source,
        "Dependencies",
        0,
        0,
        "Saving prerequisite snapshot",
    )
    .await?;
    let legacy: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT dependencies FROM collection.plans WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(pool)
    .await?;
    ensure!(
        legacy.is_none_or(|v| v == snapshot.versions),
        "Legacy run prerequisite generation changed before inputs were frozen"
    );
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.input_snapshots(run_id,source_id,tenant_id,inputs) VALUES($1,$2,$3,$4)"))
        .bind(run).bind(source).bind(tenant).bind(serde_json::to_value(snapshot)?).execute(&mut *tx).await?;
    crate::delta::progress(
        pool,
        run,
        source,
        "Dependencies",
        0,
        0,
        "Committing prerequisite snapshot",
    )
    .await?;
    tx.commit().await?;
    crate::delta::progress(
        pool,
        run,
        source,
        "Dependencies",
        0,
        0,
        "Prerequisite snapshot saved",
    )
    .await?;
    Ok(true)
}
pub async fn inputs(
    pool: &PgPool,
    run: Uuid,
    source: &str,
    tenant: &str,
) -> Result<Option<crate::collection_contract::Inputs>> {
    let row: Option<(String, Value)> = sqlx::query_as(&crate::tenants::sql(
        "SELECT tenant_id,inputs FROM collection.input_snapshots WHERE run_id=$1 AND source_id=$2",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(pool)
    .await?;
    row.map(|(saved, data)| {
        ensure!(saved == tenant, "Frozen input tenant mismatch");
        Ok(serde_json::from_value(data)?)
    })
    .transpose()
}
pub async fn dispatch_queued(pool: &PgPool) -> Result<()> {
    let ids: Vec<Uuid> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT id FROM collection.runs WHERE status='Queued' AND (waiting_for->>'retry_after' IS NULL OR (waiting_for->>'retry_after')::timestamptz<=now()) ORDER BY created_at",
    ))
    .fetch_all(pool)
    .await?;
    for id in ids {
        crate::delta::dispatch(pool, id)
            .await
            .map_err(|e| anyhow::anyhow!(e.1))?;
    }
    Ok(())
}

pub async fn failed(pool: &PgPool, run: Uuid) -> Result<()> {
    // A frozen plan or staged snapshot still belongs to its failed run even
    // when publication rolled back completely. Letting a waiting job advance
    // that source would invalidate the saved baseline and prevent resume.
    // Release completed work and claims acquired before any durable work.
    sqlx::query(&crate::tenants::sql("DELETE FROM collection.source_claims c WHERE run_id=$1 AND NOT EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'PublishingRun'=$1::text) AND (EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=c.run_id AND b.source_id=c.source_id AND b.status='Committed') OR (NOT EXISTS(SELECT 1 FROM collection.plans p WHERE p.run_id=c.run_id AND p.source_id=c.source_id) AND NOT EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=c.run_id AND b.source_id=c.source_id) AND NOT EXISTS(SELECT 1 FROM collection.input_snapshots i WHERE i.run_id=c.run_id AND i.source_id=c.source_id)))"))
        .bind(run).execute(pool).await?;
    Ok(())
}

pub async fn runnable(pool: &PgPool, run: Uuid) -> Result<bool> {
    let mut tx = pool.begin().await?;
    let imports: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock_shared(724631909)",
    ))
    .fetch_one(&mut *tx)
    .await?;
    if !imports {
        wait(pool, run, "", None, "Waiting for an import to finish").await?;
        return Ok(false);
    }
    let next:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT s.value FROM collection.runs r CROSS JOIN LATERAL jsonb_array_elements_text(r.sources) WITH ORDINALITY s(value,ordinality) WHERE r.id=$1 AND NOT r.reused_sources ? s.value AND NOT EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=r.id AND b.source_id=s.value AND b.status='Committed') ORDER BY s.ordinality LIMIT 1"))
        .bind(run).fetch_optional(pool).await?;
    let Some(source) = next else {
        return Ok(true);
    };
    let free: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(key("source", &source))
    .fetch_one(&mut *tx)
    .await?;
    let owner = owner(pool, &source).await?;
    let other_unfinished:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.source_claims c WHERE c.source_id=$2 AND c.run_id<>$1 AND NOT EXISTS(SELECT 1 FROM collection.batches b WHERE b.run_id=c.run_id AND b.source_id=c.source_id AND b.status='Committed'))"))
        .bind(run).bind(&source).fetch_one(pool).await?;
    if !free || other_unfinished {
        wait(
            pool,
            run,
            &source,
            owner,
            &format!("Waiting for {source} collection"),
        )
        .await?;
        return Ok(false);
    }
    for dep in jira_dependencies(&source) {
        let free: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT pg_try_advisory_xact_lock_shared(hashtextextended($1,0))",
        ))
        .bind(key("publish", dep))
        .fetch_one(&mut *tx)
        .await?;
        if !free {
            wait(
                pool,
                run,
                dep,
                None,
                "Waiting for directory publication before SVR enrichment",
            )
            .await?;
            return Ok(false);
        }
    }
    let frozen: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM collection.input_snapshots WHERE run_id=$1 AND source_id=$2)",
    ))
    .bind(run)
    .bind(&source)
    .fetch_one(pool)
    .await?;
    if frozen {
        return Ok(true);
    }
    for dep in crate::collection_contract::dependencies(&source) {
        let free: bool = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT pg_try_advisory_xact_lock_shared(hashtextextended($1,0))",
        ))
        .bind(key("publish", dep))
        .fetch_one(&mut *tx)
        .await?;
        let complete:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_documents WHERE id=$1 AND metadata->>'collection_status'='Complete')"))
            .bind(dep).fetch_one(pool).await?;
        if !free || !complete {
            wait(
                pool,
                run,
                dep,
                None,
                &format!("Waiting for completed {dep} prerequisite"),
            )
            .await?;
            return Ok(false);
        }
    }
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn failed_snapshot_keeps_resume_ownership() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let run = Uuid::new_v4();
            let waiting = Uuid::new_v4();
            for id in [run, waiting] {
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'ownership-fixture','[\"groups\"]','Queued')"))
                    .bind(id).execute(&pool).await?;
            }
            for source in ["groups", "hydrating", "partial", "completed", "empty", "snapshot_only"] {
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.source_claims(source_id,run_id) VALUES($1,$2)"))
                    .bind(source).bind(run).execute(&pool).await?;
            }
            for source in ["groups", "hydrating", "completed"] {
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids) VALUES($1,$2,now(),'[]','[]')"))
                    .bind(run).bind(source).execute(&pool).await?;
            }
            for (source, status) in [("groups", "Staged"), ("completed", "Committed")] {
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256,status) VALUES($1,$2,'fixture',$3)"))
                    .bind(run).bind(source).bind(status).execute(&pool).await?;
            }
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.partitions(run_id,source_id,object_id,sha256) VALUES($1,'groups','saved-group','fixture')"))
                .bind(run).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('partial','Fixture','Fixture','fixture',jsonb_build_object('PublishingRun',$1::text,'collection_status','Partial'))"))
                .bind(run.to_string()).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.input_snapshots(run_id,source_id,tenant_id,inputs) VALUES($1,'groups','fixture','{}')"))
                .bind(run).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.input_snapshots(run_id,source_id,tenant_id,inputs) VALUES($1,'snapshot_only','fixture','{}')"))
                .bind(run).execute(&pool).await?;
            failed(&pool, run).await?;
            failed(&pool, run).await?;
            for source in ["groups", "hydrating", "partial", "snapshot_only"] {
                assert_eq!(owner(&pool, source).await?, Some(run));
            }
            for source in ["completed", "empty"] {
                assert_eq!(owner(&pool, source).await?, None);
            }
            assert!(!runnable(&pool, waiting).await?, "Waiting Apps must not overtake the saved groups batch");
            assert!(runnable(&pool, run).await?, "The owning Entra run must remain resumable");
            let retained: (i64, i64) = sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.partitions WHERE run_id=$1),(SELECT count(*) FROM collection.batches WHERE run_id=$1 AND source_id='groups' AND status='Staged')"))
                .bind(run).fetch_one(&pool).await?;
            assert_eq!(retained, (1, 1));
            sqlx::query(&crate::tenants::sql("UPDATE collection.batches SET status='Committed' WHERE run_id=$1 AND source_id='groups'"))
                .bind(run).execute(&pool).await?;
            failed(&pool, run).await?;
            assert_eq!(owner(&pool, "groups").await?, None);
            Ok(())
        }).await
    }

    #[test]
    fn history_labels_use_recorded_sources() {
        for (sources, label) in [
            (json!(["svr", "sdhc_guests"]), "Jira"),
            (
                json!(["defender_software_evidence"]),
                "Binary execution evidence",
            ),
            (json!(["users", "groups", "access"]), "Entra"),
            (json!(["enterprise", "provisioning"]), "Applications"),
            (json!(["users", "m365"]), "Entra + M365"),
            (json!([]), "Collection"),
        ] {
            let mut run = json!({"job_group":"Custom","sources":sources});
            describe_run(&mut run);
            assert_eq!(run["job_label"], label);
        }
        let mut run =
            json!({"job_group":"Custom","sources":["users","m365"],"requested_sources":["m365"]});
        describe_run(&mut run);
        assert_eq!(run["job_label"], "M365");
    }
    #[tokio::test]
    async fn workspace_locks_are_distinct() {
        let root = key("source", "users");
        let tenant = crate::tenants::Tenant {
            id: Uuid::new_v4(),
            code: "FIXTURE".into(),
            directory: Uuid::new_v4().to_string(),
            client: Uuid::new_v4().to_string(),
            role: "admin".into(),
            version: 1,
        };
        let target = crate::tenants::in_scope(tenant, async { key("source", "users") }).await;
        assert_ne!(root, target);
        assert_eq!(root, key("source", "users"));
    }

    #[tokio::test]
    #[ignore = "requires isolated SAM_COLLECTOR_TEST_DATABASE_URL and seeded users"]
    async fn scheduler_and_mcp_fixture() -> Result<()> {
        use axum::http::{HeaderMap, StatusCode};
        let pool = PgPool::connect(&std::env::var("SAM_COLLECTOR_TEST_DATABASE_URL")?).await?;
        let app = crate::App {
            pool: pool.clone(),
            auth: "proxy".into(),
            read_only: false,
            source_root: None,
        };
        let mut headers = HeaderMap::new();
        headers.insert("x-auth-request-email", "fixture@example.invalid".parse()?);
        headers.insert("x-auth-request-groups", "asset-admin".parse()?);
        let tools = crate::mcp_platform::tools(&[json!("collection.read")]);
        assert!(tools.iter().any(|v| v["name"] == "collection_jobs"));
        assert!(!tools.iter().any(|v| v["name"] == "queue_collection_job"));
        let plan = crate::mcp_platform::call(
            &app,
            &headers,
            "collection_plan",
            json!({"sources":"users"}),
        )
        .await
        .unwrap();
        assert_eq!(plan["data"]["sources"], json!(["users"]));
        let result = crate::mcp_platform::call(
            &app,
            &headers,
            "queue_collection_job",
            json!({"sources":["users"]}),
        )
        .await
        .unwrap();
        let run = Uuid::parse_str(result["data"]["run_id"].as_str().unwrap())?;
        assert_eq!(result["status"], 202);
        let mut history = Vec::new();
        for _ in 0..31 {
            let id = Uuid::new_v4();
            history.push(id);
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture-history','[]','Succeeded')")).bind(id).execute(&pool).await?;
        }
        let jobs = crate::mcp_platform::call(&app, &headers, "collection_jobs", json!({}))
            .await
            .unwrap();
        assert!(
            jobs["data"]["runs"]
                .as_array()
                .unwrap()
                .iter()
                .any(|r| r["id"] == run.to_string()),
            "Older active jobs must remain visible beyond recent history"
        );
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.runs WHERE id=ANY($1)",
        ))
        .bind(history)
        .execute(&pool)
        .await?;
        let mut imports = pool.begin().await?;
        sqlx::query(&crate::tenants::sql(
            "SELECT pg_advisory_xact_lock(724631909)",
        ))
        .execute(&mut *imports)
        .await?;
        assert!(!runnable(&pool, run).await?);
        imports.rollback().await?;
        assert!(runnable(&pool, run).await?);
        let mut lock = pool.begin().await?;
        assert!(run_lock(&mut lock, run).await?);
        let result =
            crate::mcp_platform::call(&app, &headers, "resume_collection_job", json!({"id":run}))
                .await;
        assert_eq!(result.unwrap_err().0, StatusCode::CONFLICT);
        // Another run's lock must not prevent resume.
        lock.rollback().await?;
        let mut other = pool.begin().await?;
        assert!(run_lock(&mut other, Uuid::new_v4()).await?);
        crate::mcp_platform::call(&app, &headers, "resume_collection_job", json!({"id":run}))
            .await
            .unwrap();
        other.rollback().await?;
        let detail = crate::mcp_platform::call(&app, &headers, "collection_job", json!({"id":run}))
            .await
            .unwrap();
        assert_eq!(detail["data"]["run"]["job_group"], "Entra");
        headers.insert("x-auth-request-groups", "asset-viewer".parse()?);
        crate::mcp_platform::call(&app, &headers, "collection_jobs", json!({}))
            .await
            .unwrap();
        // Even an explicit write capability cannot bypass the administrator role.
        sqlx::query(&crate::tenants::sql("INSERT INTO permission_policies(subject_type,subject,permissions,updated_by) VALUES('user','fixture@example.invalid','[\"collection.read\",\"collection.write\"]','fixture')")).execute(&pool).await?;
        for (name, args) in [
            ("queue_collection_job", json!({"sources":["users"]})),
            ("resume_collection_job", json!({"id":run})),
        ] {
            assert_eq!(
                crate::mcp_platform::call(&app, &headers, name, args)
                    .await
                    .unwrap_err()
                    .0,
                StatusCode::FORBIDDEN
            );
        }
        sqlx::query(&crate::tenants::sql("DELETE FROM permission_policies WHERE subject_type='user' AND subject='fixture@example.invalid'")).execute(&pool).await?;
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM collection.runs WHERE id=$1",
        ))
        .bind(run)
        .execute(&pool)
        .await?;
        Ok(())
    }
}
