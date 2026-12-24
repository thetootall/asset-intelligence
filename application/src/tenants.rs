//! Explicit per-request/worker storage context. DSUS SQL is unchanged. New tenants
//! get new prefixed tables, constraints, indexes and sequences; no copied rows.
use crate::{invalid, ApiError, ApiResult, App};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{IntoResponse, Response},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::borrow::Cow;
use uuid::Uuid;
include!("tenant_inventory.rs");

#[derive(Clone, Debug)]
pub struct Tenant {
    pub id: Uuid,
    pub code: String,
    pub directory: String,
    pub client: String,
    pub role: String,
    pub version: i64,
}
tokio::task_local! { static CONTEXT: Tenant; }
pub fn current() -> Option<Tenant> {
    CONTEXT.try_with(Clone::clone).ok()
}
/// Administration manages root capability policies. Membership remains mandatory
/// before a selected tenant may consult these grants for shared Insights authoring.
pub async fn insights_policies(
    pool: &PgPool,
    email: &str,
    groups: &[String],
) -> Result<Vec<sqlx::postgres::PgRow>, sqlx::Error> {
    sqlx::query("SELECT subject_type,permissions,additive FROM permission_policies WHERE (subject_type='user' AND subject=$1) OR (subject_type='group' AND subject=ANY($2))")
        .bind(email.to_lowercase()).bind(groups).fetch_all(pool).await
}
/// Reconcile only explicitly requested follow-up work, in each storage scope.
/// The recurring schedule is explicitly enabled only for the root workspace.
pub async fn reconcile_enhancements(pool: &PgPool) -> Result<()> {
    let Some(guard) = dispatcher_guard(pool).await? else {
        return Ok(());
    };
    if let Err(error) = crate::jamf_service::dispatch_check(pool).await {
        eprintln!("DSUS Jamf validation dispatcher: {error:#}");
    }
    if let Err(error) = crate::nightly_collection::reconcile(pool).await {
        eprintln!("DSUS nightly collection dispatcher: {error:#}");
    }
    if let Err(error) = crate::enhancements::reconcile(pool).await {
        eprintln!("DSUS enhancement dispatcher: {error:#}");
    }
    let codes: Vec<String> = sqlx::query_scalar(
        "SELECT code FROM platform_tenants WHERE status='Ready' AND schema_version=13",
    )
    .fetch_all(pool)
    .await?;
    for code in codes {
        if let Ok(tenant) = load(pool, &code).await {
            if let Err(error) = CONTEXT
                .scope(tenant.clone(), crate::jamf_service::dispatch_check(pool))
                .await
            {
                eprintln!("{code} Jamf validation dispatcher: {error:#}");
            }
            if let Err(error) = CONTEXT
                .scope(tenant, crate::enhancements::reconcile(pool))
                .await
            {
                eprintln!("{code} enhancement dispatcher: {error:#}");
            }
        }
    }
    guard.commit().await?;
    Ok(())
}
// Transaction-scoped leadership releases on cancellation, process exit, or
// database disconnect. Existing per-run/source locks remain the write fence.
async fn dispatcher_guard(pool: &PgPool) -> Result<Option<sqlx::Transaction<'_, sqlx::Postgres>>> {
    let mut guard = pool.begin().await?;
    let acquired: bool = sqlx::query_scalar(&sql(
        "SELECT pg_try_advisory_xact_lock(hashtextextended('sam:dispatcher:root',0))",
    ))
    .fetch_one(&mut *guard)
    .await?;
    Ok(if acquired { Some(guard) } else { None })
}

#[cfg(test)]
mod dispatcher_tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn replicas_share_dispatcher_ownership_and_release_after_failure() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            let leader = dispatcher_guard(&pool).await?.unwrap();
            assert!(dispatcher_guard(&pool).await?.is_none());
            leader.rollback().await?;
            let replacement = dispatcher_guard(&pool).await?.unwrap();
            replacement.commit().await?;
            assert!(dispatcher_guard(&pool).await?.is_some());
            Ok(())
        })
        .await
    }
}

