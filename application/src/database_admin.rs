//! Read-only PostgreSQL diagnostics. Never execute client-supplied SQL or scan table contents.
use crate::{permissions, ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::time::{Duration, Instant};

async fn admin(app: &App, h: &HeaderMap) -> ApiResult<()> {
    let user = permissions::require(app, h, "permissions.manage").await?;
    if user.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Database administration requires a platform administrator in DSUS.".into(),
        ));
    }
    Ok(())
}

const TABLES: &str = "SELECT jsonb_build_object('id',c.oid::bigint,'schema',n.nspname,'name',c.relname,'kind',CASE c.relkind WHEN 'p' THEN 'Partitioned table' WHEN 'm' THEN 'Materialized view' ELSE 'Table' END,'rows',CASE WHEN c.reltuples<0 THEN NULL ELSE s.n_live_tup END,'data_bytes',pg_table_size(c.oid),'index_bytes',pg_indexes_size(c.oid),'total_bytes',pg_total_relation_size(c.oid),'dead_rows',s.n_dead_tup,'last_analyze',greatest(s.last_analyze,s.last_autoanalyze),'last_vacuum',greatest(s.last_vacuum,s.last_autovacuum)) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace LEFT JOIN pg_stat_user_tables s ON s.relid=c.oid WHERE c.relkind IN ('r','p','m') AND n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema' ORDER BY n.nspname,c.relname";
const HEALTH: &str = "SELECT jsonb_build_object('database',current_database(),'version',current_setting('server_version'),'started_at',pg_postmaster_start_time(),'database_bytes',pg_database_size(current_database()),'max_connections',current_setting('max_connections')::int,'server_connections',(SELECT count(*) FROM pg_stat_activity WHERE backend_type='client backend'),'database_connections',numbackends,'cache_hit_percent',round(100.0*blks_hit/nullif(blks_hit+blks_read,0),2),'commits',xact_commit,'rollbacks',xact_rollback,'deadlocks',deadlocks,'temp_files',temp_files,'temp_bytes',temp_bytes,'read_ms',blk_read_time,'write_ms',blk_write_time,'io_timing_enabled',current_setting('track_io_timing')='on','stats_reset',stats_reset,'activity_visibility',pg_has_role(current_user,'pg_read_all_stats','MEMBER')) FROM pg_stat_database WHERE datname=current_database()";
const ACTIVITY: &str = "SELECT jsonb_build_object('pid',pid,'state',state,'wait_type',wait_event_type,'wait',wait_event,'query_seconds',CASE WHEN query_start IS NOT NULL THEN greatest(0,extract(epoch from clock_timestamp()-query_start)) END,'transaction_seconds',CASE WHEN xact_start IS NOT NULL THEN greatest(0,extract(epoch from clock_timestamp()-xact_start)) END,'blocking_pids',pg_blocking_pids(pid),'operation',CASE WHEN query ILIKE 'SELECT%' OR query ILIKE 'WITH%' THEN 'Read' WHEN query ILIKE 'INSERT%' THEN 'Insert' WHEN query ILIKE 'UPDATE%' THEN 'Update' WHEN query ILIKE 'DELETE%' THEN 'Delete' WHEN query IS NULL THEN 'Unavailable' ELSE 'Other' END) FROM pg_stat_activity WHERE datname=current_database() AND pid<>pg_backend_pid() AND (state IS DISTINCT FROM 'idle') ORDER BY xact_start NULLS LAST,query_start NULLS LAST LIMIT 101";
const REQUESTS: &str = "WITH recent AS (SELECT duration_ms,status FROM access_events WHERE occurred_at>now()-interval '24 hours' ORDER BY occurred_at DESC,id DESC LIMIT 1000) SELECT jsonb_build_object('sample_count',count(*),'failures',count(*) FILTER(WHERE status>=500),'slow',count(*) FILTER(WHERE duration_ms>=5000),'p95_ms',percentile_cont(0.95) WITHIN GROUP(ORDER BY duration_ms),'max_ms',max(duration_ms)) FROM recent";

