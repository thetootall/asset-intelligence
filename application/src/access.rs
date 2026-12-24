//! The API role contract is both published documentation and the authorization gate.
use crate::{identity, ApiError, ApiResult, App};
use axum::{
    extract::{MatchedPath, Query, Request, State},
    http::{HeaderMap, StatusCode},
    middleware::Next,
    response::{Html, IntoResponse, Response},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use std::time::Instant;

#[derive(Clone, Serialize)]
pub struct Contract {
    pub(crate) method: &'static str,
    pub(crate) route: &'static str,
    pub(crate) title: &'static str,
    pub(crate) permission: &'static str,
    roles: &'static [&'static str],
    authorization: &'static str,
}
const READ: &[&str] = &["viewer", "editor", "admin"];
const WRITE: &[&str] = &["editor", "admin"];
const ADMIN: &[&str] = &["admin"];
pub fn contracts() -> Vec<Contract> {
    let mut rows = Vec::new();
    let mut add = |method, route, title, permission, roles| {
        rows.push(Contract {
            method,
            route,
            title,
            permission,
            roles: if permission == "collection.read"
                || permission == "integration.read"
                || permission == "insights.read"
            {
                READ
            } else {
                roles
            },
            authorization: if permission == "collection.write"
                && route.starts_with("/api/collection/")
                || matches!(
                    route,
                    "/api/database"
                        | "/api/scheduler"
                        | "/api/scheduler/preview"
                        | "/api/database/tables/:id"
                        | "/api/mcp/admin"
                        | "/api/mcp/service"
                        | "/api/mcp/users"
                        | "/api/portfolio/approvals/assignment"
                ) {
                "Capability policy and administrator role required"
            } else if crate::permissions::capability_contract(route, method, permission) {
                "Capability policy"
            } else {
                "Administrator role required"
            },
        })
    };
    add(
        "GET",
        "/api/database",
        "Database health and table inventory",
        "permissions.manage",
        ADMIN,
    );
    add(
        "GET",
        "/api/scheduler",
        "Scheduler jobs and configuration",
        "permissions.manage",
        ADMIN,
    );
    add(
        "POST",
        "/api/scheduler/preview",
        "Preview scheduler configuration",
        "permissions.manage",
        ADMIN,
    );
    add(
        "PUT",
        "/api/scheduler",
        "Save scheduler configuration",
        "permissions.manage",
        ADMIN,
    );
    add(
        "GET",
        "/api/database/tables/:id",
        "Database table schema",
        "permissions.manage",
        ADMIN,
    );
    add(
        "GET",
        "/api/notifications/performance",
        "Performance alert queue",
        "session.read",
        READ,
    );
    add(
        "GET",
        "/api/portfolio/approvals",
        "Portfolio SVR alignment approvals",
        "portfolio.read",
        READ,
    );
    add(
        "PUT",
        "/api/portfolio/approvals",
        "Review SVR asset and Entra alignment",
        "approvals.respond",
        READ,
    );
    add(
        "PUT",
        "/api/portfolio/approvals/assignment",
        "Assign a Portfolio approval (administrators only)",
        "permissions.manage",
        ADMIN,
    );
    add(
        "GET",
        "/api/portfolio/approvals/notifications",
        "My approvals awaiting a response",
        "portfolio.read",
        READ,
    );
    for route in ["/api/session", "/service/api/session"] {
        add("GET", route, "Signed-in session", "session.read", READ);
    }
    add(
        "GET",
        "/api/profile",
        "Signed-in user's own collected profile",
        "session.read",
        &["member", "viewer", "editor", "admin"],
    );
    for route in ["/api/access/events", "/service/api/access/events"] {
        add(
            "GET",
            route,
            "Authentication and API activity",
            "access.read",
            ADMIN,
        );
    }
    for route in ["/api/contracts", "/service/api/contracts"] {
        add("GET", route, "API role contracts", "contracts.read", ADMIN);
    }
    add(
        "GET",
        "/api/bootstrap",
        "Portfolio workspace",
        "portfolio.read",
        READ,
    );
    add(
        "POST",
        "/api/assets",
        "Create portfolio entry",
        "portfolio.write",
        WRITE,
    );
    add(
        "GET",
        "/api/portfolio/catalog",
        "Portfolio directory choices",
        "portfolio.read",
        READ,
    );
    add(
        "GET",
        "/api/portfolio/preview",
        "Preview portfolio application evidence",
        "portfolio.read",
        READ,
    );
    add(
        "GET",
        "/api/portfolio/contracts",
        "Portfolio API and source inspector",
        "contracts.read",
        ADMIN,
    );
    add(
        "GET",
        "/api/portfolio/snapshots/:id",
        "Portfolio snapshot evidence",
        "portfolio.read",
        READ,
    );
    add(
        "PATCH",
        "/api/assets/:id",
        "Update asset governance",
        "portfolio.write",
        WRITE,
    );
    add(
        "PATCH",
        "/api/findings/:id",
        "Review finding",
        "reviews.write",
        WRITE,
    );
    add(
        "GET",
        "/api/audit",
        "Management decision history",
        "portfolio.read",
        READ,
    );
    add(
        "GET",
        "/api/reports/:name",
        "Export portfolio report",
        "portfolio.read",
        READ,
    );
    for (route, title) in [
        (
            "/api/shadow-ai",
            "Shadow AI security and authentication evidence",
        ),
        ("/api/it/bootstrap", "IT / Entra workspace"),
        ("/api/it/applications/:id", "Technical application"),
        (
            "/api/it/applications/:id/connections",
            "Application connections",
        ),
        ("/api/it/report.csv", "Export IT landscape"),
        ("/api/objects", "Connected object"),
        ("/api/objects/people", "Connected people page"),
        ("/api/it/activity", "People and activity"),
    ] {
        add("GET", route, title, "evidence.read", READ);
    }
    add(
        "PUT",
        "/api/shadow-ai/selection",
        "Select additional Defender applications",
        "portfolio.write",
        WRITE,
    );
    add(
        "GET",
        "/api/shadow-ai/relationships",
        "Read Shadow AI Entra and asset relationships",
        "portfolio.read",
        READ,
    );
    add(
        "PUT",
        "/api/shadow-ai/relationships",
        "Review Shadow AI Entra and asset relationships",
        "portfolio.write",
        WRITE,
    );
    add(
        "GET",
        "/api/shadow-ai/links",
        "Reviewed Shadow AI to SVR links",
        "portfolio.read",
        READ,
    );
    add(
        "PUT",
        "/api/shadow-ai/links",
        "Review Shadow AI to SVR links",
        "portfolio.write",
        WRITE,
    );
    add(
        "PATCH",
        "/api/it/applications/:id",
        "Update IT governance",
        "portfolio.write",
        WRITE,
    );
    for (route, title) in [
        ("/api/platform/import-portfolio", "Import initial portfolio"),
        ("/api/platform/import-it", "Import IT landscape"),
        (
            "/api/admin/import-portfolio",
            "Import initial portfolio (legacy)",
        ),
        ("/api/admin/import-it", "Import IT landscape (legacy)"),
        ("/api/admin/ingest", "Ingest initial sources (legacy)"),
        ("/service/api/ingest", "Ingest initial sources"),
    ] {
        add("POST", route, title, "collection.write", ADMIN);
    }
    for route in ["/api/admin/connections/:id", "/service/api/connections/:id"] {
        add(
            "PATCH",
            route,
            "Configure source connection",
            "collection.sources.edit",
            WRITE,
        );
    }
    for (route, title) in [
        ("/api/admin/status", "Collection status (legacy)"),
        ("/service/api/status", "Collection status"),
        ("/service/api/endpoints", "Source endpoint contracts"),
        ("/api/sources", "Source catalog (legacy)"),
        ("/api/sources/:id/rows", "Source rows (legacy)"),
        ("/api/sources/:id/row/:row_id", "Raw source row (legacy)"),
        ("/api/sources/:id/export.csv", "Export source (legacy)"),
        ("/service/api/sources", "Source catalog"),
        ("/service/api/sources/:id", "Source metadata"),
        ("/service/api/sources/:id/rows", "Source rows"),
        ("/service/api/sources/:id/row/:row_id", "Raw source row"),
        ("/service/api/sources/:id/export.csv", "Export source"),
        ("/service/api/delta", "Collection runs"),
        ("/service/api/delta/plan", "Preview dependency plan"),
        ("/service/api/delta/:id", "Collection run detail"),
        ("/service/api/delta/:id/changes", "Committed delta changes"),
        (
            "/service/api/tenants/:code/sources/:id/rows",
            "Tenant source rows",
        ),
        (
            "/service/api/tenants/:code/sources/:id/export.csv",
            "Export tenant source",
        ),
        (
            "/service/api/tenants/:code/delta",
            "Tenant collector status and shaping",
        ),
        (
            "/service/api/tenants/:code/delta/plan",
            "Tenant dependency plan",
        ),
        (
            "/service/api/tenants/:code/delta/:id",
            "Tenant collection run detail",
        ),
        (
            "/service/api/tenants/:code/delta/:id/changes",
            "Tenant committed changes",
        ),
    ] {
        add("GET", route, title, "collection.read", ADMIN);
    }
    for (route, title) in [
        (
            "/service/api/tenants/:code/connectivity",
            "Test tenant collector connectivity",
        ),
        (
            "/service/api/tenants/:code/delta",
            "Start tenant collection",
        ),
        (
            "/service/api/tenants/:code/delta/:id/retry",
            "Resume tenant collection",
        ),
    ] {
        add("POST", route, title, "collection.write", ADMIN);
    }
    add(
        "GET",
        "/api/collection/jobs",
        "Collection jobs and dependency status",
        "collection.read",
        READ,
    );
    for (route, title) in [
        ("/api/collection/plan", "Preview collection dependencies"),
        ("/api/collection/jobs/:id", "Collection job detail"),
    ] {
        add("GET", route, title, "collection.read", READ);
    }
    for (route, title) in [
        ("/api/collection/jobs", "Queue collection job"),
        (
            "/api/collection/jobs/:id/resume",
            "Resume unfinished collection job",
        ),
        (
            "/api/collection/jobs/:id/cancel",
            "Cancel an inactive collection job",
        ),
    ] {
        add("POST", route, title, "collection.write", ADMIN);
    }
    add(
        "GET",
        "/service/api/jira",
        "Jira SVR configuration and readiness",
        "collection.read",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/jira",
        "Configure Jira SVR connector",
        "collection.write",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/jira/test",
        "Validate Jira SVR connectivity",
        "collection.write",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/delta",
        "Start live collection",
        "collection.write",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/delta/:id/retry",
        "Resume live collection",
        "collection.write",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/delta/:id/cancel",
        "Cancel inactive live collection",
        "collection.write",
        ADMIN,
    );
    for (method, route, title, permission, roles) in [
        (
            "GET",
            "/api/ad/bootstrap",
            "Classic AD inventory",
            "ad.read",
            READ,
        ),
        (
            "GET",
            "/api/ad/containers",
            "Classic AD container page",
            "ad.read",
            READ,
        ),
        (
            "GET",
            "/api/ad/members",
            "Classic AD membership page",
            "ad.read",
            READ,
        ),
        (
            "GET",
            "/api/ad/object",
            "Classic AD object properties",
            "ad.read",
            READ,
        ),
        (
            "GET",
            "/api/ad/export.csv",
            "Export Classic AD",
            "ad.export",
            READ,
        ),
        (
            "POST",
            "/api/ad/import",
            "Seed Classic AD snapshot",
            "ad.ingest",
            ADMIN,
        ),
        (
            "GET",
            "/api/permissions",
            "Permission manager",
            "permissions.manage",
            ADMIN,
        ),
        (
            "PUT",
            "/api/permissions",
            "Update feature permissions",
            "permissions.manage",
            ADMIN,
        ),
        (
            "GET",
            "/api/permissions/members",
            "Permission group members",
            "permissions.manage",
            ADMIN,
        ),
        (
            "GET",
            "/api/permissions/history",
            "Permission change history",
            "permissions.manage",
            ADMIN,
        ),
        (
            "POST",
            "/api/permissions/preview",
            "Preview permission policy",
            "permissions.manage",
            ADMIN,
        ),
    ] {
        add(method, route, title, permission, roles);
    }
    add(
        "GET",
        "/api/tenants",
        "Available tenant workspaces",
        "session.read",
        &["viewer", "editor", "admin", "member"],
    );
    add(
        "POST",
        "/api/tenants",
        "Create isolated tenant",
        "tenants.manage",
        ADMIN,
    );
    for (route, title) in [
        ("/api/tenants/:code/provision", "Retry tenant provisioning"),
        ("/api/tenants/:code/members", "Change tenant membership"),
        ("/api/tenants/:code/disable", "Disable tenant"),
        (
            "/api/tenants/:code/connectivity",
            "Test federated collector connectivity",
        ),
        ("/api/tenants/:code/collection", "Start tenant collection"),
        (
            "/api/tenants/:code/collection/:id/retry",
            "Resume tenant collection",
        ),
    ] {
        add("POST", route, title, "tenants.manage", ADMIN);
    }
    add(
        "GET",
        "/api/tenants/:code/collection",
        "Tenant collection status",
        "collection.read",
        ADMIN,
    );
    add(
        "GET",
        "/api/integration",
        "Tenant integration assessment",
        "integration.read",
        ADMIN,
    );
    add(
        "POST",
        "/api/integration/mappings",
        "Save tenant integration user mapping",
        "integration.manage",
        ADMIN,
    );
    add(
        "POST",
        "/api/integration/dispositions",
        "Save tenant migration disposition",
        "integration.manage",
        ADMIN,
    );
    for route in ["/api/endpoints/records", "/api/endpoints/devices/:id"] {
        add("GET", route, "Endpoint inventory", "collection.read", READ);
    }
    for route in [
        "/api/insights/dashboard/endpoints",
        "/api/insights/catalog",
        "/api/insights/identity/catalog",
        "/api/insights/identity/report",
        "/api/insights/m365/trend",
        "/api/insights/m365/dashboard",
        "/api/insights/m365/catalog",
        "/api/insights/m365/snapshots",
        "/api/insights/m365/compare",
        "/api/insights/m365/rows",
        "/api/insights/m365/storage",
        "/api/insights/dashboard",
        "/api/insights/dashboard/migration",
        "/api/insights/dashboard/domains",
        "/api/insights/dashboard/groups",
        "/api/insights/dashboard/shadow-ai",
        "/api/insights/dashboard/executive",
        "/api/insights/dashboard-views",
        "/api/insights/saved-reports",
        "/api/insights/daily",
        "/api/insights/records",
        "/api/insights/records.csv",
        "/api/insights/report",
        "/api/insights/report.csv",
    ] {
        add(
            "GET",
            route,
            "Insights evidence report",
            "insights.read",
            WRITE,
        );
    }
    add(
        "POST",
        "/api/insights/dashboard-views",
        "Create dashboard view",
        "insights.manage",
        WRITE,
    );
    add(
        "PUT",
        "/api/insights/dashboard-views/:id",
        "Update dashboard view",
        "insights.manage",
        WRITE,
    );
    add(
        "POST",
        "/api/insights/saved-reports",
        "Create shared report",
        "insights.manage",
        WRITE,
    );
    add(
        "PUT",
        "/api/insights/saved-reports/:id",
        "Update shared report",
        "insights.manage",
        WRITE,
    );
    add(
        "POST",
        "/mcp",
        "Agent tools (each tool enforces its API capability)",
        "session.read",
        READ,
    );
    add("GET", "/mcp", "MCP transport", "session.read", READ);
    add(
        "GET",
        "/api/mcp/admin",
        "MCP administration",
        "permissions.manage",
        ADMIN,
    );
    add(
        "PUT",
        "/api/mcp/service",
        "Configure MCP service",
        "permissions.manage",
        ADMIN,
    );
    add(
        "PUT",
        "/api/mcp/users",
        "Manage MCP user access",
        "permissions.manage",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/jamf",
        "Read Jamf connection",
        "collection.read",
        READ,
    );
    add(
        "PUT",
        "/service/api/jamf",
        "Configure Jamf connection",
        "collection.sources.edit",
        WRITE,
    );
    add(
        "POST",
        "/service/api/jamf/check",
        "Validate Jamf read access",
        "collection.sources.edit",
        WRITE,
    );
    add(
        "GET",
        "/api/jamf/devices",
        "Browse Jamf computers",
        "evidence.read",
        READ,
    );
    add(
        "GET",
        "/api/jamf/devices/:id",
        "Read Jamf computer",
        "evidence.read",
        READ,
    );
    add(
        "GET",
        "/service/api/source-definitions",
        "Read editable collector source definitions",
        "collection.sources.edit",
        READ,
    );
    add(
        "GET",
        "/service/api/configuration-profiles/:id",
        "Read full collector configuration profiles",
        "collection.sources.edit",
        READ,
    );
    add(
        "POST",
        "/service/api/configuration-profiles/:id/preview",
        "Preview collector configuration changes",
        "collection.sources.edit",
        WRITE,
    );
    add(
        "GET",
        "/service/api/collector-scopes/:id",
        "Read versioned collector scope",
        "collection.read",
        READ,
    );
    add(
        "PUT",
        "/service/api/collector-scopes/:id",
        "Save scope for future collection jobs",
        "collection.sources.edit",
        WRITE,
    );
    add(
        "PUT",
        "/service/api/source-definitions/:id",
        "Change collector source definition",
        "collection.sources.edit",
        WRITE,
    );
    add(
        "GET",
        "/service/api/setup",
        "View ingestion setup",
        "collection.read",
        READ,
    );
    add(
        "POST",
        "/service/api/setup-definitions",
        "Define staged source",
        "collection.sources.edit",
        WRITE,
    );
    add(
        "POST",
        "/service/api/setup/:id",
        "Configure ingestion schedule",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/sharepoint/config",
        "SharePoint connection configuration",
        "collection.read",
        READ,
    );
    add(
        "POST",
        "/service/api/sharepoint/browse",
        "Browse SharePoint as signed-in user",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/portfolio-assessments",
        "List quality assessments",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/portfolio-settings",
        "Read saved portfolio input and rules",
        "collection.configure",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/portfolio-settings",
        "Save portfolio input and rules",
        "collection.configure",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/portfolio-schema/preview",
        "Preview workbook schema mapping",
        "collection.configure",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/portfolio-assessments",
        "Assess SharePoint workbook",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/portfolio-assessments/:id",
        "Read quality assessment",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/portfolio-assessments/:id/report",
        "Read quality HTML report",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/portfolio-assessments/:id/artifact",
        "Download shaped portfolio JSON",
        "collection.configure",
        ADMIN,
    );
    add(
        "POST",
        "/service/api/portfolio-assessments/:id/publish",
        "Publish validated portfolio",
        "collection.configure",
        ADMIN,
    );
    add(
        "GET",
        "/service/api/portfolio-assessments/:id/files/:name",
        "Download quality review evidence",
        "collection.configure",
        ADMIN,
    );
    rows
}
fn page(path: &str) -> Option<(&'static str, &'static [&'static str])> {
    match path {
        "/tenants" => Some(("Tenant administration", ADMIN)),
        "/integration" => Some(("Integration", ADMIN)),
        "/insights" | "/insights/query" | "/insights/dashboard" | "/insights/m365" => {
            Some(("Insights", WRITE))
        }
        "/" => Some(("Portfolio", READ)),
        "/shadow-ai" => Some(("Shadow AI", READ)),
        "/it" => Some(("IT / Entra", READ)),
        "/ad" => Some(("Classic AD", READ)),
        "/objects" => Some(("People & activity", READ)),
        "/administrator" | "/access" | "/service/access" => Some(("Administrator", ADMIN)),
        "/service" | "/service/" | "/admin" => Some(("Collection service", ADMIN)),
        "/sources" | "/service/sources" | "/insights/explorer" => Some(("Source explorer", ADMIN)),
        _ => None,
    }
}
fn result(status: u16) -> &'static str {
    match status {
        200..=299 => "Succeeded",
        300..=399 => "Redirected",
        401 => "Unauthenticated",
        403 => "Denied",
        400..=499 => "Rejected",
        _ => "Failed",
    }
}
pub async fn guard(State(app): State<App>, request: Request, next: Next) -> Response {
    let path = request.uri().path();
    if !path.starts_with("/api/")
        && !path.starts_with("/service/api/")
        && path != "/mcp"
        && page(path).is_none()
    {
        return next.run(request).await;
    }
    let started = Instant::now();
    let method = request.method().to_string();
    // Never persist arbitrary URLs, query strings, headers, bodies or bearer tokens.
    let route = request
        .extensions()
        .get::<MatchedPath>()
        .map(|p| p.as_str())
        .unwrap_or("Unmatched route")
        .to_owned();
    let lookup_method = if method == "HEAD" { "GET" } else { &method };
    let contract = contracts()
        .into_iter()
        .find(|c| c.route == route && c.method == lookup_method);
    let page = page(path);
    let (title, permission, roles) = contract
        .as_ref()
        .map(|c| (c.title, c.permission, c.roles))
        .or_else(|| page.map(|(t, r)| (t, "page.read", r)))
        .unwrap_or(("Unregistered API operation", "unregistered", &[]));
    let platform = crate::permissions::capability_contract(&route, lookup_method, permission)
        || matches!(
            path,
            "/service"
                | "/service/"
                | "/admin"
                | "/sources"
                | "/service/sources"
                | "/service/access"
        );
    let user = if platform || (route == "/api/tenants" && lookup_method == "GET") {
        crate::permissions::identity(&app, request.headers())
    } else {
        identity(&app, request.headers())
    };
    let resolved = if platform && user.is_ok() {
        Some(crate::permissions::effective(&app, request.headers()).await)
    } else {
        None
    };
    let page_permission = match path {
        "/" => "portfolio.read",
        "/objects" => "session.read",
        "/it" | "/shadow-ai" => "evidence.read",
        "/ad" => "ad.read",
        "/access" | "/administrator" | "/service/access" => "access.portal",
        "/service" | "/service/" | "/admin" | "/sources" | "/service/sources"
        | "/insights/explorer" => "collection.read",
        "/integration" => "integration.read",
        "/insights" | "/insights/query" | "/insights/dashboard" | "/insights/m365" => {
            "insights.read"
        }
        _ => permission,
    };
    let permission = if contract.is_some() {
        permission
    } else {
        page_permission
    };
    let allowed = resolved
        .as_ref()
        .and_then(|r| r.as_ref().ok())
        .is_some_and(|r| {
            let ps = r["permissions"].as_array().unwrap();
            permission == "session.read"
                || ps.iter().any(|p| p == permission)
                || (permission == "access.portal"
                    && ps.iter().any(|p| {
                        matches!(
                            p.as_str(),
                            Some("permissions.manage" | "access.read" | "contracts.read")
                        )
                    }))
        });
    let actor = if app.auth == "local" {
        Some("Local developer".to_string())
    } else {
        let email = crate::header_text(request.headers(), "x-auth-request-email").trim();
        (!email.is_empty()).then(|| email.chars().take(320).collect::<String>())
    };
    let role = user.as_ref().ok().map(|u| u.role.clone());
    let landing = if platform && path == "/" && lookup_method == "GET" && !allowed {
        resolved
            .as_ref()
            .and_then(|r| r.as_ref().ok())
            .and_then(|r| {
                let ps = r["permissions"].as_array()?;
                [
                    ("insights.read", "/insights"),
                    ("integration.read", "/integration"),
                    ("collection.read", "/service"),
                    ("ad.read", "/ad"),
                    ("evidence.read", "/it"),
                    ("permissions.manage", "/access"),
                    ("access.read", "/access"),
                    ("contracts.read", "/access"),
                ]
                .into_iter()
                .find(|(p, _)| ps.iter().any(|v| v == p))
                .map(|(_, url)| url)
                .or(Some("/objects?type=user"))
            })
    } else {
        None
    };
    let mut response = match user {
        Err(error) => error.into_response(),
        Ok(_) if landing.is_some() => {
            axum::response::Redirect::to(landing.unwrap()).into_response()
        }
        Ok(_) if route == "Unmatched route" => next.run(request).await,
        Ok(_)
            if contract.is_none()
                && page.is_none()
                && contracts().iter().any(|c| c.route == route) =>
        {
            StatusCode::METHOD_NOT_ALLOWED.into_response()
        }
        Ok(_) if resolved.as_ref().is_some_and(|r| r.is_err()) => ApiError(
            StatusCode::SERVICE_UNAVAILABLE,
            "Permission policy is unavailable.".into(),
        )
        .into_response(),
        Ok(user)
            if (platform && !allowed) || (!platform && !roles.contains(&user.role.as_str())) =>
        {
            ApiError(
                StatusCode::FORBIDDEN,
                "This role cannot use this API contract.".into(),
            )
            .into_response()
        }
        Ok(_) => next.run(request).await,
    };
    let id = uuid::Uuid::new_v4();
    let status = response.status().as_u16();
    let event = json!({"request_id":id,"actor":actor,"role":role,"method":method,"route":route,"title":title,"permission":permission,"status":status,"result":result(status),"duration_ms":started.elapsed().as_millis().min(i64::MAX as u128) as i64});
    let event_sql=crate::tenants::sql("INSERT INTO access_events(request_id,actor,role,method,route,title,permission,status,result,duration_ms) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10)");
    let write = sqlx::query(&event_sql)
        .bind(id)
        .bind(&actor)
        .bind(&role)
        .bind(&method)
        .bind(&route)
        .bind(title)
        .bind(permission)
        .bind(i32::from(status))
        .bind(result(status))
        .bind(event["duration_ms"].as_i64().unwrap())
        .execute(&app.pool);
    // Logging failure must not turn an already committed mutation into an apparent failure.
    if !matches!(
        tokio::time::timeout(std::time::Duration::from_secs(2), write).await,
        Ok(Ok(_))
    ) {
        eprintln!("access_event_persistence_failed {event}");
    }
    response
        .headers_mut()
        .insert("x-request-id", id.to_string().parse().unwrap());
    response
}
async fn session(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let mut value = crate::permissions::effective(&app, &headers).await?;
    value["local_mode"] = json!(app.auth == "local");
    Ok(Json(value))
}