/// A portfolio works within one selected tenant workspace.  Collector rows
/// retain the Entra directory GUID for provenance, while portfolio imports use
/// the human tenant code (DSUS for the root workspace).  Resolve both to the
/// workspace key before joining them; a raw GUID must never make a direct
/// ownership or application match look missing.
pub fn workspace_key(recorded_tenant: &str) -> String {
    if let Some(tenant) = current() {
        return tenant.code;
    }
    let recorded = recorded_tenant.trim();
    if recorded.eq_ignore_ascii_case("DSUS") || Uuid::parse_str(recorded).is_ok() {
        "DSUS".to_owned()
    } else {
        recorded.to_owned()
    }
}
/// Resolve a workspace label only against that workspace's collected directory evidence.
pub async fn directory_id(pool: &PgPool, value: &str) -> ApiResult<String> {
    if let Ok(id) = Uuid::parse_str(value) {
        return Ok(id.to_string());
    }
    let workspace = current().map(|t| t.code).unwrap_or_else(|| "DSUS".into());
    if !value.eq_ignore_ascii_case(&workspace) {
        return Err(invalid("Select the current workspace or a directory GUID."));
    }
    let values: Vec<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT lower(COALESCE(metadata->>'TenantCode',metadata->>'tenant_id','')) FROM source_documents WHERE id IN ('users','enterprise') AND metadata->>'collection_status'='Complete'"))
        .fetch_all(pool).await?;
    let ids: std::collections::BTreeSet<String> = values
        .into_iter()
        .filter_map(|v| Uuid::parse_str(&v).ok().map(|id| id.to_string()))
        .collect();
    if ids.len() != 1 {
        return Err(invalid(
            "The selected workspace has no unambiguous accepted directory identity.",
        ));
    }
    Ok(ids.into_iter().next().unwrap())
}
/// Custom security attributes are a DSUS source-of-truth extension only.
pub fn custom_attributes_enabled() -> bool {
    current().is_none() && option_env!("SAM_RECIPIENT_BUILD") != Some("1")
}
pub fn sql(query: &str) -> Cow<'_, str> {
    match current() {
        Some(t) => Cow::Owned(rewrite(query, &t.code)),
        None => Cow::Borrowed(query),
    }
}
fn prefixed(name: &str, prefix: &str) -> String {
    let leaf = |name: &str| {
        let value = format!("{prefix}_{name}");
        if prefix.as_bytes()[0].is_ascii_digit() {
            format!("\"{value}\"")
        } else {
            value
        }
    };
    match name.split_once('.') {
        Some((schema, table)) => format!("{schema}.{}", leaf(table)),
        None => leaf(name),
    }
}
/// SQL tokens only: never rewrite quoted source values or JSON paths. Inventory
/// includes qualified collection names to distinguish e.g. the `events` column.
fn rewrite(query: &str, code: &str) -> String {
    let prefix = code.to_ascii_lowercase();
    let bytes = query.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < bytes.len() {
        let start = i;
        if bytes[i] == b'\'' || bytes[i] == b'"' {
            let quote = bytes[i];
            i += 1;
            while i < bytes.len() {
                if bytes[i] == quote {
                    i += 1;
                    if i < bytes.len() && bytes[i] == quote {
                        i += 1;
                        continue;
                    }
                    break;
                }
                i += 1;
            }
            let token = &query[start..i];
            if token == "'permission_policy_revision'" {
                out.push_str(&format!(
                    "'{}'",
                    prefixed("permission_policy_revision", &prefix)
                ));
            } else {
                out.push_str(token);
            }
        } else if bytes[i..].starts_with(b"--") {
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            out.push_str(&query[start..i]);
        } else if bytes[i..].starts_with(b"/*") {
            i += 2;
            while i + 1 < bytes.len() && &bytes[i..i + 2] != b"*/" {
                i += 1;
            }
            i = (i + 2).min(bytes.len());
            out.push_str(&query[start..i]);
        } else if bytes[i].is_ascii_alphabetic() || bytes[i] == b'_' {
            i += 1;
            while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                i += 1;
            }
            let token = &query[start..i];
            if token == "collection" && bytes.get(i) == Some(&b'.') {
                i += 1;
                while i < bytes.len() && (bytes[i].is_ascii_alphanumeric() || bytes[i] == b'_') {
                    i += 1;
                }
                let full = &query[start..i];
                if TABLES.contains(&full) || IDENTIFIERS.contains(&full) {
                    out.push_str(&prefixed(full, &prefix));
                } else {
                    out.push_str(full);
                }
            } else if TABLES.contains(&token) || IDENTIFIERS.contains(&token) {
                out.push_str(&prefixed(token, &prefix));
            } else {
                out.push_str(token);
            }
        } else {
            let c = query[i..].chars().next().unwrap();
            out.push(c);
            i += c.len_utf8();
        }
    }
    // The collector's operation lock must be independent for each workspace.
    out.replace(
        "pg_try_advisory_xact_lock_shared(724631909)",
        &format!("pg_try_advisory_xact_lock_shared(hashtextextended('{prefix}:collection',0))"),
    )
    .replace(
        "pg_try_advisory_xact_lock(724631909)",
        &format!("pg_try_advisory_xact_lock(hashtextextended('{prefix}:collection',0))"),
    )
}
fn code(value: &str) -> ApiResult<String> {
    let v = value.trim().to_ascii_uppercase();
    if !(4..=6).contains(&v.len()) || !v.bytes().all(|c| c.is_ascii_alphanumeric()) {
        return Err(invalid("Tenant code must be 4–6 letters/digits."));
    }
    Ok(v)
}
fn api_error(e: anyhow::Error) -> ApiError {
    eprintln!("tenant operation failed: {e:#}");
    ApiError(StatusCode::CONFLICT,"Tenant operation failed. Accepted data is retained; inspect tenant status and server logs.".into())
}
fn admin(app: &App, h: &HeaderMap, write: bool) -> ApiResult<String> {
    let u = crate::identity(app, h)?;
    if u.role != "admin" || current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Manage tenants from the DSUS administration workspace.".into(),
        ));
    }
    if write {
        crate::verify_request(app, h)?;
    }
    Ok(u.name)
}
pub async fn load(pool: &PgPool, value: &str) -> ApiResult<Tenant> {
    let c = code(value)?;
    let r = sqlx::query(
        "SELECT * FROM platform_tenants WHERE code=$1 AND status='Ready' AND schema_version=13",
    )
    .bind(&c)
    .fetch_optional(pool)
    .await?
    .ok_or_else(|| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Tenant is unavailable or unknown.".into(),
        )
    })?;
    Ok(Tenant {
        id: r.get("id"),
        code: c,
        directory: r.get::<Uuid, _>("directory_id").to_string(),
        client: r.get::<Uuid, _>("client_id").to_string(),
        role: "viewer".into(),
        version: r.get("config_version"),
    })
}
/// Render a query for one validated target workspace outside request-local
/// context.  Integration uses it only to compare target evidence with DSUS
/// facts; it does not rewrite or copy the root workspace tables.
pub fn scoped_sql(tenant: &Tenant, query: &str) -> String {
    rewrite(query, &tenant.code)
}
pub async fn guard(State(app): State<App>, request: Request, next: Next) -> Response {
    let actor = crate::header_text(request.headers(), "x-auth-request-email")
        .chars()
        .take(320)
        .collect::<String>();
    let method = request.method().to_string();
    let mut response = guard_context(&app, request, next).await;
    if response.status().is_client_error() && !response.headers().contains_key("x-request-id") {
        let id = Uuid::new_v4();
        let status = i32::from(response.status().as_u16());
        // Denials happen before a tenant scope exists; log them centrally without
        // arbitrary URLs, query strings, tokens or a guessed tenant identifier.
        let _=sqlx::query("INSERT INTO access_events(request_id,actor,method,route,title,permission,status,result,duration_ms) VALUES($1,$2,$3,'Tenant context','Select authorized workspace','workspace.select',$4,'Denied',0)").bind(id).bind(actor).bind(method).bind(status).execute(&app.pool).await;
        response
            .headers_mut()
            .insert("x-request-id", id.to_string().parse().unwrap());
    }
    response
}
async fn guard_context(app: &App, request: Request, next: Next) -> Response {
    if request.headers().get_all("x-sam-tenant").iter().count() > 1
        || request
            .headers()
            .get("x-sam-tenant")
            .is_some_and(|h| h.to_str().is_err())
    {
        return invalid("Invalid tenant context header.").into_response();
    }
    let selected = request
        .headers()
        .get("x-sam-tenant")
        .and_then(|h| h.to_str().ok())
        .map(str::to_owned);
    let query = request.uri().query().unwrap_or("");
    let query_code = url_tenant(query);
    if selected
        .as_ref()
        .zip(query_code.as_ref())
        .is_some_and(|(a, b)| a != b)
    {
        return invalid("Conflicting tenant context.").into_response();
    }
    let selected = selected.or(query_code).unwrap_or_else(|| "DSUS".into());
    let selected = match code(&selected) {
        Ok(c) => c,
        Err(e) => return e.into_response(),
    };
    if selected == "DSUS" {
        return next.run(request).await;
    }
    let path = request.uri().path();
    // Static assets contain no tenant data. The directory endpoint authorizes its own list.
    if path.starts_with("/service/assets/") || path == "/api/tenants" && request.method() == "GET" {
        return next.run(request).await;
    }
    if path.starts_with("/service")
        || path.starts_with("/api/admin")
        || path.starts_with("/api/platform/import")
        || path.starts_with("/api/ad")
        || path.starts_with("/api/permissions")
        || path.starts_with("/api/mcp/")
        || path.starts_with("/api/access")
        || path.starts_with("/api/contracts")
        || path.starts_with("/api/tenants")
        || path.starts_with("/api/sources")
        || [
            "/admin",
            "/administrator",
            "/access",
            "/ad",
            "/sources",
            "/insights/explorer",
            "/tenants",
        ]
        .contains(&path)
    {
        return ApiError(
            StatusCode::FORBIDDEN,
            "This area is available only in the DSUS administration workspace.".into(),
        )
        .into_response();
    }
    let u = match crate::permissions::identity(app, request.headers()) {
        Ok(u) => u,
        Err(e) => return e.into_response(),
    };
    let mut t = match load(&app.pool, &selected).await {
        Ok(t) => t,
        Err(e) => return e.into_response(),
    };
    if u.role == "admin" {
        t.role = "editor".into();
    } else {
        match sqlx::query_scalar::<_, String>(
            "SELECT role FROM platform_tenant_members WHERE tenant_id=$1 AND email=$2",
        )
        .bind(t.id)
        .bind(u.name.to_lowercase())
        .fetch_optional(&app.pool)
        .await
        {
            Ok(Some(role)) => t.role = role,
            Ok(None) => {
                return ApiError(
                    StatusCode::FORBIDDEN,
                    "No membership in this tenant.".into(),
                )
                .into_response()
            }
            Err(e) => return ApiError::from(e).into_response(),
        }
    }
    let c = t.code.clone();
    let mut response = CONTEXT.scope(t, next.run(request)).await;
    response
        .headers_mut()
        .insert("x-sam-tenant", c.parse().unwrap());
    response
}
fn url_tenant(query: &str) -> Option<String> {
    // Parse with URL rules, including escaped values; malformed/duplicate contexts fail closed.
    let url = reqwest::Url::parse(&format!("https://local.invalid/?{query}")).ok()?;
    let values: Vec<_> = url
        .query_pairs()
        .filter(|(k, _)| k == "workspace")
        .map(|(_, v)| v.into_owned())
        .collect();
    if values.len() > 1 {
        Some("INVALID_CONTEXT".into())
    } else {
        values.into_iter().next()
    }
}
async fn event(pool: &PgPool, id: Uuid, actor: &str, action: &str, details: Value) -> Result<()> {
    sqlx::query(
        "INSERT INTO platform_tenant_events(tenant_id,actor,action,details) VALUES($1,$2,$3,$4)",
    )
    .bind(id)
    .bind(actor)
    .bind(action)
    .bind(details)
    .execute(pool)
    .await?;
    Ok(())
}
async fn list(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    let u = crate::permissions::identity(&app, &h)?;
    let rows:Vec<Value>=sqlx::query_scalar("SELECT to_jsonb(t) || jsonb_build_object('members',(SELECT coalesce(jsonb_agg(jsonb_build_object('email',email,'role',role)),'[]') FROM platform_tenant_members m WHERE m.tenant_id=t.id)) FROM platform_tenants t WHERE $1 OR (status='Ready' AND EXISTS(SELECT 1 FROM platform_tenant_members m WHERE m.tenant_id=t.id AND m.email=$2)) ORDER BY code").bind(u.role=="admin").bind(u.name.to_lowercase()).fetch_all(&app.pool).await?;
    let rows: Vec<_> = rows
        .into_iter()
        .map(|mut r| {
            if u.role != "admin" {
                r = json!({"id":r["id"],"code":r["code"],"name":r["name"],"status":r["status"]});
            }
            r
        })
        .collect();
    Ok(Json(
        json!({"root":{"code":"DSUS","name":std::env::var("SAM_ROOT_DISPLAY_NAME").unwrap_or_else(|_| "Organization".into()),"storage_prefix":""},"tenants":rows,"administrator":u.role=="admin","provisioning_contract_version":2,"target_collection_profile":{"name":"standard-directory","custom_security_attributes":false,"manager_source":"Graph directory manager"}}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Create {
    code: String,
    name: String,
    directory_id: Uuid,
    client_id: Uuid,
}
async fn create(
    State(app): State<App>,
    h: HeaderMap,
    Json(v): Json<Create>,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true)?;
    let c = code(&v.code)?;
    if c == "DSUS"
        || v.name.trim().is_empty()
        || v.name.len() > 120
        || v.directory_id.is_nil()
        || v.client_id.is_nil()
    {
        return Err(invalid(
            "Provide a new code, name, directory ID and application client ID. DSUS is reserved.",
        ));
    }
    let id = Uuid::new_v4();
    sqlx::query("INSERT INTO platform_tenants(id,code,name,directory_id,client_id,status,created_by) VALUES($1,$2,$3,$4,$5,'Provisioning',$6)").bind(id).bind(&c).bind(v.name.trim()).bind(v.directory_id).bind(v.client_id).bind(&actor).execute(&app.pool).await?;
    provision(&app.pool, id, &actor).await.map_err(api_error)?;
    Ok(Json(
        json!({"id":id,"code":c,"status":"Ready","connectivity":"Not tested","ingestion":"Not started"}),
    ))
}
async fn provision(pool: &PgPool, id: Uuid, actor: &str) -> Result<()> {
    let mut tx = pool.begin().await?;
    let r = sqlx::query("SELECT code,status FROM platform_tenants WHERE id=$1 FOR UPDATE")
        .bind(id)
        .fetch_one(&mut *tx)
        .await?;
    let c: String = r.get("code");
    let status: String = r.get("status");
    ensure!(
        status == "Provisioning" || status == "Failed",
        "Only incomplete provisioning can be retried"
    );
    let result: Result<()> = async {
        for migration in MIGRATIONS {
            let statement = rewrite(migration, &c);
            sqlx::Executor::execute(&mut *tx, statement.as_str()).await?;
        }
        sqlx::query("UPDATE platform_tenants SET status='Ready' WHERE id=$1")
            .bind(id)
            .execute(&mut *tx)
            .await?;
        Ok(())
    }
    .await;
    if let Err(e) = result {
        tx.rollback().await?;
        sqlx::query("UPDATE platform_tenants SET status='Failed' WHERE id=$1")
            .bind(id)
            .execute(pool)
            .await?;
        event(
            pool,
            id,
            actor,
            "Provisioning failed",
            json!({"message":"New tenant storage rolled back; root data unchanged"}),
        )
        .await?;
        return Err(e);
    }
    tx.commit().await?;
    event(
        pool,
        id,
        actor,
        "Provisioned",
        json!({"code":c,"schema_version":13,"root_data_unchanged":true}),
    )
    .await
}
async fn reprovision(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true)?;
    let id: Uuid = sqlx::query_scalar("SELECT id FROM platform_tenants WHERE code=$1")
        .bind(code(&c)?)
        .fetch_one(&app.pool)
        .await?;
    provision(&app.pool, id, &actor).await.map_err(api_error)?;
    Ok(Json(json!({"status":"Ready"})))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Member {
    email: String,
    role: Option<String>,
}
async fn member(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
    Json(v): Json<Member>,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true)?;
    let t = load(&app.pool, &c).await?;
    let email = v.email.trim().to_lowercase();
    if email.len() > 320
        || !email.contains('@')
        || v.role
            .as_ref()
            .is_some_and(|r| !["viewer", "editor"].contains(&r.as_str()))
    {
        return Err(invalid(
            "Specify an email and viewer/editor role, or null to revoke.",
        ));
    }
    let mut tx = app.pool.begin().await?;
    if let Some(r) = &v.role {
        sqlx::query("INSERT INTO platform_tenant_members(tenant_id,email,role) VALUES($1,$2,$3) ON CONFLICT(tenant_id,email) DO UPDATE SET role=EXCLUDED.role").bind(t.id).bind(&email).bind(r).execute(&mut *tx).await?;
    } else {
        sqlx::query("DELETE FROM platform_tenant_members WHERE tenant_id=$1 AND email=$2")
            .bind(t.id)
            .bind(&email)
            .execute(&mut *tx)
            .await?;
    }
    sqlx::query("INSERT INTO platform_tenant_events(tenant_id,actor,action,details) VALUES($1,$2,'Membership changed',$3)").bind(t.id).bind(actor).bind(json!({"email":email,"role":v.role})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"saved":true})))
}
async fn disable(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true)?;
    let t = load(&app.pool, &c).await?;
    CONTEXT
        .scope(t.clone(), async {
            let active: bool = sqlx::query_scalar(&sql(
                "SELECT EXISTS(SELECT 1 FROM collection.runs WHERE status IN ('Queued','Running'))",
            ))
            .fetch_one(&app.pool)
            .await?;
            if active {
                return Err(invalid(
                    "Wait for the active tenant collection to finish before disabling.",
                ));
            }
            sqlx::query("UPDATE platform_tenants SET status='Disabled',tested_at=NULL WHERE id=$1")
                .bind(t.id)
                .execute(&app.pool)
                .await?;
            event(
                &app.pool,
                t.id,
                &actor,
                "Disabled",
                json!({"accepted_data_retained":true}),
            )
            .await
            .map_err(api_error)?;
            Ok(Json(json!({"status":"Disabled"})))
        })
        .await
}
async fn connectivity(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true)?;
    let t = load(&app.pool, &c).await?;
    let test = Uuid::new_v4();
    sqlx::query(
        "UPDATE platform_tenants SET test_id=$2,tested_at=NULL,connectivity=$3 WHERE id=$1",
    )
    .bind(t.id)
    .bind(test)
    .bind(json!({"status":"Queued","configuration_version":t.version}))
    .execute(&app.pool)
    .await?;
    if let Err(e) = crate::delta_job::launch_command(
        test,
        vec!["tenant-preflight".into(), "--test".into(), test.to_string()],
        Some(&t.code),
    )
    .await
    {
        sqlx::query("UPDATE platform_tenants SET connectivity=$3 WHERE id=$1 AND test_id=$2").bind(t.id).bind(test).bind(json!({"status":"Failed","message":"Worker launch failed; check Kubernetes permissions"})).execute(&app.pool).await?;
        return Err(api_error(e));
    }
    event(
        &app.pool,
        t.id,
        &actor,
        "Connectivity test requested",
        json!({"test_id":test}),
    )
    .await
    .map_err(api_error)?;
    Ok(Json(json!({"test_id":test,"status":"Queued"})))
}
pub async fn readiness(pool: &PgPool, t: &Tenant) -> Result<Value, sqlx::Error> {
    // A committed run proves the validated identity still works. Scope the run
    // to this tenant and require it to have started after that configuration's
    // successful test; an older or changed configuration cannot renew readiness.
    sqlx::query_scalar(&scoped_sql(t,"SELECT jsonb_build_object('can_collect',COALESCE(t.status='Ready' AND t.connectivity->>'status'='Passed' AND t.connectivity->>'configuration_version'=t.config_version::text AND (t.tested_at>now()-interval '1 hour' OR r.id IS NOT NULL),false),'tested_at',t.tested_at,'connectivity',t.connectivity,'required_within_minutes',60,'successful_run_valid_hours',24,'last_successful_run',r.id,'last_successful_at',r.completed_at) FROM platform_tenants t LEFT JOIN LATERAL (SELECT id,completed_at FROM collection.runs WHERE status='Succeeded' AND created_at>=t.tested_at AND completed_at>now()-interval '24 hours' AND completed_at<=now() ORDER BY completed_at DESC LIMIT 1) r ON true WHERE t.id=$1"))
        .bind(t.id).fetch_one(pool).await
}
async fn ready(pool: &PgPool, t: &Tenant) -> Result<()> {
    let good = readiness(pool, t).await?["can_collect"] == true;
    ensure!(
        good,
        "A successful connectivity test within one hour or collection within 24 hours using the same validated configuration is required"
    );
    Ok(())
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Collect {
    initial: bool,
    #[serde(default)]
    sources: Vec<String>,
}
async fn collect(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
    Json(v): Json<Collect>,
) -> ApiResult<Json<Value>> {
    let actor = admin(&app, &h, true)?;
    let t = load(&app.pool, &c).await?;
    ready(&app.pool, &t).await.map_err(|error| {
        ApiError(
            StatusCode::CONFLICT,
            format!(
                "Collector readiness is required: {error}. Select Test collector connectivity, wait for it to pass, then start collection."
            ),
        )
    })?;
    CONTEXT.scope(t.clone(),async {
        let mut initial_run=None;
        if v.initial {
            let mut selected = std::collections::BTreeSet::new();
            if !v.sources.iter().all(|s| (crate::delta::SOURCES.contains(&s.as_str()) || crate::authority::is_source(s)) && selected.insert(s)) {
                return Err(invalid("Unknown or duplicate initial collection source"));
            }
            let enhancements: Vec<&String> = v.sources.iter().filter(|s|crate::authority::is_source(s)).collect();
            let mut tx=app.pool.begin().await?;
            sqlx::query("SELECT pg_advisory_xact_lock(hashtextextended($1,0))").bind(format!("{}:initial",t.code)).execute(&mut *tx).await?;
            let existing:i64=sqlx::query_scalar(&sql("SELECT count(*) FROM source_documents")).fetch_one(&mut *tx).await?;
            if existing!=0 {return Err(invalid("Initial collection has already been prepared. Resume its run or start a delta; no data was reset."));}
            // Pending connection descriptors are not accepted evidence or a JSON seed.
            for source in crate::delta::SOURCES {
                sqlx::query(&sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$1,$1,24)")).bind(source).execute(&mut *tx).await?;
                sqlx::query(&sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'',$2)")).bind(source).bind(json!({"tenant_id":t.directory,"collection_status":"Pending","CollectionStatus":"Pending","initial_mode":"Live Graph baseline; no accepted evidence yet"})).execute(&mut *tx).await?;
            }
            let run=Uuid::new_v4();let all=json!(crate::delta::SOURCES);
            let configured=crate::delta::SOURCES.iter().map(|s|s.to_string()).chain(enhancements.iter().map(|s|s.to_string())).collect();
            let profiles=crate::collector_scope::freeze(&mut tx,&configured).await.map_err(crate::ingestion_setup::error)?;
            let sources:Vec<String>=crate::delta::SOURCES.iter().map(|s|s.to_string()).collect();
            let periods:Vec<String>=serde_json::from_value(profiles["m365"]["scope"]["settings"]["periods"].clone()).map_err(|_|invalid("Invalid saved M365 profile"))?;
            let configuration=crate::job_configuration::Configuration::new(&sources,&sources,&periods,profiles.clone());
            configuration.validate().map_err(crate::ingestion_setup::error)?;
            sqlx::query(&sql("INSERT INTO collection.runs(id,actor,sources,requested_sources,m365_periods,collector_scopes,configuration) VALUES($1,$2,$3,$3,$4,$5,$6)")).bind(run).bind(&actor).bind(all).bind(json!(periods)).bind(profiles).bind(json!(configuration)).execute(&mut *tx).await?;
            for source in enhancements {
                sqlx::query(&sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,$1,$1,24)"))
                    .bind(source).execute(&mut *tx).await?;
                sqlx::query(&sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'',$2)"))
                    .bind(source).bind(json!({"tenant_id":t.directory,"collection_status":"Pending","CollectionStatus":"Pending"})).execute(&mut *tx).await?;
                sqlx::query(&sql("INSERT INTO collection.enhancements(parent_run,source_id) VALUES($1,$2)"))
                    .bind(run).bind(source).execute(&mut *tx).await?;
            }
            tx.commit().await?;initial_run=Some(run);
        }
        let sources=if v.initial {crate::delta::SOURCES.iter().map(|s|s.to_string()).collect()} else {v.sources};
        let run=match initial_run {Some(run)=>run,None=>crate::delta::enqueue(&app.pool,&sources,&actor).await.map_err(api_error)?};
        crate::delta::dispatch(&app.pool,run).await?;
        event(&app.pool,t.id,&actor,if v.initial {"Initial live collection"}else{"Delta collection"},json!({"run_id":run})).await.map_err(api_error)?;
        Ok(Json(json!({"run_id":run})))
    }).await
}
async fn status(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    let t = collector_context(&app, &h, &c).await?;
    let can_collect = crate::identity(&app, &h).is_ok_and(|u| u.role == "admin");
    let readiness = readiness(&app.pool, &t).await?;
    CONTEXT
        .scope(t.clone(), async {
            let mut summary = crate::delta::summary(&app.pool).await?;
            summary["can_collect"] = json!(can_collect);
            summary["readiness"] = readiness;
            summary["tenant"] = json!({"code":t.code,"directory_id":t.directory,"client_id":t.client,"configuration_version":t.version});
            summary["shaping"] = json!(crate::service::contracts().into_iter().filter(|contract| crate::delta::SOURCES.contains(&contract["id"].as_str().unwrap_or_default()) || (crate::defender::is_source(contract["id"].as_str().unwrap_or_default()) || crate::device_inventory::is_source(contract["id"].as_str().unwrap_or_default()) || contract["id"]==crate::entra_devices::SOURCE)).collect::<Vec<_>>());
            Ok(Json(summary))
        })
        .await
}
/// Root module access never grants membership in an isolated tenant.
pub async fn accessible(app: &App, h: &HeaderMap, c: &str, write: bool) -> ApiResult<Tenant> {
    if current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Select the DSUS workspace to manage tenants.".into(),
        ));
    }
    let u = crate::permissions::identity(app, h)?;
    let mut t = load(&app.pool, c).await?;
    if u.role == "admin" {
        t.role = "editor".into();
    } else {
        t.role = sqlx::query_scalar::<_, String>(
            "SELECT role FROM platform_tenant_members WHERE tenant_id=$1 AND email=$2",
        )
        .bind(t.id)
        .bind(u.name.to_lowercase())
        .fetch_optional(&app.pool)
        .await?
        .ok_or_else(|| {
            ApiError(
                StatusCode::FORBIDDEN,
                "No membership in this tenant.".into(),
            )
        })?;
    }
    if write && t.role != "editor" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Editor membership is required for this tenant.".into(),
        ));
    }
    Ok(t)
}
// This context is entered only after root capability and target membership checks.
async fn collector_context(app: &App, h: &HeaderMap, c: &str) -> ApiResult<Tenant> {
    crate::permissions::require(app, h, "collection.read").await?;
    let mut t = accessible(app, h, c, false).await?;
    t.role = "collector_reader".into();
    Ok(t)
}
async fn collector_plan(
    State(app): State<App>,
    Path(c): Path<String>,
    h: HeaderMap,
    q: Query<crate::delta::PlanQuery>,
) -> ApiResult<Json<Value>> {
    let t = collector_context(&app, &h, &c).await?;
    CONTEXT
        .scope(t, crate::delta::preview(State(app), h, q))
        .await
}
async fn collector_detail(
    State(app): State<App>,
    Path((c, id)): Path<(String, Uuid)>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    let t = collector_context(&app, &h, &c).await?;
    CONTEXT
        .scope(t, crate::delta::detail(State(app), h, Path(id)))
        .await
}
async fn collector_changes(
    State(app): State<App>,
    Path((c, id)): Path<(String, Uuid)>,
    h: HeaderMap,
    q: Query<crate::delta::ChangeFilter>,
) -> ApiResult<Json<Value>> {
    let t = collector_context(&app, &h, &c).await?;
    CONTEXT
        .scope(t, crate::delta::changes(State(app), h, Path(id), q))
        .await
}
pub fn collector_routes() -> Router<App> {
    Router::new()
        .route(
            "/service/api/tenants/:code/connectivity",
            post(connectivity),
        )
        .route(
            "/service/api/tenants/:code/delta",
            get(status).post(collect),
        )
        .route("/service/api/tenants/:code/delta/plan", get(collector_plan))
        .route(
            "/service/api/tenants/:code/delta/:id",
            get(collector_detail),
        )
        .route(
            "/service/api/tenants/:code/delta/:id/changes",
            get(collector_changes),
        )
        .route("/service/api/tenants/:code/delta/:id/retry", post(resume))
        .route(
            "/service/api/tenants/:code/sources/:id/rows",
            get(collector_rows),
        )
        .route(
            "/service/api/tenants/:code/sources/:id/export.csv",
            get(collector_export),
        )
}
async fn collector_rows(
    State(app): State<App>,
    Path((c, id)): Path<(String, String)>,
    h: HeaderMap,
    q: Query<crate::explorer::Filter>,
) -> ApiResult<Json<Value>> {
    let t = collector_context(&app, &h, &c).await?;
    CONTEXT
        .scope(t, crate::explorer::rows(State(app), Path(id), h, q))
        .await
}
async fn collector_export(
    State(app): State<App>,
    Path((c, id)): Path<(String, String)>,
    h: HeaderMap,
    q: Query<crate::explorer::Filter>,
) -> ApiResult<Response> {
    let t = collector_context(&app, &h, &c).await?;
    CONTEXT
        .scope(t, crate::explorer::export(State(app), Path(id), h, q))
        .await
}
async fn resume(
    State(app): State<App>,
    Path((c, id)): Path<(String, Uuid)>,
    h: HeaderMap,
) -> ApiResult<Json<Value>> {
    admin(&app, &h, true)?;
    let mut t = load(&app.pool, &c).await?;
    ready(&app.pool, &t).await.map_err(|error| {
        ApiError(
            StatusCode::CONFLICT,
            format!(
                "Collector readiness is required: {error}. Select Test collector connectivity, wait for it to pass, then resume collection."
            ),
        )
    })?;
    // This internal context follows an explicit root-administrator authorization;
    // switched browser sessions are always limited to viewer/editor.
    t.role = "admin".into();
    // Existing retry verifies the selected run and its operation lock.
    CONTEXT
        .scope(t, async {
            let (_, j) = crate::delta::retry(State(app), h, Path(id)).await?;
            Ok(j)
        })
        .await
}
async fn readiness_probe(
    graph: &mut crate::graph::Graph,
    checks: &mut Vec<Value>,
    source: &str,
    path: &str,
) -> Result<Value> {
    let rows = graph.get(path).await?;
    let values = rows["value"]
        .as_array()
        .context("Graph feed has invalid shape")?;
    checks.push(json!({"source":source,"path":path,"limit":1,"returned":values.len().min(1),"status":if values.is_empty(){"ValidEmpty"}else{"Passed"}}));
    Ok(rows)
}
pub async fn worker(pool: &PgPool, command: &str, args: &[String]) -> Result<()> {
    let c = std::env::var("SAM_TENANT_CODE")
        .context("Tenant worker requires an explicit registry code")?;
    let t = load(pool, &c).await.map_err(|e| anyhow::anyhow!(e.1))?;
    ensure!(args.len() == 3, "Invalid tenant worker arguments");
    CONTEXT.scope(t.clone(),async {
        if command=="scheduled-sync" {
            ensure!(args[1]=="--source","Invalid scheduled worker arguments");
            crate::ingestion_setup::scheduled(pool,&args[2]).await
        } else if command=="jamf-check" {
            ensure!(args[1]=="--id","Invalid Jamf validation arguments");
            crate::jamf_service::run_check(pool,Uuid::parse_str(&args[2])?).await
        } else if command=="tenant-preflight" {
            ensure!(args[1]=="--test","Invalid preflight arguments");
            let test=Uuid::parse_str(&args[2])?;
            let mut checks=Vec::new();
            let mut stage="federated authentication";
            let result:Result<()>=async {
                let mut g=crate::graph::Graph::new()?;g.authenticate().await?;
                stage="directory verification";
                let org=g.get("organization?$select=id").await?;
                ensure!(org["value"].as_array().is_some_and(|v|v.iter().any(|x|x["id"]==t.directory)),"Graph directory does not match selected tenant");
                stage="enterprise";
                let principals=readiness_probe(&mut g,&mut checks,stage,"servicePrincipals?$select=id&$top=1").await?;
                let principal_id=principals["value"].as_array().and_then(|rows|rows.first()).and_then(|row|row["id"].as_str()).context("No service principal is available for relationship readiness probes")?;
                for (source,path) in [("users","users?$select=id&$top=1"),("groups","groups?$select=id&$top=1"),("packages","identityGovernance/entitlementManagement/accessPackages?$top=1"),("governance","identityGovernance/entitlementManagement/accessPackages?$top=1"),("access","auditLogs/signIns?$top=1")] {stage=source;readiness_probe(&mut g,&mut checks,source,path).await?;}
                for (source,path) in [("assignments",format!("servicePrincipals/{principal_id}/appRoleAssignedTo?$top=1")),("provisioning",format!("servicePrincipals/{principal_id}/synchronization/jobs?$top=1"))] {stage=source;readiness_probe(&mut g,&mut checks,source,&path).await?;}
                // M365 reporting is an optional enrichment source. The probe
                // verifies the actual redirect/download transport and license
                // inventory before an operator enables its collection.
                // subscribedSkus supports only $select. Bound the displayed
                // sample locally; $top makes Graph reject this entire request.
                stage="m365-licensing";
                readiness_probe(&mut g,&mut checks,stage,"subscribedSkus?$select=skuId").await?;
                stage="m365-reporting";
                let report=g.report_csv("reports/getTeamsUserActivityUserDetail(period='D7')").await?;
                checks.push(json!({"source":"m365","path":"reports/getTeamsUserActivityUserDetail(period='D7')","limit":1,"returned":report.lines().skip(1).take(1).count(),"status":"Passed"}));
                stage="database";
                let mut tx=pool.begin().await?;
                for table in TABLES {sqlx::query(&format!("SELECT 1 FROM {} LIMIT 1",prefixed(table,&t.code.to_lowercase()))).fetch_optional(&mut *tx).await?;}
                // A write rolled back proves permissions without accepting any source facts.
                sqlx::query(&sql("INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'Connectivity test','[]','Succeeded')")).bind(Uuid::new_v4()).execute(&mut *tx).await?;tx.rollback().await?;
                stage="staging";
                let path=staging_root()?.join(format!("preflight-{test}"));tokio::fs::create_dir_all(path.parent().unwrap()).await?;
                tokio::fs::write(&path,b"connectivity-test").await?;ensure!(tokio::fs::read(&path).await?==b"connectivity-test","Staging readback failed");tokio::fs::remove_file(path).await?;Ok(())
            }.await;
            let passed=result.is_ok();
            let http_status=result.as_ref().err().and_then(|e|e.downcast_ref::<crate::graph::GraphStatus>()).map(|s|s.0);
            if !passed {checks.push(json!({"source":stage,"status":"Failed","http_status":http_status}));}
            let message=if passed{"Federated Graph, directory, M365 reporting/licensing and nine collection-shape probes, database and staging verified".to_owned()}else{format!("Readiness failed at {stage}{}. Earlier successful probes are retained. No ingestion enabled; inspect the readiness worker logs for details.",http_status.map(|status|format!(" (Graph HTTP {status})")).unwrap_or_default())};
            let proof=json!({"status":if passed{"Passed"}else{"Failed"},"message":message,"failed_stage":if passed {None}else{Some(stage)},"http_status":http_status,"configuration_version":t.version,"directory_id":t.directory,"client_id":t.client,"transport":"AKS federated Graph","test_id":test,"checks":checks});
            sqlx::query("UPDATE platform_tenants SET connectivity=$3,tested_at=CASE WHEN $4 THEN now() ELSE NULL END WHERE id=$1 AND test_id=$2 AND status='Ready' AND config_version=$5").bind(t.id).bind(test).bind(proof).bind(passed).bind(t.version).execute(pool).await?;
            result.map(|_|())
        } else {ensure!(command=="delta-worker" && args[1]=="--run","Unsupported tenant worker command");ready(pool,&t).await?;crate::delta::run(pool,Uuid::parse_str(&args[2])?).await}
    }).await
}
pub fn staging_root() -> Result<std::path::PathBuf> {
    let root = std::path::PathBuf::from(std::env::var("DELTA_DIRECTORY")?);
    Ok(match current() {
        Some(t) => root.join("tenants").join(t.id.to_string()),
        None => root,
    })
}
pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/tenants",
            get(|| async { axum::response::Redirect::to("/administrator#tenants") }),
        )
        .route("/api/tenants", get(list).post(create))
        .route("/api/tenants/:code/provision", post(reprovision))
        .route("/api/tenants/:code/members", post(member))
        .route("/api/tenants/:code/disable", post(disable))
        .route("/api/tenants/:code/connectivity", post(connectivity))
        .route("/api/tenants/:code/collection", get(status).post(collect))
        .route("/api/tenants/:code/collection/:id/retry", post(resume))
}