async fn begin(pool: &PgPool) -> Result<sqlx::Transaction<'_, sqlx::Postgres>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET TRANSACTION READ ONLY"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='2500ms'"))
        .execute(&mut *tx)
        .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL lock_timeout='500ms'"))
        .execute(&mut *tx)
        .await?;
    Ok(tx)
}

async fn snapshot(pool: &PgPool) -> Result<Value, sqlx::Error> {
    let started = Instant::now();
    let mut tx = begin(pool).await?;
    let tables: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(TABLES))
        .fetch_all(&mut *tx)
        .await?;
    let health: Value = sqlx::query_scalar(&crate::tenants::sql(HEALTH))
        .fetch_one(&mut *tx)
        .await?;
    let mut activity: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(ACTIVITY))
        .fetch_all(&mut *tx)
        .await?;
    let more = activity.len() > 100;
    activity.truncate(100);
    let requests: Value = sqlx::query_scalar(&crate::tenants::sql(REQUESTS))
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(
        json!({"collected_at":chrono::Utc::now(),"duration_ms":started.elapsed().as_millis() as u64,"tables":tables,"health":health,"activity":activity,"activity_more":more,"requests":requests,"pool":{"open":pool.size(),"idle":pool.num_idle(),"max":pool.options().get_max_connections()},"row_count_kind":"estimated"}),
    )
}

fn unavailable() -> ApiError {
    ApiError(StatusCode::SERVICE_UNAVAILABLE,"Database diagnostics could not finish within the safe query budget. Previous results are retained; retry refresh.".into())
}
async fn overview(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    admin(&app, &h).await?;
    match tokio::time::timeout(Duration::from_secs(8), snapshot(&app.pool)).await {
        Ok(Ok(value)) => Ok(Json(value)),
        _ => Err(unavailable()),
    }
}

async fn schema(connection: &mut PgConnection, id: i64) -> Result<Option<Value>, sqlx::Error> {
    let table:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',c.oid::bigint,'schema',n.nspname,'name',c.relname) FROM pg_class c JOIN pg_namespace n ON n.oid=c.relnamespace WHERE c.oid=$1::bigint::oid AND c.relkind IN ('r','p','m') AND n.nspname NOT LIKE 'pg_%' AND n.nspname<>'information_schema'")).bind(id).fetch_optional(&mut *connection).await?;
    let Some(mut table) = table else {
        return Ok(None);
    };
    table["columns"]=json!(sqlx::query_scalar::<_,Value>(&crate::tenants::sql("SELECT jsonb_build_object('position',a.attnum,'name',a.attname,'type',format_type(a.atttypid,a.atttypmod),'nullable',NOT a.attnotnull,'default',pg_get_expr(d.adbin,d.adrelid),'identity',a.attidentity,'generated',a.attgenerated) FROM pg_attribute a LEFT JOIN pg_attrdef d ON d.adrelid=a.attrelid AND d.adnum=a.attnum WHERE a.attrelid=$1::bigint::oid AND a.attnum>0 AND NOT a.attisdropped ORDER BY a.attnum")).bind(id).fetch_all(&mut *connection).await?);
    table["indexes"]=json!(sqlx::query_scalar::<_,Value>(&crate::tenants::sql("SELECT jsonb_build_object('name',c.relname,'definition',pg_get_indexdef(i.indexrelid),'unique',i.indisunique,'primary',i.indisprimary,'valid',i.indisvalid,'bytes',pg_relation_size(i.indexrelid),'scans',s.idx_scan) FROM pg_index i JOIN pg_class c ON c.oid=i.indexrelid LEFT JOIN pg_stat_user_indexes s ON s.indexrelid=i.indexrelid WHERE i.indrelid=$1::bigint::oid ORDER BY c.relname")).bind(id).fetch_all(&mut *connection).await?);
    table["constraints"]=json!(sqlx::query_scalar::<_,Value>(&crate::tenants::sql("SELECT jsonb_build_object('name',conname,'definition',pg_get_constraintdef(oid),'validated',convalidated) FROM pg_constraint WHERE conrelid=$1::bigint::oid ORDER BY conname")).bind(id).fetch_all(connection).await?);
    Ok(Some(table))
}
async fn details(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<i64>,
) -> ApiResult<Json<Value>> {
    admin(&app, &h).await?;
    if !(1..=u32::MAX as i64).contains(&id) {
        return Err(crate::invalid("Invalid table identifier."));
    }
    let read = async {
        let mut tx = begin(&app.pool).await?;
        let result = schema(&mut tx, id).await?;
        tx.commit().await?;
        Ok::<_, sqlx::Error>(result)
    };
    match tokio::time::timeout(Duration::from_secs(8), read).await {
        Ok(Ok(Some(value))) => Ok(Json(value)),
        Ok(Ok(None)) => Err(ApiError(
            StatusCode::NOT_FOUND,
            "Table no longer exists. Refresh the table list.".into(),
        )),
        _ => Err(unavailable()),
    }
}

