use super::*;
use anyhow::Result;
use axum::{
    body::{to_bytes, Body},
    http::Request,
};
use tower::ServiceExt;
use uuid::Uuid;

async fn http(
    app: &App,
    method: &str,
    role: &str,
    verified: bool,
    body: Value,
    path: &str,
) -> (StatusCode, Value) {
    let mut request = Request::builder()
        .uri(path)
        .method(method)
        .header("x-auth-request-email", "scheduler-fixture@example.test")
        .header("x-auth-request-groups", format!("asset-{role}"))
        .header("content-type", "application/json");
    if verified {
        request = request.header("x-requested-with", "software-asset-manager");
    }
    let response = routes()
        .with_state(app.clone())
        .oneshot(request.body(Body::from(body.to_string())).unwrap())
        .await
        .unwrap();
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
    (status, serde_json::from_slice(&bytes).unwrap())
}

#[tokio::test]
#[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
async fn scheduler_admin_migration_edit_pause_and_frozen_occurrences() -> Result<()> {
    crate::schema_bootstrap::test_database(|pool| async move {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
        let mut initial = sqlx::migrate!("./migrations");
        initial.migrations = initial.iter().filter(|m| m.version < 85).cloned().collect::<Vec<_>>().into();
        initial.run(&pool).await?;
        let legacy = Uuid::new_v4();
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.nightly_slots(day,scenario,run_id,not_before,expires_at) VALUES('2026-12-15','entra',$1,'2026-12-15T07:00:00Z','2026-12-15T12:00:00Z')"))
            .bind(legacy).execute(&pool).await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let app = App {pool:pool.clone(),auth:"proxy".into(),read_only:false,source_root:None};
        for role in ["viewer","editor"] {
            assert_eq!(http(&app,"GET",role,true,Value::Null,"/api/scheduler").await.0,StatusCode::FORBIDDEN);
        }
        let (code,saved) = http(&app,"GET","admin",true,Value::Null,"/api/scheduler").await;
        assert_eq!(code,StatusCode::OK,"{saved}"); assert_eq!(saved["version"],1);
        let frozen:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT definition FROM collection.nightly_slots WHERE run_id=$1"))
            .bind(legacy).fetch_one(&pool).await?;
        assert_eq!(frozen,json!(scheduler::defaults().jobs[0]));
        let mut config=scheduler::defaults();
        scheduler::validate(&pool,&config).await?;
        config.jobs[0].label="New label".into();config.jobs[0].enabled=false;
        let change=json!({"version":1,"reason":"Pause Entra for review","configuration":config});
        assert_eq!(http(&app,"PUT","admin",true,change.clone(),"/api/scheduler").await.0,StatusCode::SERVICE_UNAVAILABLE,"Do not accept JSON edits while the old collector still owns scheduling");
        scheduler::tick(&pool,"2026-12-15T06:59:00Z".parse()?,false).await?;
        assert_eq!(http(&app,"PUT","admin",false,change.clone(),"/api/scheduler").await.0,StatusCode::FORBIDDEN);
        let readonly=App{read_only:true,..app.clone()};
        assert_eq!(http(&readonly,"PUT","admin",true,change.clone(),"/api/scheduler").await.0,StatusCode::FORBIDDEN);
        let (code,result)=http(&app,"POST","admin",true,change.clone(),"/api/scheduler/preview").await;
        assert_eq!(code,StatusCode::OK,"{result}");
        let (a,b)=tokio::join!(http(&app,"PUT","admin",true,change.clone(),"/api/scheduler"),http(&app,"PUT","admin",true,change.clone(),"/api/scheduler"));
        assert!((a.0==StatusCode::OK && b.0==StatusCode::CONFLICT)||(b.0==StatusCode::OK && a.0==StatusCode::CONFLICT),"{a:?} {b:?}");
        let audit:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM audit WHERE entity_type='scheduler'")).fetch_one(&pool).await?;
        assert_eq!(audit,1);
        let now="2026-12-15T07:01:00Z".parse()?;
        scheduler::tick(&pool,now,true).await?;
        let observed=http(&app,"GET","admin",true,Value::Null,"/api/scheduler").await.1;
        assert_eq!(observed["deployment_enabled"],true,"Web reads the collector's observed deployment switch, not its own environment");
        assert_eq!(observed["effective_enabled"],true);
        let state:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(s) FROM collection.nightly_slots s WHERE run_id=$1")).bind(legacy).fetch_one(&pool).await?;
        assert_eq!(state["definition"],frozen);assert_eq!(state["configuration_version"],1);assert_eq!(state["state"],"Waiting");
        assert!(state["message"].as_str().unwrap().contains("paused"));
        // Restore enabled: same daily ID, still the original definition.
        config.jobs[0].enabled=true;
        let change=json!({"version":2,"reason":"Resume scheduling","configuration":config});
        assert_eq!(http(&app,"PUT","admin",true,change,"/api/scheduler").await.0,StatusCode::OK);
        scheduler::tick(&pool,now,true).await?;
        let row:(Uuid,Value)=sqlx::query_as(&crate::tenants::sql("SELECT run_id,definition FROM collection.nightly_slots WHERE day='2026-12-15' AND scenario='entra'")).fetch_one(&pool).await?;
        assert_eq!(row,(legacy,frozen));
        // Deployment kill switch takes precedence over enabled JSON.
        scheduler::tick(&pool,"2026-12-16T07:01:00Z".parse()?,false).await?;
        let count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.nightly_slots WHERE day='2026-12-16'")).fetch_one(&pool).await?;
        assert_eq!(count,0);
        // A second registered command exercises the unchanged generic dispatcher.
        // Its opaque parameters contain no collector sources or provider policy.
        let mut fixture = scheduler::defaults().jobs.remove(0);
        fixture.id="opaque-command".into();
        fixture.command.name="fixture.record".into();
        fixture.command.arguments=json!({"message":"hello","parameters":[1,true,{"nested":"value"}]});
        let cfg=scheduler::Configuration{schema_version:1,enabled:true,jobs:vec![fixture.clone()]};
        let change=json!({"version":3,"reason":"Exercise opaque command","configuration":cfg});
        assert_eq!(http(&app,"PUT","admin",true,change,"/api/scheduler").await.0,StatusCode::OK);
        let at="2026-12-16T07:01:00Z".parse()?;
        let (a,b)=tokio::join!(scheduler::tick(&pool,at,true),scheduler::tick(&pool,at,true)); a?; b?;
        let recorded:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT after_data FROM audit WHERE entity_type='scheduler-fixture'")).fetch_all(&pool).await?;
        assert_eq!(recorded,vec![fixture.command.arguments.clone()]);
        sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_slots SET state='Waiting' WHERE scenario='opaque-command'")).execute(&pool).await?;
        scheduler::tick(&pool,"2026-12-16T13:00:00Z".parse()?,true).await?;
        let count:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM audit WHERE entity_type='scheduler-fixture'")).fetch_one(&pool).await?;
        assert_eq!(count,1,"Recovery after acceptance cannot dispatch twice, even after expiry");
        let tenant=crate::tenants::Tenant{id:Uuid::new_v4(),code:"FIXTURE".into(),directory:Uuid::new_v4().to_string(),client:Uuid::new_v4().to_string(),role:"admin".into(),version:1};
        crate::tenants::in_scope(tenant,async { assert_eq!(http(&app,"GET","admin",true,Value::Null,"/api/scheduler").await.0,StatusCode::FORBIDDEN); }).await;
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
async fn scheduler_validation_and_job_backfill() -> Result<()> {
    crate::schema_bootstrap::test_database(|pool| async move {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        for mutation in ["unknown command","cycle","timezone","duplicate","window"] {
            let mut config=json!(scheduler::defaults());
            match mutation {
                "unknown command"=>config["jobs"][0]["command"]["name"]=json!("shell.exec"),
                "cycle"=>config["jobs"][0]["command"]["arguments"]["depends_on"]=json!(["endpoint"]),
                "timezone"=>config["jobs"][0]["schedule"]["timezone"]=json!("Bad/Zone"),
                "duplicate"=>config["jobs"][1]["id"]=json!("entra"),
                _=>config["jobs"][0]["command"]["arguments"]["windows"]=json!({"users":{"mode":"lookback","hours":24}}),
            }
            assert!(scheduler::validate(&pool,&serde_json::from_value(config)?).await.is_err(),"{mutation}");
        }
        let source="defender_identity_logons";
        for id in ["users",source] {
            sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$1,$1,24) ON CONFLICT DO NOTHING")).bind(id).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'fixture',$2) ON CONFLICT DO NOTHING"))
                .bind(id).bind(json!({"tenant_id":"11111111-1111-4111-8111-111111111111","collection_contract_version":2,"collection_status":"Complete"})).execute(&pool).await?;
        }
        let before=crate::collector_scope::current(&mut *pool.acquire().await?,source).await?;
        let mut config=scheduler::defaults();
        config.jobs=vec![serde_json::from_value(json!({"id":"backfill","label":"Identity backfill","enabled":true,"command":{"name":"collector.run","arguments":{"sources":[source],"depends_on":[],"overlap_jobs":[],"windows":{source:{"mode":"lookback","hours":48}}}},"schedule":{"timezone":"America/Chicago","at":"01:00","delay_minutes":0,"catch_up_until":"06:00","deadline":"06:00","deadline_day_offset":0}}))?];
        scheduler::validate(&pool,&config).await?;
        let id=Uuid::new_v4();
        assert!(matches!(crate::scheduler_commands::execute(&pool,&config.jobs[0],"2026-12-15".parse()?,id).await?,crate::scheduler_commands::Outcome::Accepted));
        let frozen=crate::job_configuration::load(&pool,id).await?;
        assert_eq!(frozen.profiles[source]["scope"]["settings"]["window"],json!({"mode":"lookback","hours":48}));
        assert_eq!(frozen.profiles[source]["run_override"],true);
        assert_eq!(crate::collector_scope::current(&mut *pool.acquire().await?,source).await?,before);
        Ok(())
    }).await
}

