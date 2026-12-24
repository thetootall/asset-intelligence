//! Collection console and on-demand Graph worker control boundary.
use crate::{admin, explorer, ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{header, HeaderMap, StatusCode},
    routing::{get, patch, post},
    Json, Router,
};
use serde_json::{json, Value};

pub fn routes() -> Router<App> {
    Router::new()
        .merge(crate::ingestion_setup::routes())
        .route(
            "/service/assets/columns-icon.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../web/columns-icon.png").as_slice(),
                )
            }),
        )
        .route(
            "/service/assets/integration-icon.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/integration-icon.svg"),
                )
            }),
        )
        .route(
            "/service/assets/jira.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/jira.js"),
                )
            }),
        )
        .route(
            "/service/api/jira",
            get(crate::jira_service::status).post(crate::jira_service::save),
        )
        .route("/service/api/jira/test", post(crate::jira_service::test))
        .merge(crate::tenants::collector_routes())
        .route(
            "/service/assets/table-controls.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/table-controls.js"),
                )
            }),
        )
        .route(
            "/service/assets/collector-context.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/collector-context.js"),
                )
            }),
        )
        .route(
            "/service/assets/tenant-context.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/tenant-context.js"),
                )
            }),
        )
        .route(
            "/service/assets/tenants.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/tenants.js"),
                )
            }),
        )
        .merge(crate::access::routes())
        .route(
            "/service/assets/theme-icon.png",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/png")],
                    include_bytes!("../web/theme-icon.png").as_slice(),
                )
            }),
        )
        .route(
            "/service/assets/ds-lockup-rgb-blk.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/ds-lockup-rgb-blk.svg"),
                )
            }),
        )
        .route(
            "/service/assets/ds-lockup-rev.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/ds-lockup-rev.svg"),
                )
            }),
        )
        .route(
            "/service/assets/asset-workspace.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/asset-workspace.js"),
                )
            }),
        )
        .route(
            "/service/assets/directory-picker.js",
            get(|| async {
                (
                    [(
                        axum::http::header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    include_str!("../web/directory-picker.js"),
                )
            }),
        )
        .route(
            "/service/assets/access.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/access.js"),
                )
            }),
        )
        .route(
            "/service/assets/shell.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css")],
                    include_str!("../web/shell.css"),
                )
            }),
        )
        .route(
            "/service/assets/shell.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript")],
                    include_str!("../web/shell.js"),
                )
            }),
        )
        .route("/service", get(admin::page))
        .route("/service/", get(admin::page))
        .route("/service/sources", get(explorer::legacy_page))
        .route(
            "/service/assets/admin.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/admin.js"),
                )
            }),
        )
        .route(
            "/service/assets/sources.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/sources.js"),
                )
            }),
        )
        .route(
            "/service/assets/dependencies.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/dependencies.js"),
                )
            }),
        )
        .route(
            "/service/assets/styles.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/styles.css"),
                )
            }),
        )
        .route(
            "/service/assets/sources.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/sources.css"),
                )
            }),
        )
        .route(
            "/service/assets/dependencies.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/dependencies.css"),
                )
            }),
        )
        .route(
            "/service/assets/report.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/report.css"),
                )
            }),
        )
        .route(
            "/service/assets/object-details.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/object-details.js"),
                )
            }),
        )
        .route(
            "/service/assets/entra-icon.svg",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "image/svg+xml")],
                    include_str!("../web/entra-icon.svg"),
                )
            }),
        )
        .route(
            "/service/assets/portal-links.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/portal-links.js"),
                )
            }),
        )
        .route(
            "/service/api/delta",
            get(crate::delta::status).post(crate::delta::start),
        )
        .route("/service/api/delta/plan", get(crate::delta::preview))
        .route("/service/api/delta/:id", get(crate::delta::detail))
        .route("/service/api/delta/:id/changes", get(crate::delta::changes))
        .route("/service/api/delta/:id/retry", post(crate::delta::retry))
        .route("/service/api/delta/:id/cancel", post(crate::delta::cancel))
        .route(
            "/service/assets/delta.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/delta.js"),
                )
            }),
        )
        .route("/service/api/status", get(admin::status))
        .route("/service/api/endpoints", get(endpoints))
        .route("/service/api/ingest", post(admin::ingest))
        .route(
            "/service/api/connections/:id",
            patch(admin::change_connection),
        )
        .route("/service/api/sources", get(explorer::catalog))
        .route("/service/api/sources/:id", get(source))
        .route("/service/api/sources/:id/rows", get(explorer::rows))
        .route("/service/api/sources/:id/row/:row_id", get(explorer::row))
        .route("/service/api/sources/:id/export.csv", get(explorer::export))
}

