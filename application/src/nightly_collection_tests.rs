use super::*;

#[test]
fn scenarios_match_manual_presets() {
    let javascript = include_str!("../web/delta.js");
    for scenario in SCENARIOS {
        let job = crate::job_scheduler::defaults()
            .jobs
            .into_iter()
            .find(|j| j.id == scenario.id)
            .unwrap();
        assert_eq!(job.label, scenario.label);
        assert_eq!(job.schedule.delay_minutes, (scenario.hour - 1) * 60);
        assert_eq!(job.command.arguments["sources"], json!(scenario.sources));
        assert_eq!(job.command.arguments["depends_on"], json!(scenario.parents));
        let sources = serde_json::to_string(scenario.sources)
            .unwrap()
            .replace('"', "'");
        assert!(
            javascript.contains(&format!("sources:{sources}")),
            "{} manual/nightly sources differ",
            scenario.id
        );
    }
}

#[tokio::test]
async fn other_workspaces_cannot_use_root_schedule() -> Result<()> {
    let pool = sqlx::postgres::PgPoolOptions::new()
        .connect_lazy("postgres://unused:unused@localhost/unused")?;
    let tenant = crate::tenants::Tenant {
        id: Uuid::new_v4(),
        code: "FIXTURE".into(),
        directory: Uuid::new_v4().to_string(),
        client: Uuid::new_v4().to_string(),
        role: "admin".into(),
        version: 1,
    };
    crate::tenants::in_scope(tenant, async {
        assert!(reconcile(&pool).await.is_err());
        assert_eq!(status(&pool).await?, Value::Null);
        Ok::<_, anyhow::Error>(())
    })
    .await
}

async fn id(pool: &PgPool, scenario: &str) -> Result<Uuid> {
    Ok(sqlx::query_scalar(&crate::tenants::sql(
        "SELECT run_id FROM collection.nightly_slots WHERE scenario=$1 ORDER BY day DESC LIMIT 1",
    ))
    .bind(scenario)
    .fetch_one(pool)
    .await?)
}
async fn exists(pool: &PgPool, scenario: &str) -> Result<bool> {
    Ok(sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM collection.runs WHERE id=$1)",
    ))
    .bind(id(pool, scenario).await?)
    .fetch_one(pool)
    .await?)
}
async fn finish(pool: &PgPool, run: Uuid, status: &str) -> Result<()> {
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET status=$2,completed_at=now() WHERE id=$1",
    ))
    .bind(run)
    .bind(status)
    .execute(pool)
    .await?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
