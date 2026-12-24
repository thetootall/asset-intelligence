//! Central service and immutable-user gates, independent of tenant evidence.
use crate::{invalid, permissions, ApiError, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, put},
    Json, Router,
};
use chrono::{DateTime, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

async fn admin(app: &App, h: &HeaderMap, write: bool) -> ApiResult<String> {
    let user = permissions::require(app, h, "permissions.manage").await?;
    if user.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Manage MCP from DSUS as a platform administrator.".into(),
        ));
    }
    if write {
        permissions::verify_write(app, h)?;
    }
    Ok(user.name)
}
fn validate_change(version: i64, reason: &str) -> ApiResult<()> {
    if version < 0 || reason.trim().is_empty() || reason.len() > 2000 {
        return Err(invalid("A current version and change reason are required."));
    }
    Ok(())
}
fn conflict() -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "MCP settings changed. Refresh before saving.".into(),
    )
}

async fn status(
    State(app): State<App>,
    h: HeaderMap,
    Query(mut q): Query<crate::catalog_choices::Query>,
) -> ApiResult<Json<Value>> {
    admin(&app, &h, false).await?;
    if q.kind.is_some() {
        if q.kind.as_deref() == Some("application") {
            let config = crate::mcp::configuration_status();
            let tenant = config["directory_id"].as_str().unwrap_or("");
            if tenant.is_empty() {
                return Err(invalid(
                    "Configure the OAuth directory before selecting applications.",
                ));
            }
            if let Some(ids) = &q.ids {
                let ids: Vec<String> = serde_json::from_str(ids)
                    .map_err(|_| invalid("Client IDs must be a JSON string array."))?;
                if !ids.is_empty() {
                    return Ok(Json(
                        json!({"records":application_refs(&app.pool,tenant,&ids).await?,"has_more":false}),
                    ));
                }
            }
            q.tenant = Some(tenant.into());
            let mut c = app.pool.acquire().await?;
            let mut response = crate::catalog_choices::read(&mut c, &q).await?;
            let rows = response["records"].as_array_mut().unwrap();
            rows.retain(|r| {
                r["app_id"]
                    .as_str()
                    .is_some_and(|id| Uuid::parse_str(id).is_ok())
            });
            for row in rows {
                row["object_id"] = row["id"].clone();
                row["id"] = json!(row["app_id"].as_str().unwrap().to_lowercase());
                row["tenant"] = row["directory_id"].clone();
            }
            return Ok(Json(response));
        }
        if q.kind.as_deref() != Some("user") {
            return Err(invalid("Select a directory user or application."));
        }
        let mut c = app.pool.acquire().await?;
        let mut response = crate::catalog_choices::read(&mut c, &q).await?;
        for row in response["records"].as_array_mut().unwrap() {
            row["tenant"] = row["directory_id"].clone();
        }
        return Ok(Json(response));
    }
    let service: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(p) FROM mcp_service_policy p WHERE id=true",
    ))
    .fetch_one(&app.pool)
    .await?;
    let users: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(p) FROM mcp_user_policy p ORDER BY directory_id,object_id",
    ))
    .fetch_all(&app.pool)
    .await?;
    let history: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(p) FROM mcp_policy_history p ORDER BY id DESC LIMIT 100",
    ))
    .fetch_all(&app.pool)
    .await?;
    let directory:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('kind','user','id',c.id,'tenant',c.tenant_id,'directory_id',c.tenant_id,'name',c.name,'upn',c.upn,'enabled',c.enabled) FROM mcp_user_policy p JOIN catalog_choices c ON c.kind='user' AND lower(c.id)=p.object_id::text AND lower(c.tenant_id)=p.directory_id::text WHERE EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete')")).fetch_all(&app.pool).await?;
    let configuration = crate::mcp::configuration_status();
    let mut clients: Vec<String> =
        serde_json::from_value(service["allowed_clients"].clone()).unwrap_or_default();
    if let Some(audience) = configuration["audience"].as_str() {
        clients.push(audience.into());
    }
    let applications = application_refs(
        &app.pool,
        configuration["directory_id"].as_str().unwrap_or(""),
        &clients,
    )
    .await?;
    Ok(Json(
        json!({"service":service,"users":users,"history":history,"directory":directory,"directory_search":true,"applications":applications,"configuration":configuration,"limits":{"max_token_seconds":5400}}),
    ))
}