async fn catalog(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "contracts.read").await?;
    Ok(Json(
        json!({"contracts":contracts(),"roles":["viewer","editor","admin"],"authority":"Platform capability policies override legacy templates. Read access is capability-based across both services. Collector mutations and provisioning require an Entra administrator; no platform grant changes Graph permissions"}),
    ))
}
#[derive(Deserialize)]
struct Filter {
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
    offset: Option<i64>,
    before: Option<i64>,
    user: Option<String>,
    status: Option<i32>,
}
async fn events(
    State(app): State<App>,
    headers: HeaderMap,
    Query(filter): Query<Filter>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "access.read").await?;
    let filters = crate::table_query::parse(filter.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        filter.sort.as_deref(),
        &[
            "occurred_at",
            "actor",
            "title",
            "route",
            "status",
            "duration_ms",
            "request_id",
        ],
    )?;
    let predicate = crate::table_query::predicate("to_jsonb(e)", "$4");
    let order = crate::table_query::order("to_jsonb(e)", "$5", filter.direction.as_deref());
    let offset = filter.offset.unwrap_or(0).clamp(0, 100000000);
    let rows=sqlx::query(&crate::tenants::sql(&format!("SELECT * FROM access_events e WHERE ($1::bigint IS NULL OR id<$1) AND ($2::text IS NULL OR lower(actor)=lower($2)) AND ($3::int IS NULL OR status=$3) AND {predicate} ORDER BY {order},id DESC LIMIT 101 OFFSET $6"))).bind(if filter.offset.is_some(){None}else{filter.before}).bind(filter.user.filter(|s|!s.trim().is_empty())).bind(filter.status).bind(filters).bind(filter.sort.unwrap_or_default()).bind(offset).fetch_all(&app.pool).await?;
    let more = rows.len() > 100;
    let data:Vec<Value>=rows.into_iter().take(100).map(|r|json!({"id":r.get::<i64,_>("id"),"occurred_at":r.get::<chrono::DateTime<chrono::Utc>,_>("occurred_at"),"request_id":r.get::<uuid::Uuid,_>("request_id"),"actor":r.get::<Option<String>,_>("actor"),"role":r.get::<Option<String>,_>("role"),"method":r.get::<String,_>("method"),"route":r.get::<String,_>("route"),"title":r.get::<String,_>("title"),"permission":r.get::<String,_>("permission"),"status":r.get::<i32,_>("status"),"result":r.get::<String,_>("result"),"duration_ms":r.get::<i64,_>("duration_ms")})).collect();
    Ok(Json(
        json!({"next":if more {if filter.offset.is_some(){Some(json!(offset+100))}else{data.last().map(|r|r["id"].clone())}}else{None},"events":data}),
    ))
}
pub fn routes() -> Router<App> {
    Router::new()
        .route(
            "/administrator",
            get(|| async { Html(include_str!("../web/administrator.html")) }),
        )
        .route("/api/session", get(session))
        .route("/service/api/session", get(session))
        .route("/api/contracts", get(catalog))
        .route("/service/api/contracts", get(catalog))
        .route("/api/access/events", get(events))
        .route("/service/api/access/events", get(events))
        .route(
            "/access",
            get(|| async { axum::response::Redirect::to("/administrator") }),
        )
        .route(
            "/service/access",
            get(|| async { axum::response::Redirect::to("/administrator") }),
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unique_and_explicit_roles() {
        let mut seen = std::collections::HashSet::new();
        for c in contracts() {
            assert!(seen.insert((c.method, c.route)));
            assert!(!c.roles.is_empty());
            if c.method != "GET" && c.route != "/mcp" {
                if c.route == "/api/portfolio/approvals" {
                    assert_eq!(c.permission, "approvals.respond");
                    assert_eq!(c.roles, READ);
                } else {
                    assert!(!c.roles.contains(&"viewer"));
                }
            }
            if c.route.starts_with("/service/api/") && c.method != "GET" {
                if c.permission == "collection.sources.edit" {
                    assert_eq!(c.authorization, "Capability policy");
                    assert!([
                        "/service/api/jamf",
                        "/service/api/jamf/check",
                        "/service/api/setup-definitions",
                        "/service/api/source-definitions/:id",
                        "/service/api/configuration-profiles/:id/preview",
                        "/service/api/collector-scopes/:id",
                        "/service/api/connections/:id"
                    ]
                    .contains(&c.route));
                } else {
                    assert_eq!(c.roles, ADMIN);
                }
            }
        }
    }
}