pub fn contracts() -> Vec<Value> {
    let source_base = crate::tenants::current()
        .map(|tenant| format!("/service/api/tenants/{}/sources", tenant.code))
        .unwrap_or_else(|| "/service/api/sources".into());
    [
        ("entra_soa", "Resources / Records", "Id / entra_soa", "Microsoft Graph", vec!["/v1.0/users/{id}/onPremisesSyncBehavior", "/v1.0/groups/{id}/onPremisesSyncBehavior"], "Optional authority observations for accepted users/groups, independent of profile deltas. Separate SoA permission consent required. Failed reads retain prior evidence and checkpoint."),
        ("exchange_soa", "Resources / Records", "Id / exchange_soa", "Exchange Online PowerShell", vec!["Get-Mailbox -ResultSize Unlimited"], "Optional Exchange attribute authority joined by ExternalDirectoryObjectId. Separate Exchange.ManageAsApp consent and read-only RBAC required; mailbox placement does not prove identity transfer or writeback."),
        ("jamf_devices", "Resources", "ConnectionId / JamfComputerId", "Jamf Pro", vec!["/api/v4/computers-inventory", "/api/v4/computers-inventory/{id}"], "Read-only Mac inventory, installed applications and allowlisted health attributes. Requires a workspace Jamf connection and Read Computers. Entra device prerequisite; only a verified exact device-ID mapping links endpoints. Unmatched computers remain available in Jamf inventory."),
        ("intune_devices", "Resources", "Id / AzureADDeviceId", "Microsoft Intune", vec!["/v1.0/deviceManagement/managedDevices", "/v1.0/deviceManagement/managedDevices/{id}/users", "/beta/deviceManagement/managedDevices/{id}/detectedApps"], "Managed-device manufacturer, model, serial, enrollment/sync dates, primary users and detected software (Graph beta relationship). Entra devices prerequisite; exact AzureADDeviceId-to-DeviceId matching preserves unmatched devices. Requires Graph DeviceManagementManagedDevices.Read.All."),
        ("defender_devices", "Resources", "Id / AadDeviceId", "Microsoft Defender for Endpoint machine inventory", vec!["https://api.security.microsoft.com/api/machines", "https://api.security.microsoft.com/api/machines/{id}/software"], "Machine first/last seen, OS, health, onboarding, risk and exposure within Defender retention. Versioned software inventory and registry/disk evidence use DeviceTvmSoftwareInventory and DeviceTvmSoftwareEvidenceBeta with Graph ThreatHunting.Read.All. Entra devices prerequisite; exact AadDeviceId-to-DeviceId matching preserves unmatched devices. Requires Defender Machine.Read.All and Software.Read.All; distinct from Shadow AI network activity."),
        ("entra_devices", "Resources", "Id / DeviceId", "Microsoft Entra devices", vec!["/v1.0/devices", "/v1.0/devices/{id}/registeredOwners", "/v1.0/devices/{id}/registeredUsers"], "Entra registered device inventory, OS/join/management/compliance facts and explicit registered user/owner relationships. Requires Device.Read.All or Directory.Read.All. Registration association does not prove the observed actor."),
        ("defender_cloud_apps", "Resources", "Stream / app", "Microsoft Defender for Cloud Apps", vec!["/beta/security/dataDiscovery/cloudAppDiscovery/uploadedStreams"], "All discovered apps, selected app users; durable app checkpoints. Requires CloudApp-Discovery.Read.All."),
        ("defender_software_evidence", "Resources", "UTC day / device bucket / binary evidence", "Defender observed binary execution", vec!["/v1.0/security/runHuntingQuery"], "DeviceProcessEvents file paths, SHA1/SHA256 and reported product versions; 30-day observations, not current filesystem inventory. Bounded daily checkpoints and 16 device buckets. Requires Graph ThreatHunting.Read.All, Entra and Defender devices; Intune is not required."),
        ("defender_identity_logons", "Resources", "UTC interval / source payload SHA-256", "Defender identity authentication", vec!["/v1.0/security/runHuntingQuery"], crate::identity_logons::NOTE),
        ("defender_identity_queries", "Resources", "UTC interval / source payload SHA-256", "Defender directory queries (LDAP)", vec!["/v1.0/security/runHuntingQuery"], crate::identity_logons::NOTE),
        ("defender_peripherals", "Resources", "UTC day / Defender device ID", "Defender observed USB peripherals", vec!["/v1.0/security/runHuntingQuery"], "USB connection observations, model/description and serial when provided; not currently attached inventory. Requires Graph ThreatHunting.Read.All and accepted Entra/Defender devices. Daily checkpoints preserve accepted intervals."),
        ("defender_endpoint", "Resources", "UTC day", "Microsoft Defender for Endpoint", vec!["/v1.0/security/runHuntingQuery"], "Selected app domains and device/network evidence; durable daily checkpoints. Requires ThreatHunting.Read.All."),
        ("m365", "UserMetrics / Resources / Subscriptions", "Id / m365", "Microsoft Graph", vec!["/v1.0/reports/getMailboxUsageDetail(period='D7')", "/v1.0/reports/getOneDriveUsageAccountDetail(period='D7')", "/v1.0/reports/getTeamsUserActivityUserDetail(period='D7')", "/v1.0/subscribedSkus"], "DSUS and target-tenant Exchange, OneDrive and Teams usage and licensing enrich their own accepted users. Unavailable capabilities remain unknown; no mailbox, file or message content is collected."),
        ("enterprise", "Resources", "ServicePrincipalId", "Microsoft Graph", vec!["/v1.0/servicePrincipals/delta", "/v1.0/servicePrincipals/{servicePrincipalId}", "/v1.0/servicePrincipals/{servicePrincipalId}/owners", "/v1.0/applications", "/v1.0/auditLogs/directoryAudits"], "Directory object ID is ServicePrincipalId; AppId is the application client ID. Reconcile before committing a delta cursor."),
        ("users", "Users", "Id", "Microsoft Graph", vec!["/v1.0/users", "/v1.0/users/{userId}?$select=id,accountEnabled,displayName,userPrincipalName,mail,proxyAddresses,mailNickname,userType,usageLocation,assignedLicenses", "/v1.0/users?$filter=id eq '{userId}'&$select=id&$expand=manager($select=id,displayName,userPrincipalName)", "/v1.0/users/{userId}?$select=id,customSecurityAttributes"], "Enabled directory users with exact-case ProxyAddresses, MailNickname, UserType, UsageLocation and assigned licenses. DSUS alone requests and flattens custom security attributes. Target workspaces omit them and expand the Graph user manager relationship. This is not a complete historical directory."),
        ("groups", "Resources", "ResourceId", "Microsoft Graph", vec!["/v1.0/groups", "/v1.0/groups/{groupId}?$select=id,displayName,mail,mailNickname,proxyAddresses,groupTypes,mailEnabled,securityEnabled,visibility,classification,resourceProvisioningOptions,resourceBehaviorOptions,membershipRule,membershipRuleProcessingState,preferredDataLocation,assignedLicenses", "/v1.0/groups/{groupId}/transitiveMembers/microsoft.graph.user"], "Microsoft 365 group profile retains mail/proxy addresses, type/security flags, visibility/classification, provisioning/behavior options, dynamic membership rules, lifecycle/sync fields, preferred location and assigned licenses. Members contains transitive user membership. MemberCount is per group, not a sum of unique tenant users; failed reads are not empty groups."),
        ("assignments", "Records", "AppRoleAssignmentId", "Microsoft Graph", vec!["/v1.0/servicePrincipals/{servicePrincipalId}/appRoleAssignedTo"], "Preserve opaque assignment IDs, principal ID/type and resource ID. Rows include Group and direct User assignments; they are not unique users."),
        ("provisioning", "Resources", "ServicePrincipalId / ResourceId", "Microsoft Graph", vec!["/v1.0/servicePrincipals/{servicePrincipalId}/synchronization/jobs", "/v1.0/servicePrincipals/{servicePrincipalId}/synchronization/jobs/{jobId}/schema"], "Provisioning.Jobs is a child collection keyed within its service principal. Configuration does not prove successful user provisioning."),
        ("access", "Records", "ServicePrincipalId", "Microsoft Graph", vec!["/v1.0/auditLogs/signIns"], "Interactive sign-in events are partitioned by UTC day, deduplicated by event ID and projected to app/day and user/day activity. Legacy daily rows cannot support frequency rankings; accepted live user activity can."),
        ("packages", "Packages", "Id", "Microsoft Graph", vec!["/v1.0/identityGovernance/entitlementManagement/accessPackages", "/v1.0/identityGovernance/entitlementManagement/assignmentPolicies", "/v1.0/identityGovernance/entitlementManagement/accessPackages/{accessPackageId}/resourceRoleScopes", "/v1.0/identityGovernance/entitlementManagement/assignments"], "Packages contains nested ResourceRoles and AssignmentPolicies; neither is a user count."),
        ("governance", "Resources", "ResourceId", "Microsoft Graph", vec!["/v1.0/identityGovernance/entitlementManagement/assignments", "/v1.0/groups/{groupId}/transitiveMembers/microsoft.graph.user"], "Governed and ungoverned memberships must retain resource scope and collection coverage; package linkage alone is not universal governance."),
        ("sdhc_guests", "Records", "Id", "Jira SDHC guest request forms", vec!["users"], "DSUS guest access requests, form answers and requested dates. Enabled guest matching uses exact email. No login collection is triggered."),
        ("svr", "Records", "SvrRequestKey", "Jira Cloud API / retained CSV", vec![], "DSUS optional saved-filter/JQL reconciliation using Jira /rest/api/3/search/jql. Stable IssueId/issue-key reconciliation; out-of-filter and missing/inaccessible requests are retained. Vendor request candidates require review; name matches are not approved application mappings."),
        ("sam", "SoftwareAssets", "SoftwareAssetId", "Normalized inventory", vec![], "Initial portfolio evidence; management decisions belong to the platform."),
        ("workbook", "Worksheet name", "_row", "Workbook", vec![], "Retain worksheet, row and column provenance. This endpoint is not a Graph feed."),
        ("it_landscape", "catalog_rows", "ServicePrincipalId", "Normalized IT workbook", vec![], "Separate platform import; preserve management decisions when refreshing technical evidence."),
    ].into_iter().map(|(id, collection, key, upstream, graph, shaping)| json!({
        "id":id,"collection":collection,"key":key,"upstream":upstream,
        "graph_endpoints":graph.into_iter().filter(|endpoint| crate::tenants::current().is_none() || !endpoint.contains("customSecurityAttributes")).collect::<Vec<_>>(),"shaping":shaping,"dependencies":crate::collection_contract::dependencies(id),"collection_mode":crate::collection_contract::mode(id),"contract_version":crate::collection_contract::VERSION,
        "read_permission":"collection.read","api_roles":{"read":["viewer","editor","admin"],"collect":["admin"],"configure":["admin"]},
        "api":if crate::tenants::current().is_some() {format!("{source_base}/{id}/rows")} else {format!("{source_base}/{id}")},
        "rows":format!("{source_base}/{id}/rows"),
        "export":format!("{source_base}/{id}/export.csv"),
        "live_collection_available":crate::delta::SOURCES.contains(&id) || crate::authority::is_source(id) || ["svr","sdhc_guests","defender_cloud_apps","defender_endpoint","defender_identity_logons","defender_identity_queries","defender_peripherals","defender_software_evidence","entra_devices","intune_devices","defender_devices","jamf_devices"].contains(&id),
        "execution_phase":if crate::authority::is_source(id) {"Enhancement after successful collection"} else {"Primary collection"}
    })).collect()
}