// Resolve saved OAuth application/client IDs through the compact, indexed app
// identity. Service-principal object IDs are only for links, never token allowlists.
async fn application_refs(
    pool: &sqlx::PgPool,
    tenant: &str,
    ids: &[String],
) -> ApiResult<Vec<Value>> {
    if ids.len() > 21 || ids.iter().any(|s| s.len() > 512) {
        return Err(invalid("Select at most 20 OAuth clients."));
    }
    let ids: Vec<String> = ids
        .iter()
        .filter_map(|s| Uuid::parse_str(s).ok().map(|id| id.to_string()))
        .collect();
    if tenant.is_empty() || ids.is_empty() {
        return Ok(vec![]);
    }
    Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('kind','application','id',wanted.id,'app_id',wanted.id,'object_id',min(r.object_id),'name',min(r.name),'tenant',$2::text,'directory_id',$2::text) FROM (SELECT DISTINCT unnest($1::text[]) id) wanted CROSS JOIN LATERAL (SELECT DISTINCT object_id,data->>'DisplayName' name FROM source_entity_profiles WHERE source_id='enterprise' AND collection='Resources' AND tenant_id=$2 AND retired_at IS NULL AND lower(data->>'AppId')=wanted.id ORDER BY object_id LIMIT 2) r WHERE EXISTS(SELECT 1 FROM source_documents d WHERE d.id='enterprise' AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2') GROUP BY wanted.id HAVING count(*)=1 ORDER BY min(r.name),wanted.id"))
        .bind(ids).bind(tenant).fetch_all(pool).await?)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ServiceChange {
    enabled: bool,
    allowed_clients: Vec<String>,
    max_token_seconds: i32,
    version: i64,
    reason: String,
    #[serde(default)]
    revoke: bool,
}
fn validate_service(p: &ServiceChange) -> ApiResult<()> {
    validate_change(p.version, &p.reason)?;
    if !(300..=5400).contains(&p.max_token_seconds)
        || p.allowed_clients.len() > 20
        || (p.enabled && p.allowed_clients.is_empty())
        || p.allowed_clients.iter().any(|s| {
            s.is_empty()
                || s.len() > 512
                || s.chars().any(char::is_whitespace)
                || s.chars().any(char::is_control)
        })
    {
        return Err(invalid("Specify up to 20 exact OAuth client IDs and a token lifetime of 300–5400 seconds. Enabling requires an approved client."));
    }
    Ok(())
}
async fn service(
    State(app): State<App>,
    h: HeaderMap,
    Json(p): Json<ServiceChange>,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true).await?;
    validate_service(&p)?;
    if p.enabled {
        crate::mcp::require_configuration()?;
    }
    let mut tx = app.pool.begin().await?;
    let before: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(p) FROM mcp_service_policy p WHERE id=true FOR UPDATE",
    ))
    .fetch_one(&mut *tx)
    .await?;
    if before["version"].as_i64() != Some(p.version) {
        return Err(conflict());
    }
    let after: Value=sqlx::query_scalar(&crate::tenants::sql("UPDATE mcp_service_policy SET enabled=$1,allowed_clients=$2,max_token_seconds=$3,tokens_valid_after=CASE WHEN $4 OR enabled<>$1 THEN clock_timestamp() ELSE tokens_valid_after END,version=version+1,updated_by=$5,updated_at=now() WHERE id=true RETURNING to_jsonb(mcp_service_policy)"))
        .bind(p.enabled).bind(json!(p.allowed_clients)).bind(p.max_token_seconds).bind(p.revoke).bind(&actor).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO mcp_policy_history(subject,actor,reason,before_policy,after_policy) VALUES('service',$1,$2,$3,$4)"))
        .bind(actor).bind(p.reason.trim()).bind(before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UserChange {
    directory_id: Uuid,
    object_id: Uuid,
    enabled: bool,
    version: i64,
    reason: String,
    #[serde(default)]
    revoke: bool,
}
async fn user(
    State(app): State<App>,
    h: HeaderMap,
    Json(p): Json<UserChange>,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true).await?;
    validate_change(p.version, &p.reason)?;
    if p.enabled {
        let count: i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='users' AND r.collection='Users' AND r.tenant_id=$1 AND r.object_id=$2 AND d.metadata->>'collection_status'='Complete' AND COALESCE(r.data->>'AccountEnabled','false')='true' AND COALESCE(r.data->>'UserPrincipalName','')<>''"))
            .bind(p.directory_id.to_string()).bind(p.object_id.to_string()).fetch_one(&app.pool).await?;
        if count != 1 {
            return Err(invalid(
                "Select one enabled user from accepted platform directory evidence.",
            ));
        }
    }
    let mut tx = app.pool.begin().await?;
    // Serializes creation and update, including two first-time grants for one user.
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("mcp:{}:{}", p.directory_id, p.object_id))
    .execute(&mut *tx)
    .await?;
    let before: Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(p) FROM mcp_user_policy p WHERE directory_id=$1 AND object_id=$2 FOR UPDATE"))
        .bind(p.directory_id).bind(p.object_id).fetch_optional(&mut *tx).await?;
    if before
        .as_ref()
        .and_then(|v| v["version"].as_i64())
        .unwrap_or(0)
        != p.version
    {
        return Err(conflict());
    }
    let after: Value=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO mcp_user_policy(directory_id,object_id,enabled,updated_by,tokens_valid_after) VALUES($1,$2,$3,$4,CASE WHEN $5 THEN clock_timestamp() ELSE 'epoch'::timestamptz END) ON CONFLICT(directory_id,object_id) DO UPDATE SET enabled=$3,updated_by=$4,updated_at=now(),version=mcp_user_policy.version+1,tokens_valid_after=CASE WHEN $5 OR mcp_user_policy.enabled<>$3 THEN clock_timestamp() ELSE mcp_user_policy.tokens_valid_after END RETURNING to_jsonb(mcp_user_policy)"))
        .bind(p.directory_id).bind(p.object_id).bind(p.enabled).bind(&actor).bind(p.revoke).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO mcp_policy_history(subject,actor,reason,before_policy,after_policy) VALUES($1,$2,$3,$4,$5)"))
        .bind(format!("{}:{}",p.directory_id,p.object_id)).bind(actor).bind(p.reason.trim()).bind(before.unwrap_or(Value::Null)).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}