#[tokio::test]
#[ignore = "requires disposable PostgreSQL"]
async fn scheduler_policy_upgrade_and_operational_health() -> anyhow::Result<()> {
    crate::schema_bootstrap::test_database(|pool| async move {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let mut old=serde_json::to_value(scheduler::defaults())?;
        old["jobs"][2]["command"]["arguments"]["depends_on"]=json!(["entra","identity"]);
        sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_settings SET configuration=$1,version=1 WHERE id"))
            .bind(&old).execute(&pool).await?;
        let migration=crate::tenants::sql(include_str!("../migrations/0087_scheduler_identity_isolation.sql"));
        sqlx::raw_sql(&crate::tenants::sql(&migration)).execute(&pool).await?;
        let upgraded=scheduler::current(&mut *pool.acquire().await?).await?;
        assert_eq!(upgraded["version"],2);
        assert_eq!(upgraded["configuration"]["jobs"][2]["command"]["arguments"]["depends_on"],json!(["entra"]));
        old["jobs"][2]["label"]=json!("Custom Apps");
        sqlx::query(&crate::tenants::sql("UPDATE collection.nightly_settings SET configuration=$1,version=7 WHERE id"))
            .bind(&old).execute(&pool).await?;
        sqlx::raw_sql(&crate::tenants::sql(&migration)).execute(&pool).await?;
        let custom=scheduler::current(&mut *pool.acquire().await?).await?;
        assert_eq!(custom["configuration"],old);
        assert_eq!(custom["version"],7);
        let id=uuid::Uuid::new_v4();
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status,stage,message) VALUES($1,'fixture',jsonb_build_array('defender_endpoint'),'Failed','Committing','fixture timeout')"))
            .bind(id).execute(&pool).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,stage,message) SELECT $1,'Recovery','fixture' FROM generate_series(1,3)"))
            .bind(id).execute(&pool).await?;
        let health=super::health(&pool).await?;
        assert_eq!(health["heartbeat_stale"],true);
        assert_eq!(health["runs"][0]["recovery_attempts"],3);
        assert_eq!(health["runs"][0]["message"],"fixture timeout");
        Ok(())
    }).await
}
