//! Module capabilities shared by navigation and API contract authorization.
use crate::{invalid, ApiError, ApiResult, App, User};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;
use std::collections::BTreeSet;

pub const CATALOG: &[(&str, &str)] = &[
    (
        "collection.sources.edit",
        "Collector Editor: add and change supported collector sources (explicit assignment only)",
    ),
    (
        "collection.write",
        "Queue and resume collection jobs (administrator role also required)",
    ),
    (
        "collection.read",
        "View collection status, history and source evidence",
    ),
    (
        "integration.read",
        "View Tenant Manager landscapes and assessments",
    ),
    ("insights.read", "Build source evidence reports"),
    (
        "insights.manage",
        "Create and update shared reports and dashboards (portal and MCP)",
    ),
    (
        "portfolio.read",
        "Portfolio, reviews, renewals and data quality",
    ),
    (
        "portfolio.write",
        "Edit portfolio matches, IT governance and Shadow AI/SVR reviews (portal and MCP)",
    ),
    ("reviews.write", "Update reviews"),
    (
        "approvals.respond",
        "Respond to assigned Portfolio approvals (administrators can respond to all)",
    ),
    ("evidence.read", "IT / Entra and people activity"),
    ("ad.read", "Classic AD inventory and properties"),
    ("ad.export", "Export Classic AD evidence"),
    ("ad.ingest", "Seed Classic AD inventory"),
    ("access.read", "Request activity audit"),
    ("contracts.read", "API permission contracts"),
    ("permissions.manage", "Manage platform feature access"),
    (
        "integration.manage",
        "Manage tenant integration assessments and mappings",
    ),
];
pub fn modules() -> Value {
    json!([
        {"title":"Portfolio, reviews & renewals","permissions":["portfolio.read","portfolio.write","reviews.write","approvals.respond"]},
        {"title":"Entra ID & user activity","permissions":["evidence.read"]},
        {"title":"Classic AD","permissions":["ad.read","ad.export","ad.ingest"]},
        {"title":"Insights","permissions":["insights.read","insights.manage"]},
        {"title":"Tenant Manager","permissions":["integration.read","integration.manage"]},
        {"title":"Collection Service & source explorer","permissions":["collection.read","collection.write","collection.sources.edit"]},
        {"title":"Administration","permissions":["access.read","contracts.read","permissions.manage"]}
    ])
}
/// Source editing is explicitly delegated; other collector mutations keep their role gate.
/// Read contracts outside the platform also opt into capability authorization.
pub fn capability_contract(route: &str, method: &str, permission: &str) -> bool {
    permission == "collection.sources.edit"
        || is_platform(route)
        || method == "GET"
            && matches!(
                permission,
                "collection.read" | "contracts.read" | "access.read" | "session.read"
            )
}
pub fn identity(app: &App, headers: &HeaderMap) -> ApiResult<User> {
    match crate::identity(app, headers) {
        Ok(u) => Ok(u),
        Err(e) if e.0 == StatusCode::FORBIDDEN => Ok(User {
            name: crate::header_text(headers, "x-auth-request-email")
                .trim()
                .into(),
            role: "member".into(),
        }),
        Err(e) => Err(e),
    }
}
pub fn groups(headers: &HeaderMap) -> Vec<String> {
    crate::header_text(headers, "x-auth-request-groups")
        .split(',')
        .map(|s| s.trim().to_lowercase())
        .filter(|s| !s.is_empty())
        .collect()
}
fn defaults(role: &str) -> BTreeSet<String> {
    let keys: &[&str] = match role {
        "admin" => {
            return CATALOG
                .iter()
                .filter(|(p, _)| *p != "collection.sources.edit")
                .map(|(p, _)| p.to_string())
                .collect()
        }
        "collector_editor" => &["collection.read", "collection.sources.edit"],
        "editor" => &[
            "approvals.respond",
            "insights.read",
            "insights.manage",
            "collection.read",
            "integration.read",
            "portfolio.read",
            "portfolio.write",
            "reviews.write",
            "evidence.read",
            "ad.read",
            "ad.export",
        ],
        "viewer" => &[
            "approvals.respond",
            "portfolio.read",
            "evidence.read",
            "ad.read",
            "ad.export",
            "insights.read",
            "integration.read",
            "collection.read",
        ],
        _ => &[],
    };
    keys.iter().map(|s| s.to_string()).collect()
}
fn resolve(
    role: &str,
    user: Option<(Vec<String>, bool)>,
    group: Vec<(Vec<String>, bool)>,
) -> (BTreeSet<String>, &'static str) {
    let (mut result, basis) = if let Some((p, additive)) = user {
        (
            if additive {
                let mut inherited = resolve(role, None, group).0;
                inherited.extend(p);
                inherited
            } else {
                p.into_iter().collect()
            },
            if additive {
                "User grants supplement inherited access"
            } else {
                "User policy replaces group and legacy permissions"
            },
        )
    } else if !group.is_empty() {
        // A restrictive policy still suppresses role defaults. Additive groups cannot
        // silently undo an existing restriction or an explicit user override.
        let additive = group.iter().all(|(_, additive)| *additive);
        let mut grants = if additive {
            defaults(role)
        } else {
            BTreeSet::new()
        };
        grants.extend(group.into_iter().flat_map(|(permissions, _)| permissions));
        (
            grants,
            if additive {
                "Group actions supplement base role access"
            } else {
                "Matching group policies replace legacy permissions"
            },
        )
    } else {
        (defaults(role), "Legacy role compatibility template")
    };
    // Existing Entra administrators retain only the recovery capability when restricted.
    if role == "admin" {
        result.insert("permissions.manage".into());
    }
    if result.contains("integration.manage") {
        result.insert("integration.read".into());
    }
    (result, basis)
}
pub async fn effective(app: &App, headers: &HeaderMap) -> ApiResult<Value> {
    let u = identity(app, headers)?;
    if let Some(t) = crate::tenants::current() {
        let mut ps = vec![
            "portfolio.read",
            "evidence.read",
            "insights.read",
            "approvals.respond",
        ];
        if t.role == "collector_reader" || t.role == "admin" {
            ps.push("collection.read");
        }
        if t.role == "editor" {
            ps.extend([
                "portfolio.write",
                "reviews.write",
                "insights.read",
                "insights.manage",
            ]);
        }
        // Explicit administrator-managed business API grants apply inside an
        // authorized tenant too, including viewer members. Infrastructure and
        // tenant administration remain separately gated; membership is mandatory.
        let rows = crate::tenants::insights_policies(&app.pool, &u.name, &groups(headers)).await?;
        if !rows.is_empty() {
            let mut user = None;
            let mut inherited = Vec::new();
            for row in rows {
                let values: Vec<String> =
                    serde_json::from_value(row.get::<Value, _>("permissions"))
                        .map_err(|_| invalid("Stored permission policy has an invalid shape."))?;
                if row.get::<&str, _>("subject_type") == "user" {
                    user = Some((values, row.get::<bool, _>("additive")))
                } else {
                    inherited.push((values, row.get::<bool, _>("additive")));
                }
            }
            let (grants, _) = resolve(
                if t.role == "editor" {
                    "editor"
                } else {
                    "viewer"
                },
                user,
                inherited,
            );
            const BUSINESS: &[&str] = &[
                "collection.sources.edit",
                "approvals.respond",
                "portfolio.read",
                "portfolio.write",
                "reviews.write",
                "evidence.read",
                "insights.read",
                "insights.manage",
            ];
            ps.retain(|p| !BUSINESS.contains(p));
            for &p in BUSINESS {
                if grants.contains(p) {
                    ps.push(p);
                }
            }
        }
        return Ok(
            json!({"user":u,"permissions":ps,"tenant":{"code":t.code,"id":t.id},"basis":"Tenant membership","scope":"Selected tenant only"}),
        );
    }
    let gs = groups(headers);
    let rows=sqlx::query(&crate::tenants::sql("SELECT subject_type,subject,permissions,additive FROM permission_policies WHERE (subject_type='user' AND subject=$1) OR (subject_type='group' AND subject=ANY($2)) ORDER BY subject_type,subject"))
        .bind(u.name.to_lowercase()).bind(&gs).fetch_all(&app.pool).await?;
    let mut user = None;
    let mut inherited = Vec::new();
    let mut reasons = Vec::new();
    for row in rows {
        let p: Value = row.get("permissions");
        let ps: Vec<String> = serde_json::from_value(p.clone())
            .map_err(|_| invalid("Stored permission policy has an invalid shape."))?;
        let kind: String = row.get("subject_type");
        reasons.push(
            json!({"subject_type":kind,"subject":row.get::<String,_>("subject"),"permissions":p,"additive":row.get::<bool,_>("additive")}),
        );
        if kind == "user" {
            user = Some((ps, row.get::<bool, _>("additive")))
        } else {
            inherited.push((ps, row.get::<bool, _>("additive")))
        }
    }
    let (permissions, basis) = resolve(&u.role, user, inherited);
    Ok(
        json!({"user":u,"permissions":permissions,"basis":basis,"policies":reasons,"recovery_access":u.role=="admin","scope":"Granted platform features; approvals are assignment-scoped except for administrators"}),
    )
}
pub async fn require(app: &App, headers: &HeaderMap, permission: &str) -> ApiResult<User> {
    let access = effective(app, headers).await?;
    if !access["permissions"]
        .as_array()
        .unwrap()
        .iter()
        .any(|p| p == permission)
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            format!("Missing platform permission: {permission}"),
        ));
    }
    identity(app, headers)
}
pub fn verify_write(app: &App, headers: &HeaderMap) -> ApiResult<User> {
    let user = identity(app, headers)?;
    crate::verify_request(app, headers)?;
    Ok(user)
}
pub async fn write(app: &App, headers: &HeaderMap, p: &str) -> ApiResult<User> {
    require(app, headers, p).await?;
    verify_write(app, headers)
}
pub fn is_platform(route: &str) -> bool {
    !route.starts_with("/api/tenants")
        && route != "/tenants"
        && !route.starts_with("/service")
        && !route.starts_with("/api/admin/")
        && !route.starts_with("/api/sources")
        && !route.starts_with("/api/platform/import")
        && !matches!(route, "/admin" | "/sources")
}
async fn catalog(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<crate::catalog_choices::Query>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, "permissions.manage").await?;
    if let Some(kind) = &q.kind {
        if !["user", "group"].contains(&kind.as_str()) {
            return Err(invalid("Choose a directory user or group."));
        }
        let mut c = app.pool.acquire().await?;
        return Ok(Json(crate::catalog_choices::read(&mut c, &q).await?));
    }
    let rows = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM permission_policies ORDER BY subject_type,subject",
    ))
    .fetch_all(&app.pool)
    .await?;
    let policies:Vec<Value>=rows.iter().map(|r|json!({"subject_type":r.get::<String,_>("subject_type"),"subject":r.get::<String,_>("subject"),"permissions":r.get::<Value,_>("permissions"),"additive":r.get::<bool,_>("additive"),"version":r.get::<i64,_>("version"),"role_grants":r.get::<Value,_>("role_grants"),"direct_permissions":r.get::<Option<Value>,_>("direct_permissions").unwrap_or_else(||r.get("permissions")),"updated_by":r.get::<String,_>("updated_by"),"updated_at":r.get::<chrono::DateTime<chrono::Utc>,_>("updated_at")})).collect();
    let role_groups = configured_groups(&app).await?;

    Ok(Json(
        json!({"directory":[],"directory_search":true,"capabilities":CATALOG.iter().map(|(id,title)|json!({"id":id,"title":title})).collect::<Vec<_>>(),"policies":policies,"effective":effective(&app,&headers).await?,"modules":modules(),"contracts":crate::access::contracts(),"role_groups":role_groups,"templates":{"collector_editor":defaults("collector_editor"),"viewer":defaults("viewer"),"editor":defaults("editor"),"admin":defaults("admin")},"scope":"Grants apply within each module; non-administrator approval access is restricted to assigned tasks. Additive user policies supplement inherited access; replacement user policies override it. Additive group policies supplement role defaults; restrictive groups suppress those defaults. Tenant membership is also required for target workspaces. Collector Editor requires explicit assignment; source editing does not grant job execution or tenant provisioning."}),
    ))
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct MembersQuery {
    q: Option<String>,
    offset: Option<i64>,
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
}
async fn members(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<MembersQuery>,
) -> ApiResult<Json<Value>> {
    require(&app, &headers, "permissions.manage").await?;
    if q.q.as_ref().is_some_and(|v| v.len() > 320)
        || !(0..=1_000_000).contains(&q.offset.unwrap_or(0))
    {
        return Err(invalid("Invalid member search or page."));
    }
    let groups = configured_groups(&app).await?;
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &["name", "upn", "role", "custom"],
    )?;
    let predicate = crate::table_query::predicate("fields", "$4");
    let order = crate::table_query::order("fields", "$5", q.direction.as_deref());
    let sql=format!("{}, page AS MATERIALIZED(SELECT * FROM grid WHERE ($2='' OR strpos(lower(name||' '||upn),lower($2))>0) AND {predicate} ORDER BY {order},tenant_id,object_id LIMIT 51 OFFSET $3) SELECT page.*,p.version,p.additive,p.permissions,p.role_grants,p.direct_permissions FROM page LEFT JOIN permission_policies p ON p.subject_type='user' AND p.subject=lower(page.upn) ORDER BY {order},tenant_id,object_id",include_str!("permission_members.sql"));
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET LOCAL statement_timeout='10000ms'",
    ))
    .execute(&mut *tx)
    .await?;
    let rows = sqlx::query(&crate::tenants::sql(&sql))
        .bind(json!(groups))
        .bind(q.q.as_deref().unwrap_or(""))
        .bind(q.offset.unwrap_or(0))
        .bind(filters)
        .bind(q.sort.as_deref().unwrap_or("name"))
        .fetch_all(&mut *tx)
        .await?;
    let records:Vec<Value>=rows.iter().take(50).map(|r|json!({"id":r.get::<String,_>("object_id"),"directory_id":r.get::<String,_>("tenant_id"),"name":r.get::<String,_>("name"),"upn":r.get::<String,_>("upn"),"role":r.get::<String,_>("role"),"custom":r.get::<bool,_>("custom"),"policy":r.get::<Option<i64>,_>("version").map(|v|json!({"subject_type":"user","subject":r.get::<String,_>("upn").to_lowercase(),"version":v,"additive":r.get::<bool,_>("additive"),"permissions":r.get::<Value,_>("permissions"),"role_grants":r.get::<Value,_>("role_grants"),"direct_permissions":r.get::<Option<Value>,_>("direct_permissions").unwrap_or_else(||r.get("permissions"))}))})).collect();
    Ok(Json(
        json!({"records":records,"next":if rows.len()>50 {Some(q.offset.unwrap_or(0)+50)} else {None},"unresolved_groups":groups.iter().filter(|g|g["object_id"].is_null()).count()}),
    ))
}