pub async fn notifications(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    let user = permissions::identity(&app, &h)?;
    let is_admin = user.role == "admin";
    // These are durable request events, not a second copy of the audit history.
    let predicate = if is_admin {
        ""
    } else {
        " AND lower(actor)=lower($1)"
    };
    let query=format!("SELECT jsonb_build_object('id',id::text,'request_id',request_id,'occurred_at',occurred_at,'title',title,'route',route,'status',status,'duration_ms',duration_ms,'actor',actor) FROM access_events WHERE (duration_ms>=5000 OR status>=500) AND route<>'/api/notifications/performance' AND occurred_at>now()-interval '24 hours'{predicate} ORDER BY occurred_at DESC,id DESC LIMIT 51");
    let read = async {
        let mut tx = begin(&app.pool).await?;
        let mut records: Vec<Value> = if is_admin {
            sqlx::query_scalar(&crate::tenants::sql(&query))
                .fetch_all(&mut *tx)
                .await?
        } else {
            sqlx::query_scalar(&crate::tenants::sql(&query))
                .bind(&user.name)
                .fetch_all(&mut *tx)
                .await?
        };
        let more = records.len() > 50;
        records.truncate(50);
        tx.commit().await?;
        Ok::<_, sqlx::Error>(
            json!({"records":records,"more":more,"window_hours":24,"slow_ms":5000}),
        )
    };
    match tokio::time::timeout(Duration::from_secs(4), read).await {
        Ok(Ok(v)) => Ok(Json(v)),
        _ => Err(unavailable()),
    }
}

pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/database", get(overview))
        .route("/api/database/tables/:id", get(details))
        .route("/api/notifications/performance", get(notifications))
        .route(
            "/database-admin.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../web/database-admin.js"),
                )
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use anyhow::{ensure, Result};
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn database_catalog_and_alert_authorization() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let app = App {
            pool: pool.clone(),
            auth: "proxy".into(),
            read_only: true,
            source_root: None,
        };
        let router = routes().with_state(app.clone());
        async fn request(router: Router, path: &str, role: &str) -> (StatusCode, Value) {
            let response = router
                .oneshot(
                    Request::builder()
                        .uri(path)
                        .header("x-auth-request-email", "db-admin-fixture@example.test")
                        .header("x-auth-request-groups", format!("asset-{role}"))
                        .body(Body::empty())
                        .unwrap(),
                )
                .await
                .unwrap();
            let status = response.status();
            let bytes = to_bytes(response.into_body(), 1024 * 1024).await.unwrap();
            (status, serde_json::from_slice(&bytes).unwrap())
        }
        assert_eq!(
            request(router.clone(), "/api/database", "viewer").await.0,
            StatusCode::FORBIDDEN
        );
        assert_eq!(
            request(router.clone(), "/api/database/tables/1", "editor")
                .await
                .0,
            StatusCode::FORBIDDEN
        );
        let (status, data) = request(router.clone(), "/api/database", "admin").await;
        assert_eq!(status, StatusCode::OK, "{data}");
        assert_eq!(data["health"]["database"], db);
        let table = data["tables"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["name"] == "source_records")
            .unwrap();
        assert!(table["total_bytes"].as_i64().unwrap() >= 0);
        let (status, detail) = request(
            router.clone(),
            &format!("/api/database/tables/{}", table["id"]),
            "admin",
        )
        .await;
        assert_eq!(status, StatusCode::OK);
        assert!(detail["columns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["name"] == "object_id"));
        assert!(!detail["indexes"].as_array().unwrap().is_empty());
        assert_eq!(
            request(router.clone(), "/api/database/tables/0", "admin")
                .await
                .0,
            StatusCode::UNPROCESSABLE_ENTITY
        );
        assert_eq!(
            request(router.clone(), "/api/database/tables/4294967295", "admin")
                .await
                .0,
            StatusCode::NOT_FOUND
        );
        // MCP dispatches the same secure API handlers, including root-admin restrictions.
        let mut mcp_headers = HeaderMap::new();
        mcp_headers.insert(
            "x-auth-request-email",
            "db-admin-fixture@example.test".parse()?,
        );
        mcp_headers.insert("x-auth-request-groups", "asset-admin".parse()?);
        let snapshot = crate::mcp_platform::call(&app, &mcp_headers, "database_health", json!({}))
            .await
            .unwrap();
        assert_eq!(snapshot["data"]["health"]["database"], db);
        let schema = crate::mcp_platform::call(
            &app,
            &mcp_headers,
            "database_table_schema",
            json!({"id":table["id"].to_string()}),
        )
        .await
        .unwrap();
        assert!(schema["data"]["columns"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["name"] == "object_id"));
        mcp_headers.insert("x-auth-request-groups", "asset-viewer".parse()?);
        assert!(
            crate::mcp_platform::call(&app, &mcp_headers, "database_health", json!({}))
                .await
                .is_err()
        );
        // Catalog reads use a read-only transaction even though the application role can write.
        let mut tx = begin(&pool).await?;
        assert!(sqlx::query(&crate::tenants::sql("INSERT INTO access_events(request_id,method,route,title,permission,status,result,duration_ms) VALUES(gen_random_uuid(),'GET','/test','Test','session.read',200,'Success',1)")).execute(&mut *tx).await.is_err());
        tx.rollback().await?;
        let own = uuid::Uuid::new_v4();
        let foreign = uuid::Uuid::new_v4();
        for (id, actor) in [
            (own, "db-admin-fixture@example.test"),
            (foreign, "another-fixture@example.test"),
        ] {
            sqlx::query(&crate::tenants::sql("INSERT INTO access_events(request_id,actor,method,route,title,permission,status,result,duration_ms) VALUES($1,$2,'GET','/api/database','Database fixture','permissions.manage',503,'Failed',6000)")).bind(id).bind(actor).execute(&pool).await?;
        }
        let (_, alerts) = request(router.clone(), "/api/notifications/performance", "viewer").await;
        assert!(alerts["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == own.to_string()));
        assert!(!alerts["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == foreign.to_string()));
        let own_alerts =
            crate::mcp_platform::call(&app, &mcp_headers, "performance_alerts", json!({}))
                .await
                .unwrap();
        assert!(own_alerts["data"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == own.to_string()));
        assert!(!own_alerts["data"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == foreign.to_string()));
        mcp_headers.insert("x-auth-request-groups", "asset-admin".parse()?);
        let workspace_alerts =
            crate::mcp_platform::call(&app, &mcp_headers, "performance_alerts", json!({}))
                .await
                .unwrap();
        assert!(workspace_alerts["data"]["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == foreign.to_string()));
        let (_, alerts) = request(router, "/api/notifications/performance", "admin").await;
        assert!(alerts["records"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r["request_id"] == foreign.to_string()));
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM access_events WHERE request_id=ANY($1)",
        ))
        .bind(vec![own, foreign])
        .execute(&pool)
        .await?;
        Ok(())
    }
}
