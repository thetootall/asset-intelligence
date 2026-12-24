use super::*;

#[tokio::test]
#[ignore = "requires disposable PostgreSQL and DELTA_DIRECTORY"]
async fn cross_day_publication_preserves_files_and_resume_receipts() -> Result<()> {
    crate::schema_bootstrap::test_database(|pool| async move {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let run=Uuid::new_v4();
        let root=crate::tenants::staging_root()?.join(run.to_string());
        std::fs::create_dir_all(&root)?;
        let result=async {
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,created_at) VALUES($1,'fixture','[\"access\"]','2026-12-02T01:00:00Z')")).bind(run).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('access','Activity','fixture','fixture','{}')")).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,'access','fixture')")).bind(run).execute(&pool).await?;
            let first=json!({"Id":"cross-day","AppId":"app","UserId":"user","Date":"2026-11-30","CreatedDateTime":"2026-11-30T23:59:59Z","IsInteractive":true,"Successful":false});
            let mut next=first.clone(); next["Date"]=json!("2026-12-01"); next["CreatedDateTime"]=json!("2026-12-01T00:00:01Z");next["Successful"]=json!(true);
            let mut files=Vec::new();
            for event in [&first,&next] {
                let day=text(event,"Date");
                let bytes=serde_json::to_vec(&json!([event]))?;
                let hash=format!("{:x}",Sha256::digest(&bytes));
                let path=root.join(format!("access-{day}.jsonl"));
                std::fs::write(&path,&bytes)?;
                files.push((path,bytes));
                sqlx::query(&crate::tenants::sql("INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,'access',$2,$3)"))
                    .bind(run).bind(day).bind(hash).execute(&pool).await?;
            }
            // Model the older observation already accepted before its revision.
            let mut tx=pool.begin().await?;
            crate::collection_store::put(&mut tx,run,"access","SignInEvents","fixture",&[crate::collection_store::row("cross-day","app",1,&first)]).await?;
            tx.commit().await?;
            for _ in 0..2 {
                let result=publish_events(&pool,run,"fixture").await?;
                assert_eq!(result["ThirtyDayInteractiveSignInEventCount"],1);
                let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='access' AND collection='SignInEvents'")).fetch_all(&pool).await?;
                assert_eq!(rows.len(),1);
                assert_eq!(rows[0]["Date"],"2026-12-01");
                assert_eq!(rows[0]["PreviousObservations"],json!([first]));
                let versions:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.record_versions WHERE source_id='access'")).fetch_one(&pool).await?;
                assert_eq!(versions,1,"Resume must not republish unchanged evidence");
            }
            for (path,bytes) in files { assert_eq!(std::fs::read(path)?,bytes,"Recovery must not rewrite staged evidence"); }
            Ok(())
        }.await;
        std::fs::remove_dir_all(root)?;
        result
    }).await
}