/// Check centrally on every request before entering a selected tenant context.
pub async fn authorize(
    app: &App,
    tenant: &str,
    oid: &str,
    client: &str,
    issued: i64,
    expires: i64,
) -> ApiResult<()> {
    let row=sqlx::query(&crate::tenants::sql("SELECT s.enabled AS service_enabled,s.allowed_clients,s.max_token_seconds,s.tokens_valid_after AS service_after,u.enabled AS user_enabled,u.tokens_valid_after AS user_after FROM mcp_service_policy s LEFT JOIN mcp_user_policy u ON u.directory_id=$1 AND u.object_id=$2 WHERE s.id=true"))
        .bind(Uuid::parse_str(tenant).map_err(|_|invalid("Invalid identity directory."))?).bind(Uuid::parse_str(oid).map_err(|_|invalid("Invalid identity object."))?).fetch_one(&app.pool).await?;
    if !row.get::<bool, _>("service_enabled") {
        return Err(ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "MCP service is disabled by an administrator.".into(),
        ));
    }
    let clients: Value = row.get("allowed_clients");
    if row.get::<Option<bool>, _>("user_enabled") != Some(true)
        || !clients
            .as_array()
            .is_some_and(|v| v.iter().any(|c| c.as_str() == Some(client)))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "MCP access is not enabled for this user and client.".into(),
        ));
    }
    let after = row
        .get::<DateTime<Utc>, _>("service_after")
        .max(row.get::<Option<DateTime<Utc>>, _>("user_after").unwrap());
    let maximum = i64::from(row.get::<i32, _>("max_token_seconds"));
    if issued <= after.timestamp()
        || issued > Utc::now().timestamp()
        || expires <= issued
        || expires.saturating_sub(issued) > maximum
        || Utc::now().timestamp().saturating_sub(issued) > maximum
    {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "MCP authorization expired or was revoked. Reconnect your account.".into(),
        ));
    }
    sqlx::query(&crate::tenants::sql("UPDATE mcp_user_policy SET last_used_at=now(),last_client=$3 WHERE directory_id=$1 AND object_id=$2"))
        .bind(Uuid::parse_str(tenant).unwrap()).bind(Uuid::parse_str(oid).unwrap()).bind(client).execute(&app.pool).await?;
    Ok(())
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/mcp/admin", get(status))
        .route("/api/mcp/service", put(service))
        .route("/api/mcp/users", put(user))
        .route(
            "/mcp-admin.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "text/javascript; charset=utf-8",
                    )],
                    include_str!("../web/mcp-admin.js"),
                )
            }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn application_picker_resolves_client_ids() -> anyhow::Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let tenant=Uuid::new_v4().to_string();
            let client=Uuid::new_v4().to_string();
            let object=Uuid::new_v4().to_string();
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('enterprise','Fixture','Fixture','fixture','{\"collection_status\":\"Complete\",\"collection_contract_version\":\"2\"}')")).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('enterprise','Resources',1,$1,$2,'',$3)")).bind(&tenant).bind(&object).bind(json!({"AppId":client,"DisplayName":"SAM MCP client"})).execute(&pool).await?;
            let rows=application_refs(&pool,&tenant,&[client.clone(),"legacy-external-client".into()]).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(rows.len(),1); assert_eq!(rows[0]["id"],client); assert_eq!(rows[0]["object_id"],object);
            assert_eq!(rows[0]["name"],"SAM MCP client");
            assert!(application_refs(&pool,&Uuid::new_v4().to_string(),std::slice::from_ref(&client)).await.map_err(|e|anyhow::anyhow!(e.1))?.is_empty());
            // An object ID is not an OAuth client ID, even if it is a valid UUID.
            assert!(application_refs(&pool,&tenant,std::slice::from_ref(&object)).await.map_err(|e|anyhow::anyhow!(e.1))?.is_empty());
            let mut c=pool.acquire().await?;
            let search=crate::catalog_choices::read(&mut c,&crate::catalog_choices::Query{kind:Some("application".into()),tenant:Some(tenant.clone()),q:Some("SAM MCP".into()),limit:Some(20),..Default::default()}).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(search["records"][0]["app_id"],client);
            drop(c);
            sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=now() WHERE source_id='enterprise'")).execute(&pool).await?;
            assert!(application_refs(&pool,&tenant,std::slice::from_ref(&client)).await.map_err(|e|anyhow::anyhow!(e.1))?.is_empty());
            assert!(application_refs(&pool,&tenant,&vec![client;22]).await.is_err());
            Ok(())
        }).await
    }
    #[test]
    fn service_policy_requires_clients_and_bounded_lifetimes() {
        let mut p = ServiceChange {
            enabled: true,
            allowed_clients: vec![],
            max_token_seconds: 3600,
            version: 1,
            reason: "Approved MCP clients".into(),
            revoke: false,
        };
        assert!(validate_service(&p).is_err());
        p.allowed_clients
            .push("https://client.example/client.json".into());
        assert!(validate_service(&p).is_ok());
        p.max_token_seconds = 5400;
        assert!(validate_service(&p).is_ok());
        p.max_token_seconds = 5401;
        assert!(validate_service(&p).is_err());
        p.max_token_seconds = 86400;
        assert!(validate_service(&p).is_err());
        p.max_token_seconds = 3600;
        p.reason.clear();
        assert!(validate_service(&p).is_err());
    }
}