/// Use an already authorized tenant without changing root storage.
pub async fn in_scope<F: std::future::Future>(tenant: Tenant, future: F) -> F::Output {
    CONTEXT.scope(tenant, future).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires isolated SAM_COLLECTOR_TEST_DATABASE_URL"]
    async fn concurrent_tenant_storage_fixture() -> Result<()> {
        let pool = PgPool::connect(&std::env::var("SAM_COLLECTOR_TEST_DATABASE_URL")?).await?;
        let db: String = sqlx::query_scalar("SELECT current_database()")
            .fetch_one(&pool)
            .await?;
        ensure!(
            db.starts_with("sam_mcp_test"),
            "Disposable database required"
        );
        sqlx::query("CREATE SCHEMA IF NOT EXISTS collection")
            .execute(&pool)
            .await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        let before: i64 = sqlx::query_scalar("SELECT count(*) FROM collection.runs")
            .fetch_one(&pool)
            .await?;
        let mut tx = pool.begin().await?;
        for migration in MIGRATIONS {
            sqlx::Executor::execute(&mut *tx, rewrite(migration, "CONCFIX").as_str()).await?;
        }
        for _ in 0..2 {
            sqlx::query("INSERT INTO collection.concfix_runs(id,actor,sources) VALUES($1,'fixture','[\"users\"]')").bind(Uuid::new_v4()).execute(&mut *tx).await?;
        }
        sqlx::query("INSERT INTO concfix_source_documents(id,label,kind,sha256,metadata) VALUES('intune_devices','Fixture','Fixture','fixture','{}')").execute(&mut *tx).await?;
        sqlx::query("INSERT INTO concfix_source_current_records(source_id,collection,ordinal,object_id,data) VALUES('intune_devices','Resources',1,'isolated','{\"Model\":\"Fixture\",\"InstalledSoftware\":[{}]}')").execute(&mut *tx).await?;
        let projection: Value = sqlx::query_scalar(
            "SELECT data FROM concfix_source_device_profiles WHERE object_id='isolated'",
        )
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(projection, json!({"Model":"Fixture"}));
        let counted:i64=sqlx::query_scalar("SELECT count FROM concfix_source_collections WHERE source_id='intune_devices' AND name='Resources'").fetch_one(&mut *tx).await?;
        assert_eq!(counted, 1);
        sqlx::raw_sql("INSERT INTO concfix_source_documents(id,label,kind,sha256,metadata) VALUES('shadow_ai','Fixture','Fixture','fixture','{}'); INSERT INTO concfix_source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('shadow_ai','Resources',1,'isolated-tenant','shadow_ai','','{\"Endpoint\":[{\"DeviceId\":\"isolated-device\",\"Connections\":2}]}');").execute(&mut *tx).await?;
        let summary:Value=sqlx::query_scalar("SELECT data FROM concfix_source_endpoint_summaries WHERE tenant_id='isolated-tenant' AND active").fetch_one(&mut *tx).await?;
        assert_eq!(summary["Connections"], 2);
        assert_eq!(summary["ObservationCount"], 1);
        let leaked:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM source_endpoint_summaries WHERE tenant_id='isolated-tenant')").fetch_one(&mut *tx).await?;
        assert!(!leaked);

        let count: i64 = sqlx::query_scalar("SELECT count(*) FROM collection.concfix_runs")
            .fetch_one(&mut *tx)
            .await?;
        assert_eq!(count, 2);
        let exists:bool=sqlx::query_scalar("SELECT to_regclass('collection.concfix_source_claims') IS NOT NULL AND to_regclass('collection.concfix_input_snapshots') IS NOT NULL AND to_regclass('collection.concfix_collection_one_active') IS NULL").fetch_one(&mut *tx).await?;
        assert!(exists);
        sqlx::raw_sql(&rewrite(
            include_str!("endpoint_catalog_tests.sql"),
            "CONCFIX",
        ))
        .execute(&mut *tx)
        .await?;
        sqlx::raw_sql(&rewrite(
            include_str!("endpoint_software_tests.sql"),
            "CONCFIX",
        ))
        .execute(&mut *tx)
        .await?;
        assert_eq!(
            before,
            sqlx::query_scalar::<_, i64>("SELECT count(*) FROM collection.runs")
                .fetch_one(&pool)
                .await?
        );
        sqlx::query("INSERT INTO concfix_source_documents(id,label,kind,sha256,metadata) VALUES('defender_software_evidence','fixture','fixture','fixture','{}')").execute(&mut *tx).await?;
        sqlx::query("INSERT INTO concfix_source_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES('defender_software_evidence','Resources',1,'isolated-tenant','day','{\"Kind\":\"Day\",\"Binaries\":[{\"FileName\":\"private\"}]}')").execute(&mut *tx).await?;
        let isolated:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM concfix_source_interval_index WHERE tenant_id='isolated-tenant' AND metadata->>'Kind'='Day' AND NOT metadata ? 'Binaries') AND NOT EXISTS(SELECT 1 FROM source_interval_index WHERE tenant_id='isolated-tenant')").fetch_one(&mut *tx).await?;
        ensure!(
            isolated,
            "Interval projection leaked or retained the raw binary array"
        );
        sqlx::query("SELECT public.begin_device_publication('public','concfix_')")
            .execute(&mut *tx)
            .await?;
        sqlx::query("SELECT public.record_source_columns('public','concfix_','intune_devices','Resources','[\"NewField\"]')").execute(&mut *tx).await?;
        sqlx::query("SELECT public.finish_device_publication('public','concfix_')")
            .execute(&mut *tx)
            .await?;
        let isolated:bool=sqlx::query_scalar("SELECT EXISTS(SELECT 1 FROM concfix_source_collections WHERE source_id='intune_devices' AND name='Resources' AND columns ? 'NewField') AND NOT EXISTS(SELECT 1 FROM source_collections WHERE columns ? 'NewField')").fetch_one(&mut *tx).await?;
        ensure!(
            isolated,
            "Deferred device bookkeeping crossed workspace scope"
        );
        tx.rollback().await?;
        Ok(())
    }
    #[test]
    fn concurrent_collection_objects_and_shared_import_gate_are_scoped() {
        assert_eq!(
            rewrite(
                "DROP INDEX IF EXISTS collection.collection_one_active",
                "ACME"
            ),
            "DROP INDEX IF EXISTS collection.acme_collection_one_active"
        );
        assert!(
            rewrite("SELECT pg_try_advisory_xact_lock_shared(724631909)", "ACME")
                .contains("acme:collection")
        );
        assert_eq!(
            rewrite("SELECT * FROM collection.input_snapshots", "ACME"),
            "SELECT * FROM collection.acme_input_snapshots"
        );
    }
    #[test]
    fn codes_and_quoted_values() {
        assert!(code("DSUS").is_ok());
        assert!(code("1234").is_ok());
        assert_eq!(
            rewrite("SELECT assets.id FROM assets", "1234"),
            "SELECT \"1234_assets\".id FROM \"1234_assets\""
        );
        for c in ["a", "AB_CD", "ABCDEFZ", "ABCD;DROP"] {
            assert!(code(c).is_err());
        }
        assert_eq!(rewrite("SELECT assets.id,events FROM assets JOIN collection.activity_days d ON true WHERE name='assets collection.runs' -- collection.runs\n","ACME"),"SELECT acme_assets.id,events FROM acme_assets JOIN collection.acme_activity_days d ON true WHERE name='assets collection.runs' -- collection.runs\n");
        assert_eq!(sql("SELECT * FROM assets"), "SELECT * FROM assets");
    }
    #[test]
    fn all_storage_is_explicit() {
        assert_eq!(TABLES.len(), 80);
        for t in TABLES {
            assert_ne!(
                rewrite(&format!("SELECT * FROM {t}"), "ACME"),
                format!("SELECT * FROM {t}")
            );
        }
        assert!(
            rewrite("SELECT nextval('permission_policy_revision')", "ACME")
                .contains("'acme_permission_policy_revision'")
        );
    }
}
