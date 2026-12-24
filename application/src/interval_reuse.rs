//! Frozen accepted interval references; no historical payload replay on reuse.
use crate::collection_contract::text;
use anyhow::{ensure, Result};
use serde_json::Value;
use sqlx::PgPool;

pub async fn accepted(pool: &PgPool, source: &str, tenant: &str) -> Result<Vec<Value>> {
    Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT r.metadata || jsonb_build_object('_ReuseHash',r.payload_hash,'_ReuseGeneration',d.imported_at::text) FROM source_interval_index r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id=$1 AND r.tenant_id=$2 AND r.retired_at IS NULL AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'tenant_id'=$2"))
 .bind(source).bind(tenant).fetch_all(pool).await?)
}

pub async fn verify(
    pool: &PgPool,
    source: &str,
    tenant: &str,
    id: &str,
    reference: &Value,
) -> Result<()> {
    ensure!(
        [
            crate::binary_evidence::SOURCE,
            crate::peripherals::SOURCE,
            crate::identity_logons::SOURCE,
            crate::identity_logons::QUERIES,
            crate::defender::ENDPOINT
        ]
        .contains(&source)
            && reference["Kind"] == "Day",
        "Invalid accepted interval reference"
    );
    let matched:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_interval_index r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id=$1 AND r.tenant_id=$2 AND r.object_id=$3 AND r.retired_at IS NULL AND r.payload_hash=$4 AND d.imported_at::text=$5 AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'tenant_id'=$2)"))
 .bind(source).bind(tenant).bind(id).bind(text(reference,"_ReuseHash")).bind(text(reference,"_ReuseGeneration")).fetch_one(pool).await?;
    ensure!(
        matched,
        "Accepted interval changed after planning; start a new run"
    );
    Ok(())
}