async fn nightly_restart_dependencies_and_windows() -> Result<()> {
    crate::schema_bootstrap::test_database(|pool| async move {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let at = |s: &str| s.parse::<DateTime<Utc>>().unwrap();
        let one = at("2026-11-20T07:00:00Z");
        dispatch(&pool, at("2026-11-20T06:59:59Z")).await?;
        assert_eq!(status(&pool).await?["slots"],json!([]));
        dispatch(&pool, one).await?;
        assert!(!exists(&pool,"entra").await?);
        let first = id(&pool,"entra").await?;
        assert!(status(&pool).await?["slots"].as_array().unwrap().iter().any(|s|s["message"].as_str().is_some_and(|m|m.starts_with("Could not queue Entra"))));
        for source in SCENARIOS.iter().flat_map(|s|s.sources).collect::<std::collections::BTreeSet<_>>() {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$1,$1,24) ON CONFLICT DO NOTHING"))
                .bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'fixture',$2) ON CONFLICT(id) DO UPDATE SET metadata=excluded.metadata"))
                .bind(source).bind(json!({"tenant_id":"11111111-1111-4111-8111-111111111111","collection_contract_version":2,"collection_status":"Complete"})).execute(&pool).await?;
        }
        let retry = one + chrono::Duration::minutes(16);
        let (a,b)=tokio::join!(dispatch(&pool,retry),dispatch(&pool,retry));a?;b?;
        assert_eq!(id(&pool,"entra").await?,first);
        assert!(exists(&pool,"entra").await?);
        assert!(!exists(&pool,"apps").await?);
        assert!(!exists(&pool,"m365").await?);
        assert!(!exists(&pool,"devices").await?);
        finish(&pool, first,"Failed").await?;
        dispatch(&pool,retry).await?;
        assert!(!exists(&pool,"devices").await?);
        finish(&pool, first,"Succeeded").await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.change_counts(run_id,source_id,change_type,count) VALUES($1,'users','Added',3),($1,'users','Changed',7)")).bind(first).execute(&pool).await?;
        let summary=status(&pool).await?;
        let slot=summary["slots"].as_array().unwrap().iter().find(|s|s["scenario"]=="entra").unwrap();
        assert_eq!(slot["changes"]["Added"],3);assert_eq!(slot["changes"]["Changed"],7);
        assert!(!slot["created_at"].is_null());assert!(slot["completed_at"].is_null());assert_eq!(slot["status"],"Running");

        dispatch(&pool,retry).await?;
        assert!(!exists(&pool,"devices").await?,"Uncreated authority follow-ups must block Devices");
        assert!(!exists(&pool,"identity").await?,"Identity waits for Entra authority follow-ups");
        for _ in 0..2 {
            let followup=crate::enhancements::next(&pool).await?.unwrap();
            finish(&pool,followup,"Succeeded").await?;
        }
        dispatch(&pool,retry).await?;
        assert!(!exists(&pool,"devices").await?,"Devices must also wait for Apps");
        assert!(exists(&pool,"identity").await?);
        let identity=id(&pool,"identity").await?;
        finish(&pool,identity,"Failed").await?;
        dispatch(&pool,at("2026-11-20T08:00:00Z")).await?;
        assert!(exists(&pool,"apps").await?,"Identity failure must not block independent Apps collection");
        finish(&pool,identity,"Succeeded").await?;
        dispatch(&pool,at("2026-11-20T08:00:00Z")).await?;
        assert!(exists(&pool,"apps").await?);
        assert!(!exists(&pool,"jira").await?);
        dispatch(&pool,at("2026-11-20T09:00:00Z")).await?;
        assert!(exists(&pool,"m365").await?,"Independent M365 must not wait for Devices");
        assert!(!exists(&pool,"binary").await?,"Binary must wait for the full chain");
        finish(&pool,id(&pool,"apps").await?,"Succeeded").await?;
        dispatch(&pool,at("2026-11-20T09:00:30Z")).await?;
        // A legacy Apps follow-up remains owned and visibly failed. It must not
        // make successful primary application inputs unavailable to other jobs.
        let endpoint=Uuid::new_v4();
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,requested_sources,status) VALUES($1,'legacy fixture',$2,$2,'Failed')"))
            .bind(endpoint).bind(json!(["defender_endpoint"])).execute(&pool).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.enhancements(parent_run,source_id,child_run) VALUES($1,'defender_endpoint',$2)"))
            .bind(id(&pool,"apps").await?).bind(endpoint).execute(&pool).await?;
        let failed=status(&pool).await?;
        assert!(failed["slots"].as_array().unwrap().iter().any(|s|s["scenario"]=="apps" && s["status"]=="Failed"));
        assert!(parent_ready(&pool,one.date_naive(),"apps").await?);
        assert!(!exists(&pool,"endpoint").await?,"Endpoint waits for binary; core collection does not wait for Endpoint");

        dispatch(&pool,at("2026-11-20T09:01:00Z")).await?;
        assert!(exists(&pool,"devices").await?);
        let device=id(&pool,"devices").await?;
        // Crash after enqueue committed, before slot acknowledgement.
        sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_slots SET state='Waiting' WHERE run_id=$1"))
            .bind(device).execute(&pool).await?;
        dispatch(&pool,at("2026-11-20T09:01:01Z")).await?;
        assert_eq!(id(&pool,"devices").await?,device);
        assert!(status(&pool).await?["slots"].as_array().unwrap().iter().any(|s|s["scenario"]=="jira" && s["message"].as_str().is_some_and(|m|m.contains("Configure Jira"))),"Jira configuration failure must be visible: {}",status(&pool).await?);
        sqlx::query(&crate::tenants::sql("INSERT INTO jira_connector(id,configuration,version,actor) VALUES('DSUS',$1,1,'fixture')"))
            .bind(json!({"site":"https://fixture.atlassian.net","email":"fixture@example.com","jql":"project = ITSEC","vault_name":"fixture-vault","secret_name":"fixture-token","fields":{}}))
            .execute(&pool).await?;
        dispatch(&pool,at("2026-11-20T09:17:00Z")).await?;
        assert!(exists(&pool,"jira").await?);
        let jira=id(&pool,"jira").await?;
        let requested:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT requested_sources FROM collection.runs WHERE id=$1"))
            .bind(jira).fetch_one(&pool).await?;
        assert_eq!(requested,json!(["svr","sdhc_guests"]));
        let frozen:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT config_version FROM jira_run_configs WHERE run_id=$1"))
            .bind(jira).fetch_one(&pool).await?;
        assert_eq!(frozen,1);
        finish(&pool,jira,"Succeeded").await?;
        finish(&pool,id(&pool,"m365").await?,"Succeeded").await?;
        dispatch(&pool,at("2026-11-20T20:00:00Z")).await?;
        assert!(!exists(&pool,"binary").await?,"Binary must still wait for Devices after the overnight start window");
        // Prior-day Devices stays active: no second Entra chain.
        dispatch(&pool,at("2026-11-21T07:00:00Z")).await?;
        assert!(!exists(&pool,"entra").await?);
        assert_ne!(id(&pool,"entra").await?,first);
        finish(&pool,device,"Succeeded").await?;
        dispatch(&pool,at("2026-11-21T07:01:00Z")).await?;
        let binary:Uuid=sqlx::query_scalar(&crate::tenants::sql("SELECT run_id FROM collection.nightly_slots WHERE scenario='binary' AND day='2026-11-20'")).fetch_one(&pool).await?;
        let binary_exists:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM collection.runs WHERE id=$1)")).bind(binary).fetch_one(&pool).await?;
        assert!(!binary_exists,"An unstarted old slot must not replay the previous day's chain");
        dispatch(&pool,at("2026-11-21T07:02:00Z")).await?;
        assert!(exists(&pool,"entra").await?);
        dispatch(&pool,at("2026-11-21T12:00:00Z")).await?;
        assert!(!exists(&pool,"apps").await?);
        assert!(status(&pool).await?["slots"].as_array().unwrap().iter().any(|s|s["scenario"]=="apps" && s["status"]=="Skipped"));
        // Afternoon deployment does not create overdue jobs.
        dispatch(&pool,at("2026-11-22T20:00:00Z")).await?;
        let days:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(DISTINCT day) FROM collection.nightly_slots"))
            .fetch_one(&pool).await?;
        assert_eq!(days,2);
        // Both repeated 01:00 occurrences reserve the same daily identities.
        reserve(&pool,at("2026-11-01T06:01:00Z")).await?;
        reserve(&pool,at("2026-11-01T07:01:00Z")).await?;
        let count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.nightly_slots WHERE day='2026-11-01'"))
            .fetch_one(&pool).await?;
        assert_eq!(count,SCENARIOS.len() as i64);
        reserve(&pool,at("2027-03-14T07:01:00Z")).await?;
        let starts:Vec<DateTime<Utc>>=sqlx::query_scalar(&crate::tenants::sql("SELECT not_before FROM collection.nightly_slots WHERE day='2027-03-14' AND scenario IN ('apps','m365') ORDER BY scenario"))
            .fetch_all(&pool).await?;
        assert_eq!(starts,vec![at("2027-03-14T08:00:00Z"),at("2027-03-14T09:00:00Z")],"Spring transition keeps one elapsed hour between root starts");
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
async fn legacy_endpoint_recovery_does_not_block_next_core_chain() -> Result<()> {
    crate::schema_bootstrap::test_database(|pool| async move {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let parent=Uuid::new_v4(); let child=Uuid::new_v4();
        let day="2026-12-13".parse::<chrono::NaiveDate>().unwrap();
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,requested_sources,status) VALUES($1,'fixture','[\"enterprise\"]','[\"enterprise\"]','Succeeded'),($2,'fixture','[\"defender_endpoint\"]','[\"defender_endpoint\"]','Running')"))
            .bind(parent).bind(child).execute(&pool).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.nightly_slots(day,scenario,run_id,not_before,expires_at,state) VALUES('2026-12-07','apps',$1,now(),now(),'Queued')"))
            .bind(parent).execute(&pool).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.enhancements(parent_run,source_id,child_run) VALUES($1,'defender_endpoint',$2)"))
            .bind(parent).bind(child).execute(&pool).await?;
        for name in ["entra","identity","apps","m365","devices","jira","binary"] {
            let scenario=SCENARIOS.iter().find(|s|s.id==name).unwrap();
            assert!(!overlap(&pool,scenario,day).await?,"Legacy Endpoint must not block {name}");
        }
        let endpoint=SCENARIOS.iter().find(|s|s.id=="endpoint").unwrap();
        assert_eq!(endpoint.parents,&["binary"]);
        assert!(overlap(&pool,endpoint,day).await?,"Endpoint must retain its single-writer protection");
        finish(&pool,child,"Failed").await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.source_claims(source_id,run_id) VALUES('defender_endpoint',$1)"))
            .bind(child).execute(&pool).await?;
        assert!(overlap(&pool,endpoint,day).await?,"Failed owner still fences new Endpoint work");
        assert!(!overlap(&pool,SCENARIOS.iter().find(|s|s.id=="apps").unwrap(),day).await?);
        let retained: String=sqlx::query_scalar(&crate::tenants::sql("SELECT status FROM collection.runs WHERE id=$1")).bind(child).fetch_one(&pool).await?;
        assert_eq!(retained,"Failed");
        // A new Endpoint reservation waits for binary, then still waits for
        // its failed owner. Completing that owner admits exactly one new run.
        let at="2026-12-13T09:00:00Z".parse::<DateTime<Utc>>().unwrap();
        reserve(&pool,at).await?;
        assert!(!parent_ready(&pool,day,"binary").await?);
        let binary=id(&pool,"binary").await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,requested_sources,status) VALUES($1,'fixture','[\"defender_software_evidence\"]','[\"defender_software_evidence\"]','Succeeded')"))
            .bind(binary).execute(&pool).await?;
        assert!(parent_ready(&pool,day,"binary").await?);
        dispatch(&pool,at).await?;
        assert!(!exists(&pool,"endpoint").await?);
        for source in SCENARIOS.iter().flat_map(|s|s.sources).collect::<std::collections::BTreeSet<_>>() {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$1,$1,24) ON CONFLICT DO NOTHING"))
                .bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'fixture',$2) ON CONFLICT DO NOTHING"))
                .bind(source).bind(json!({"tenant_id":"11111111-1111-4111-8111-111111111111","collection_contract_version":2,"collection_status":"Complete"})).execute(&pool).await?;
        }
        finish(&pool,child,"Succeeded").await?;
        dispatch(&pool,at+chrono::Duration::minutes(1)).await?;
        assert!(exists(&pool,"endpoint").await?,"Completed owner and binary admit the final Endpoint lane");
        let endpoint_run=id(&pool,"endpoint").await?;
        dispatch(&pool,at+chrono::Duration::minutes(2)).await?;
        assert_eq!(id(&pool,"endpoint").await?,endpoint_run);
        Ok(())
    }).await
}