async fn require_admin(app: &App, headers: &HeaderMap) -> ApiResult<()> {
    crate::permissions::require(app, headers, "collection.read").await?;
    Ok(())
}

pub async fn endpoints(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    require_admin(&app, &headers).await?;
    Ok(Json(
        json!({"sources":contracts(),"mode":"On-demand live Graph delta", "live_collection_available":std::env::var("DELTA_JOB_IMAGE").is_ok(),
            "ownership":[
                {"owner":"Live collection control and change history","tables":["runs","events","plans","partitions","enrichment_partitions","activity_days","batches","checkpoints","changes"],"schema":"collection","target_schema":"collection"},
                {"owner":"Collection control","tables":["source_connections","source_ingestion_runs (source operations)"],"schema":"public","target_schema":"collection"},
                {"owner":"Accepted evidence","tables":["source_documents","source_collections","source_current_records"],"schema":"public","target_schema":"evidence"},
                {"owner":"SAM platform","tables":["assets","snapshots","findings","audit","it_applications","it_snapshots","source_ingestion_runs (platform imports)"],"schema":"public","target_schema":"platform"}
            ]
        }),
    ))
}

async fn source(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    let Json(catalog) = explorer::catalog(State(app), headers).await?;
    let source = catalog["sources"]
        .as_array()
        .and_then(|rows| rows.iter().find(|row| row["id"] == id))
        .ok_or_else(|| {
            ApiError(
                StatusCode::NOT_FOUND,
                "Source is not configured or indexed.".into(),
            )
        })?;
    Ok(Json(
        json!({"source":source,"contract":contracts().into_iter().find(|row| row["id"]==id)}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn every_source_has_a_distinct_routable_contract() {
        let contracts = contracts();
        let ids: std::collections::HashSet<_> = contracts
            .iter()
            .map(|v| v["id"].as_str().unwrap())
            .collect();
        assert_eq!(ids.len(), 26);
        for c in contracts {
            assert!(c["rows"]
                .as_str()
                .unwrap()
                .starts_with("/service/api/sources/"));
            assert_eq!(
                c["live_collection_available"],
                crate::delta::SOURCES.contains(&c["id"].as_str().unwrap())
                    || crate::authority::is_source(c["id"].as_str().unwrap())
                    || [
                        "svr",
                        "sdhc_guests",
                        "defender_cloud_apps",
                        "defender_endpoint",
                        "defender_identity_logons",
                        "defender_identity_queries",
                        "defender_peripherals",
                        "defender_software_evidence",
                        "entra_devices",
                        "jamf_devices",
                        "intune_devices",
                        "defender_devices"
                    ]
                    .contains(&c["id"].as_str().unwrap())
            );
        }
    }
}