/// Keep the existing per-partition file/hash receipt contract while reusing
/// accepted evidence by indexed identity. Never hydrate or compare its children.
pub async fn checkpoint(
    pool: &PgPool,
    run: uuid::Uuid,
    source: &str,
    tenant: &str,
    id: &str,
    reference: &Value,
    path: &std::path::Path,
) -> Result<()> {
    use sha2::{Digest, Sha256};
    use std::io::Write;
    verify(pool, source, tenant, id, reference).await?;
    let cached:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT sha256 FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id=$3"))
 .bind(run).bind(source).bind(id).fetch_optional(pool).await?;
    if let Some(hash) = cached {
        let bytes = std::fs::read(path)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == hash,
            "Hydration partition hash mismatch"
        );
        let cached: Value = serde_json::from_slice(&bytes)?;
        if let Some(saved) = cached.get("_AcceptedPartition") {
            ensure!(
                saved == reference,
                "Accepted partition reference differs from the frozen plan"
            );
        } else {
            // Older workers saved the full partition. The durable file hash remains
            // mandatory; verify its metadata against the same frozen interval.
            let mut saved = cached
                .get(id)
                .cloned()
                .ok_or_else(|| anyhow::anyhow!("Accepted partition missing from saved file"))?;
            if let Some(object) = saved.as_object_mut() {
                for key in ["Binaries", "Peripherals", "Endpoint", "Events"] {
                    object.remove(key);
                }
            }
            let mut expected = reference.clone();
            if let Some(object) = expected.as_object_mut() {
                object.remove("_ReuseHash");
                object.remove("_ReuseGeneration");
            }
            ensure!(
                saved == expected,
                "Accepted partition metadata differs from the frozen plan"
            );
        }
        return Ok(());
    }
    let mut bytes = serde_json::to_vec(&serde_json::json!({"_AcceptedPartition":reference}))?;
    bytes.push(b'\n');
    let temporary = path.with_extension("partial");
    let mut file = std::fs::File::create(&temporary)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    drop(file);
    if path.exists() {
        std::fs::remove_file(path)?;
    }
    std::fs::rename(&temporary, path)?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.partitions(run_id,source_id,object_id,sha256) VALUES($1,$2,$3,$4)",
    ))
    .bind(run)
    .bind(source)
    .bind(id)
    .bind(format!("{:x}", Sha256::digest(&bytes)))
    .execute(pool)
    .await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn compact_interval_reuse_preserves_evidence_and_receipts() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
   sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
   crate::schema_bootstrap::run_migrations(&pool).await?;
   let source=crate::binary_evidence::SOURCE;
   let tenant="reuse-fixture";
   let run=uuid::Uuid::new_v4();
   sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'fixture','fixture','fixture',$2)"))
    .bind(source).bind(json!({"tenant_id":tenant,"collection_status":"Complete"})).execute(&pool).await?;
   sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')"))
    .bind(run).bind(json!([source])).execute(&pool).await?;
   let payload=json!({"Id":"day","Kind":"Day","Source":source,"Bucket":0,"Domains":["bucket-0"],"WindowStart":"2026-11-20T00:00:00Z","WindowEnd":"2026-11-21T00:00:00Z","Binaries":(0..10000).map(|i|json!({"DeviceId":"device","FileName":format!("file-{i}"),"SHA256":format!("{i:064x}")})).collect::<Vec<_>>()});
   sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES($1,'Resources',1,$2,'day',$3)"))
    .bind(source).bind(tenant).bind(&payload).execute(&pool).await?;
   let raw_hash:String=sqlx::query_scalar(&crate::tenants::sql("SELECT md5(data::text) FROM source_records WHERE source_id=$1 AND object_id='day'"))
    .bind(source).fetch_one(&pool).await?;
   // Exercise the upgrade seed against already-retained payloads, not just
   // trigger inserts into an empty database.
   let mut upgrade=pool.begin().await?;
   sqlx::raw_sql(&crate::tenants::sql("DROP TRIGGER source_interval_insert ON source_records; DROP TRIGGER source_interval_update ON source_records; DROP TABLE source_interval_index;")).execute(&mut *upgrade).await?;
   sqlx::raw_sql(&crate::tenants::sql(include_str!("interval_index.sql"))).execute(&mut *upgrade).await?;
   upgrade.commit().await?;
   let refs=accepted(&pool,source,tenant).await?;
   ensure!(refs.len()==1 && refs[0]["_ReuseHash"]==raw_hash && refs[0].get("Binaries").is_none(),"Compact index lost identity or copied payload");
   let reference=&refs[0];
   let started=std::time::Instant::now();
   for _ in 0..20 {let _:String=sqlx::query_scalar(&crate::tenants::sql("SELECT md5(data::text) FROM source_records WHERE source_id=$1 AND object_id='day'")).bind(source).fetch_one(&pool).await?;}
   let raw_elapsed=started.elapsed();let started=std::time::Instant::now();
   for _ in 0..20 {verify(&pool,source,tenant,"day",reference).await?;}
   println!("Local 10,000-observation fixture, 20 validations: raw hash {:?}, compact reference {:?}",raw_elapsed,started.elapsed());

   verify(&pool,source,tenant,"day",reference).await?;
   ensure!(verify(&pool,source,"wrong-tenant","day",reference).await.is_err(),"Tenant isolation failed");
   let mut tampered=reference.clone();tampered["_ReuseHash"]=json!("wrong");
   ensure!(verify(&pool,source,tenant,"day",&tampered).await.is_err(),"Payload hash guard missing");
   tampered=reference.clone();tampered["_ReuseGeneration"]=json!("old-generation");
   ensure!(verify(&pool,source,tenant,"day",&tampered).await.is_err(),"Generation guard missing");
   let root=std::env::temp_dir().join(format!("sam-reuse-{run}"));std::fs::create_dir(&root)?;
   let path=root.join("partition.jsonl");
   let result:Result<()>=async {
    checkpoint(&pool,run,source,tenant,"day",reference,&path).await?;
    let bytes=std::fs::read(&path)?;
    ensure!(bytes.len()<2048,"Reuse copied raw historical evidence into staging");
    checkpoint(&pool,run,source,tenant,"day",reference,&path).await?;
    let receipts:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.partitions WHERE run_id=$1"))
     .bind(run).fetch_one(&pool).await?;
    ensure!(receipts==1 && bytes==std::fs::read(&path)?,"Resume rewrote receipt or file");
    std::fs::write(&path,b"tampered")?;
    ensure!(checkpoint(&pool,run,source,tenant,"day",reference,&path).await.is_err(),"Resume accepted corrupt file");
    std::fs::write(&path,&bytes)?;
    // Accept an already-checkpointed full payload from an older worker without
    // rewriting its receipt or its file; still reject a corrupt durable hash.
    use sha2::{Digest,Sha256};
    let legacy=serde_json::to_vec(&json!({"day":payload}))?;
    std::fs::write(&path,&legacy)?;
    sqlx::query(&crate::tenants::sql("UPDATE collection.partitions SET sha256=$2 WHERE run_id=$1"))
      .bind(run).bind(format!("{:x}",Sha256::digest(&legacy))).execute(&pool).await?;
    checkpoint(&pool,run,source,tenant,"day",reference,&path).await?;
    ensure!(std::fs::read(&path)?==legacy,"Legacy checkpoint was rewritten");
    Ok(())
   }.await;
   std::fs::remove_dir_all(&root)?;result?;
   sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=jsonb_set(metadata,'{collection_status}','\"Partial\"') WHERE id=$1")).bind(source).execute(&pool).await?;
   ensure!(verify(&pool,source,tenant,"day",reference).await.is_err(),"Partial source was treated as complete");
   sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=jsonb_set(metadata,'{collection_status}','\"Complete\"') WHERE id=$1")).bind(source).execute(&pool).await?;
   // Committed update/retirement must atomically invalidate the old reference.
   let mut tx=pool.begin().await?;
   sqlx::query(&crate::tenants::sql("UPDATE source_records SET data=jsonb_set(data,'{Binaries,0,FileName}','\"changed\"') WHERE source_id=$1 AND object_id='day'"))
    .bind(source).execute(&mut *tx).await?;
   let changed:String=sqlx::query_scalar(&crate::tenants::sql("SELECT payload_hash FROM source_interval_index WHERE source_id=$1"))
    .bind(source).fetch_one(&mut *tx).await?;
   ensure!(changed!=raw_hash,"Index was not changed in the evidence transaction");
   tx.rollback().await?;
   verify(&pool,source,tenant,"day",reference).await?;
   sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=clock_timestamp() WHERE source_id=$1"))
    .bind(source).execute(&pool).await?;
   ensure!(verify(&pool,source,tenant,"day",reference).await.is_err(),"Retired interval remains reusable");
   let raw:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_records WHERE source_id=$1 AND object_id='day'"))
    .bind(source).fetch_one(&pool).await?;
   ensure!(raw==payload,"Reuse or rollback changed accepted evidence");
   Ok(())
  }).await
    }
}