async fn configured_groups(app: &App) -> ApiResult<Vec<Value>> {
    let configured: Vec<Value> = ["viewer", "editor", "admin"].into_iter().map(|role| {
        json!({"role":role,"subject":std::env::var(format!("{}_GROUP",role.to_uppercase())).unwrap_or_else(|_|format!("asset-{role}"))})
    }).collect();
    let subjects: Vec<_> = configured
        .iter()
        .filter_map(|g| g["subject"].as_str())
        .collect();
    let directory = std::env::var("MCP_AUTH_TENANT_ID")
        .ok()
        .filter(|v| uuid::Uuid::parse_str(v).is_ok());
    let choices = crate::catalog_choices::read(
        &mut *app.pool.acquire().await?,
        &crate::catalog_choices::Query {
            kind: Some("group".into()),
            tenant: directory,
            names: Some(json!(subjects).to_string()),
            ids: Some(json!(subjects).to_string()),
            limit: Some(200),
            ..Default::default()
        },
    )
    .await?;
    Ok(role_group_links(configured, &choices))
}

fn role_group_links(mut configured: Vec<Value>, choices: &Value) -> Vec<Value> {
    for group in &mut configured {
        group["name"] = group["subject"].clone();
        if choices["has_more"] == true {
            continue;
        }
        let subject = group["subject"].as_str().unwrap_or_default();
        let matches: Vec<_> = choices["records"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|row| {
                row["kind"] == "group"
                    && (row["name"]
                        .as_str()
                        .is_some_and(|name| name.eq_ignore_ascii_case(subject))
                        || row["id"]
                            .as_str()
                            .is_some_and(|id| id.eq_ignore_ascii_case(subject)))
            })
            .collect();
        if let [row] = matches.as_slice() {
            if let (Some(id), Some(directory)) = (row["id"].as_str(), row["directory_id"].as_str())
            {
                if uuid::Uuid::parse_str(id).is_ok() && uuid::Uuid::parse_str(directory).is_ok() {
                    group["object_id"] = json!(id);
                    group["directory_id"] = json!(directory);
                    group["name"] = row["name"].clone();
                }
            }
        }
    }
    configured
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Policy {
    subject_type: String,
    subject: String,
    permissions: Vec<String>,
    version: i64,
    reason: String,
    #[serde(default)]
    additive: bool,
    #[serde(default)]
    remove: bool,
    #[serde(default)]
    action: PolicyAction,
    #[serde(default)]
    role: Option<String>,
}
#[derive(Default, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
enum PolicyAction {
    Add,
    GrantRole,
    RevokeRole,
    RevokeDirect,
    #[default]
    Replace,
}

// Additions never change an existing policy's inheritance or remove its grants.
// Older callers without action retain their explicit replacement semantics.
fn apply_action(p: &mut Policy, old: Option<(Vec<String>, bool)>) {
    if p.action == PolicyAction::Add && !p.remove {
        p.additive = old.as_ref().is_none_or(|(_, additive)| *additive);
        if let Some((permissions, _)) = old {
            p.permissions.extend(permissions);
        }
        p.permissions.sort();
        p.permissions.dedup();
    }
}

// Role contributions are kept separately so overlapping grants survive removal.
fn apply_stored(p: &mut Policy, row: Option<&sqlx::postgres::PgRow>) -> ApiResult<Value> {
    let old: Vec<String> = row
        .map(|r| serde_json::from_value(r.get::<Value, _>("permissions")))
        .transpose()
        .map_err(|_| invalid("Invalid stored grants"))?
        .unwrap_or_default();
    let mut direct: Vec<String> = row
        .map(|r| {
            serde_json::from_value(
                r.get::<Option<Value>, _>("direct_permissions")
                    .unwrap_or_else(|| json!(old)),
            )
        })
        .transpose()
        .map_err(|_| invalid("Invalid stored direct grants"))?
        .unwrap_or_default();
    let mut roles: std::collections::BTreeMap<String, Vec<String>> = row
        .map(|r| serde_json::from_value(r.get::<Value, _>("role_grants")))
        .transpose()
        .map_err(|_| invalid("Invalid stored roles"))?
        .unwrap_or_default();
    if matches!(
        p.action,
        PolicyAction::GrantRole | PolicyAction::RevokeRole | PolicyAction::RevokeDirect
    ) {
        p.additive = row.is_none_or(|r| r.get("additive"));
        let key = p
            .role
            .as_deref()
            .ok_or_else(|| invalid("Select a custom role."))?;
        match p.action {
            PolicyAction::GrantRole => {
                roles.insert(key.into(), defaults(key).into_iter().collect());
            }
            PolicyAction::RevokeRole => {
                roles.remove(key);
            }
            PolicyAction::RevokeDirect => {
                direct.retain(|id| id != key);
            }
            _ => unreachable!(),
        }
    } else {
        if p.action == PolicyAction::Add && !p.remove {
            direct.extend(p.permissions.clone());
        } else {
            direct = p.permissions.clone();
            roles.clear();
        }
        apply_action(p, row.map(|r| (old, r.get("additive"))));
    }
    direct.sort();
    direct.dedup();
    p.permissions = direct
        .iter()
        .cloned()
        .chain(roles.values().flatten().cloned())
        .collect();
    p.permissions.sort();
    p.permissions.dedup();
    Ok(json!({"direct":direct,"roles":roles}))
}

fn authorize_subject(actor: &User, headers: &HeaderMap, p: &Policy) -> ApiResult<()> {
    if actor.role != "admin"
        && ((p.subject_type == "user" && p.subject == actor.name.to_lowercase())
            || (p.subject_type == "group" && groups(headers).contains(&p.subject)))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "A platform administrator must change permissions that apply to you.".into(),
        ));
    }
    Ok(())
}
fn validate(p: &mut Policy) -> ApiResult<()> {
    if matches!(p.action, PolicyAction::GrantRole | PolicyAction::RevokeRole)
        && !matches!(
            p.role.as_deref(),
            Some("collector_editor" | "viewer" | "editor" | "admin")
        )
    {
        return Err(invalid("Unknown custom role."));
    }
    if p.action == PolicyAction::RevokeDirect
        && !CATALOG.iter().any(|(id, _)| Some(*id) == p.role.as_deref())
    {
        return Err(invalid("Unknown custom permission."));
    }
    if p.remove && p.action != PolicyAction::Replace {
        return Err(invalid(
            "Choose restore inherited access to remove a policy.",
        ));
    }
    p.subject = p.subject.trim().to_lowercase();
    if !matches!(p.subject_type.as_str(), "user" | "group")
        || p.subject.is_empty()
        || p.subject.len() > 320
        || p.subject.chars().any(char::is_control)
        || p.subject.contains(',')
        || (p.subject_type == "user" && !p.subject.contains('@'))
    {
        return Err(invalid(
            "Select a user email or the exact group claim supplied by SSO.",
        ));
    }
    if p.reason.trim().is_empty() || p.reason.len() > 2000 || p.version < 0 {
        return Err(invalid(
            "A change reason and current policy version are required.",
        ));
    }
    p.permissions.sort();
    p.permissions.dedup();
    if p.permissions
        .iter()
        .any(|v| !CATALOG.iter().any(|(k, _)| k == v))
    {
        return Err(invalid("Unknown or non-platform permission."));
    }
    for (write, read) in [
        ("collection.sources.edit", "collection.read"),
        ("insights.manage", "insights.read"),
        ("portfolio.write", "portfolio.read"),
        ("reviews.write", "portfolio.read"),
        ("ad.export", "ad.read"),
        ("ad.ingest", "ad.read"),
    ] {
        if p.permissions.iter().any(|p| p == write) && !p.permissions.iter().any(|p| p == read) {
            return Err(invalid(&format!("{write} requires {read}.")));
        }
    }
    Ok(())
}
async fn change(
    State(app): State<App>,
    headers: HeaderMap,
    Json(mut p): Json<Policy>,
) -> ApiResult<Json<Value>> {
    let actor = write(&app, &headers, "permissions.manage").await?;
    validate(&mut p)?;
    authorize_subject(&actor, &headers, &p)?;
    let mut tx = app.pool.begin().await?;
    // Serialize policy administration only; never acquire a collection lock.
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(72031012)",
    ))
    .execute(&mut *tx)
    .await?;
    let old=sqlx::query(&crate::tenants::sql("SELECT permissions,version,additive,role_grants,direct_permissions FROM permission_policies WHERE subject_type=$1 AND subject=$2 FOR UPDATE")).bind(&p.subject_type).bind(&p.subject).fetch_optional(&mut *tx).await?;
    let before = old.as_ref().map(|r| r.get::<Value, _>("permissions"));
    let before_additive = old.as_ref().map(|r| r.get::<bool, _>("additive"));
    let version = old.as_ref().map_or(0, |r| r.get::<i64, _>("version"));
    if version != p.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Policy changed. Reload and preview again.".into(),
        ));
    }
    let grants = apply_stored(&mut p, old.as_ref())?;
    validate(&mut p)?;
    if actor.role != "admin"
        && (p.permissions.iter().any(|s| s == "permissions.manage")
            || before.as_ref().is_some_and(|v| {
                v.as_array()
                    .unwrap()
                    .iter()
                    .any(|p| p == "permissions.manage")
            }))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Only an Entra recovery administrator can delegate permission administration.".into(),
        ));
    }
    let after = if p.remove {
        None
    } else {
        Some(json!(p.permissions))
    };
    let next_version: i64 = if p.remove {
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM permission_policies WHERE subject_type=$1 AND subject=$2",
        ))
        .bind(&p.subject_type)
        .bind(&p.subject)
        .execute(&mut *tx)
        .await?;
        0
    } else {
        // Never reuse a revision after deleting and recreating a subject policy.
        sqlx::query_scalar(&crate::tenants::sql("INSERT INTO permission_policies(subject_type,subject,permissions,updated_by,additive,role_grants,direct_permissions) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT(subject_type,subject) DO UPDATE SET permissions=EXCLUDED.permissions,updated_by=EXCLUDED.updated_by,additive=EXCLUDED.additive,role_grants=EXCLUDED.role_grants,direct_permissions=EXCLUDED.direct_permissions,version=EXCLUDED.version,updated_at=now() RETURNING version"))
        .bind(&p.subject_type).bind(&p.subject).bind(&after).bind(&actor.name).bind(p.additive).bind(&grants["roles"]).bind(&grants["direct"]).fetch_one(&mut *tx).await?
    };
    sqlx::query(&crate::tenants::sql("INSERT INTO permission_changes(actor,subject_type,subject,before_policy,after_policy,reason,before_additive,after_additive,before_grants,after_grants) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)")).bind(&actor.name).bind(&p.subject_type).bind(&p.subject).bind(before).bind(after).bind(p.reason.trim()).bind(before_additive).bind(if p.remove {None} else {Some(p.additive)}).bind(old.as_ref().map(|r|json!({"roles":r.get::<Value,_>("role_grants"),"direct":r.get::<Option<Value>,_>("direct_permissions").unwrap_or_else(||r.get("permissions"))}))).bind(if p.remove {None} else {Some(grants)}).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true,"version":next_version})))
}
async fn history(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    require(&app, &headers, "permissions.manage").await?;
    let rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(p) FROM (SELECT * FROM permission_changes ORDER BY id DESC LIMIT 100) p",
    ))
    .fetch_all(&app.pool)
    .await?;
    Ok(Json(json!({"changes":rows})))
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/permissions", get(catalog).put(change))
        .route("/api/permissions/history", get(history))
        .route("/api/permissions/members", get(members))
        .route("/api/permissions/preview", post(preview))
}
async fn preview(
    State(app): State<App>,
    headers: HeaderMap,
    Json(mut p): Json<Policy>,
) -> ApiResult<Json<Value>> {
    let actor = write(&app, &headers, "permissions.manage").await?;
    validate(&mut p)?;
    authorize_subject(&actor, &headers, &p)?;
    let row = sqlx::query(&crate::tenants::sql("SELECT permissions,additive,version,role_grants,direct_permissions FROM permission_policies WHERE subject_type=$1 AND subject=$2"))
        .bind(&p.subject_type).bind(&p.subject).fetch_optional(&app.pool).await?;
    if row.as_ref().map_or(0, |r| r.get::<i64, _>("version")) != p.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Policy changed. Reload and preview again.".into(),
        ));
    }
    let before: Vec<String> = row
        .as_ref()
        .map(|r| serde_json::from_value(r.get::<Value, _>("permissions")))
        .transpose()
        .map_err(|_| invalid("Stored permission policy has an invalid shape."))?
        .unwrap_or_default();
    apply_stored(&mut p, row.as_ref())?;
    validate(&mut p)?;
    let after = if p.remove {
        vec![]
    } else {
        p.permissions.clone()
    };
    let added: Vec<_> = after.iter().filter(|v| !before.contains(v)).collect();
    let removed: Vec<_> = before.iter().filter(|v| !after.contains(v)).collect();
    if actor.role != "admin"
        && (p
            .permissions
            .iter()
            .chain(before.iter())
            .any(|s| s == "permissions.manage"))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Only an Entra recovery administrator can delegate permission administration.".into(),
        ));
    }
    let effective_change = if p.subject_type == "user"
        && p.subject == actor.name.to_lowercase()
        && crate::tenants::current().is_none()
    {
        let current = effective(&app, &headers).await?;
        let old: BTreeSet<String> = serde_json::from_value(current["permissions"].clone())
            .map_err(|_| invalid("Invalid effective grants"))?;
        let groups = current["policies"]
            .as_array()
            .into_iter()
            .flatten()
            .filter(|p| p["subject_type"] == "group")
            .map(|p| {
                Ok((
                    serde_json::from_value(p["permissions"].clone())
                        .map_err(|_| invalid("Invalid group grants"))?,
                    p["additive"] == true,
                ))
            })
            .collect::<ApiResult<Vec<(Vec<String>, bool)>>>()?;
        let next = resolve(
            &actor.role,
            if p.remove {
                None
            } else {
                Some((p.permissions.clone(), p.additive))
            },
            groups,
        )
        .0;
        Some(
            json!({"added":next.difference(&old).collect::<Vec<_>>(),"removed":old.difference(&next).collect::<Vec<_>>(),"retained":old.intersection(&next).count()}),
        )
    } else {
        None
    };
    let effect = if p.remove {
        "Remove the explicit policy and restore inherited access. Access may increase."
    } else if p.action == PolicyAction::Add {
        "Add permissions. Existing grants and inheritance are preserved."
    } else if p.additive {
        "Replace explicit additions; inherited access is retained."
    } else {
        "Replace access. Unselected inherited permissions will no longer apply; administrator recovery is retained."
    };
    Ok(Json(
        json!({"subject":p.subject,"permissions":p.permissions,"effect":effect,"added":added,"removed":removed,"effective_change":effective_change,"additive":p.additive,"scope":"Changes listed are explicit policy grants. Group membership and role determine inherited access. Target workspace membership is still required.","version":p.version}),
    ))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn role_links_require_one_exact_collected_group() {
        let configured = vec![json!({"role":"admin","subject":"configured-admins"})];
        let row = json!({"kind":"group","id":"11111111-1111-4111-8111-111111111111","directory_id":"22222222-2222-4222-8222-222222222222","name":"Configured-Admins"});
        let choices = json!({"records":[row.clone()],"has_more":false});
        let linked = role_group_links(configured.clone(), &choices);
        assert_eq!(linked[0]["object_id"], row["id"]);
        assert_eq!(linked[0]["name"], "Configured-Admins");
        let mut duplicate = row.clone();
        duplicate["id"] = json!("33333333-3333-4333-8333-333333333333");
        for result in [
            json!({"records":[]}),
            json!({"records":[row.clone(),duplicate]}),
            json!({"records":[row.clone()],"has_more":true}),
        ] {
            assert!(role_group_links(configured.clone(), &result)[0]["object_id"].is_null());
        }
        let mut invalid = row.clone();
        invalid["directory_id"] = json!("DSUS");
        assert!(
            role_group_links(configured, &json!({"records":[invalid]}))[0]["object_id"].is_null()
        );
        let by_id = vec![json!({"role":"admin","subject":row["id"]})];
        assert_eq!(
            role_group_links(by_id, &choices)[0]["name"],
            "Configured-Admins"
        );
    }
    #[test]
    fn direct_additions_preserve_inheritance_and_existing_restrictions() {
        let grant = vec!["collection.read".into(), "collection.sources.edit".into()];
        let (p, _) = resolve("admin", Some((grant.clone(), true)), vec![]);
        assert!(defaults("admin").is_subset(&p));
        assert!(p.contains("collection.sources.edit"));
        let (p, _) = resolve(
            "viewer",
            Some((grant.clone(), true)),
            vec![(vec!["ad.read".into()], false)],
        );
        assert!(p.contains("ad.read"));
        assert!(p.contains("collection.sources.edit"));
        assert!(!p.contains("insights.read"));
        let mut change: Policy = serde_json::from_value(json!({"subject_type":"user","subject":"person@example.invalid","permissions":grant,"version":2,"reason":"Explicit assignment","action":"add"})).unwrap();
        apply_action(&mut change, Some((vec!["ad.read".into()], false)));
        assert!(
            !change.additive,
            "Adding must not silently lift an existing restriction"
        );
        assert!(change.permissions.contains(&"ad.read".into()));
        assert!(change
            .permissions
            .contains(&"collection.sources.edit".into()));
        apply_action(&mut change, None);
        assert!(
            change.additive,
            "A new addition must retain inherited access"
        );
    }
    #[test]
    fn collector_editor_is_explicit_never_inherited_from_administration() {
        for role in ["admin", "editor", "viewer", "member"] {
            assert!(!resolve(role, None, vec![])
                .0
                .contains("collection.sources.edit"));
        }
        let grant = defaults("collector_editor").into_iter().collect::<Vec<_>>();
        assert!(!grant.contains(&"collection.write".into()));
        assert!(!grant.contains(&"permissions.manage".into()));
        for role in ["admin", "viewer", "member"] {
            assert!(resolve(role, None, vec![(grant.clone(), true)])
                .0
                .contains("collection.sources.edit"));
            assert!(
                !resolve(role, Some((vec![], false)), vec![(grant.clone(), true)])
                    .0
                    .contains("collection.sources.edit")
            );
            assert!(!resolve(role, None, vec![])
                .0
                .contains("collection.sources.edit"));
        }
        for route in [
            "/service/api/setup-definitions",
            "/service/api/connections/:id",
            "/api/admin/connections/:id",
        ] {
            assert!(capability_contract(
                route,
                "POST",
                "collection.sources.edit"
            ));
        }
    }
    #[test]
    fn additive_actions_preserve_viewer_reads_without_overriding_restrictions() {
        let actions = vec!["portfolio.read".into(), "reviews.write".into()];
        let (p, _) = resolve("viewer", None, vec![(actions.clone(), true)]);
        assert!(defaults("viewer").is_subset(&p));
        assert!(p.contains("reviews.write"));
        assert!(!p.contains("portfolio.write"));
        assert!(!p.contains("permissions.manage"));
        let (p, _) = resolve(
            "viewer",
            None,
            vec![(actions.clone(), true), (vec!["ad.read".into()], false)],
        );
        assert!(p.contains("reviews.write"));
        assert!(!p.contains("insights.read"));
        let (p, _) = resolve(
            "viewer",
            Some((vec!["ad.read".into()], false)),
            vec![(actions, true)],
        );
        assert_eq!(p, BTreeSet::from(["ad.read".into()]));
        let (p, _) = resolve("member", None, vec![(vec!["ad.read".into()], true)]);
        assert_eq!(p, BTreeSet::from(["ad.read".into()]));
    }
    #[test]
    fn viewer_modules_are_read_only_and_policies_remain_authoritative() {
        let (p, _) = resolve("viewer", None, vec![]);
        for capability in [
            "portfolio.read",
            "evidence.read",
            "ad.read",
            "insights.read",
            "integration.read",
            "collection.read",
        ] {
            assert!(p.contains(capability));
        }
        for capability in [
            "permissions.manage",
            "access.read",
            "contracts.read",
            "integration.manage",
            "portfolio.write",
            "ad.ingest",
        ] {
            assert!(!p.contains(capability));
        }
        let (p, _) = resolve(
            "viewer",
            Some((vec!["collection.read".into()], false)),
            vec![],
        );
        assert_eq!(p, BTreeSet::from(["collection.read".into()]));
        let (p, _) = resolve(
            "member",
            Some((vec!["integration.manage".into()], false)),
            vec![],
        );
        assert!(p.contains("integration.read"));
        assert!(!capability_contract(
            "/service/api/delta",
            "POST",
            "collection.write"
        ));
        assert!(capability_contract(
            "/service/api/delta",
            "GET",
            "collection.read"
        ));
    }
    #[test]
    fn narrower_policies_override_legacy_roles() {
        let (p, _) = resolve("editor", Some((vec!["ad.read".into()], false)), vec![]);
        assert_eq!(p, BTreeSet::from(["ad.read".into()]));
        let (p, _) = resolve(
            "viewer",
            None,
            vec![
                (vec!["ad.read".into()], false),
                (vec!["ad.export".into()], false),
            ],
        );
        assert_eq!(p.len(), 2);
        assert!(!p.contains("portfolio.read"));
        let (p, _) = resolve("admin", Some((vec![], false)), vec![]);
        assert_eq!(p, BTreeSet::from(["permissions.manage".into()]));
    }
}
