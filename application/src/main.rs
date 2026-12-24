mod access;
mod ad;
mod ad_browser;
mod admin;
mod authority;
mod binary_evidence;
mod catalog_choices;
mod catalog_index;
mod collection_activity;
mod collection_contract;
mod collection_enrichment;
mod collection_publish;
#[cfg(test)]
mod collection_reader;
mod collection_reporting;
mod collection_schedule;
mod collection_storage;
mod collection_store;
mod collector_auth;
mod collector_cancel;
mod collector_editor;
mod collector_profiles;
mod collector_scope;
mod collector_watchdog;
mod collector_window;
mod connector_calls;
mod dashboard_views;
mod database_admin;
mod defender;
mod delta;
mod delta_job;
mod device_inventory;
mod endpoint_day;
mod endpoint_projection;
mod endpoints;
mod enhancements;
mod entra_devices;
mod explorer;
mod graph;
mod group_activity;
mod identity_logons;
mod identity_reports;
mod importer;
mod ingestion_setup;
mod insights;
mod insights_ad;
mod insights_dashboard;
mod insights_domains;
mod insights_executive;
mod insights_impact;
mod insights_m365;
mod insights_reports;
mod integration;
mod interval_reuse;
mod it;
mod it_sources;
mod jamf;
mod jamf_readiness;
mod jamf_service;
mod jira;
mod jira_service;
mod job_configuration;
mod job_scheduler;
mod m365;
mod m365_dashboard;
mod m365_days;
mod m365_retention;
mod m365_snapshots;
mod mcp;
mod mcp_admin;
mod mcp_platform;
mod nightly_collection;
mod peripherals;
mod permissions;
mod portfolio;
mod portfolio_approvals;
mod portfolio_grid;
mod portfolio_intake;
mod portfolio_schema;
mod portfolio_settings;
#[cfg(test)]
mod read_index_http;
mod read_indexes;
mod relationship_people;
mod relationships;
mod saved_reports;
mod scheduler_admin;
mod scheduler_commands;
mod schema_bootstrap;
mod sdhc_guests;
mod service;
mod shadow_ai;
mod shadow_dashboard;
mod shadow_detail_refs;
mod shadow_links;
mod shadow_relationships;
mod sharepoint;
mod software_inventory;
mod sources;
mod table_query;
mod technical;
mod tenants;
mod workbook_rows;

use axum::{
    extract::{DefaultBodyLimit, Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{Html, IntoResponse, Response},
    routing::{get, patch, post},
    Json, Router,
};
use chrono::{NaiveDate, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{postgres::PgPoolOptions, PgPool, Row};
use std::{
    collections::HashMap,
    env,
    io::Write,
    process::{Command, Stdio},
};
use uuid::Uuid;

#[derive(Clone)]
struct App {
    pool: PgPool,
    auth: String,
    read_only: bool,
    source_root: Option<std::path::PathBuf>,
}

#[derive(Serialize)]
struct User {
    name: String,
    role: String,
}

/// Split curl's stdout into (body, HTTP status) when curl was run with
/// `--write-out "\n%{http_code}"`. The status is always the final line, so the body is everything
/// before the last newline â€” including an empty body, which is a legitimate Key Vault outcome and
/// must not be mistaken for a failure.
fn split_write_out(stdout: &[u8]) -> anyhow::Result<(Vec<u8>, u16)> {
    let newline = stdout
        .iter()
        .rposition(|byte| *byte == b'\n')
        .ok_or_else(|| anyhow::anyhow!("curl produced no HTTP status line"))?;
    let status: u16 = std::str::from_utf8(&stdout[newline + 1..])?
        .trim()
        .parse()
        .map_err(|_| anyhow::anyhow!("curl HTTP status line was not a number"))?;
    Ok((stdout[..newline].to_vec(), status))
}

/// Run curl and return (body, status). The body never appears in any error this function or its
/// callers produce: Key Vault responses echo the secret value, and on 2026-10-06 a failed rotation
/// wrote a full connection string â€” live password included â€” into the pod log, and from there into
/// the log store. Errors name only the status and byte count.
///
/// No `--fail`: with it, a non-2xx becomes exit code 22 and the status is lost. Here every HTTP
/// outcome reaches the caller with its status so the failure can be reported precisely.
fn curl_raw(arguments: &[String], body: Option<&Value>) -> anyhow::Result<(Vec<u8>, u16)> {
    let mut command = Command::new("curl");
    command.args(["--silent", "--show-error", "--write-out", "\n%{http_code}"]);
    command.args(arguments);
    if body.is_some() {
        command.arg("--data-binary").arg("@-");
    }
    command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn()?;
    {
        // Scoped so stdin is dropped (closed) before we wait; curl needs EOF on `@-`.
        let mut stdin = child
            .stdin
            .take()
            .ok_or_else(|| anyhow::anyhow!("Could not open request input"))?;
        if let Some(body) = body {
            stdin.write_all(&serde_json::to_vec(body)?)?;
        }
    }
    let output = child.wait_with_output()?;
    anyhow::ensure!(
        output.status.success(),
        "curl exited {} before receiving a response (transport error)",
        output.status
    );
    split_write_out(&output.stdout)
}

/// A 2xx JSON response, or an error that withholds the body.
fn curl_json(arguments: &[String], body: Option<&Value>) -> anyhow::Result<Value> {
    let (body, status) = curl_raw(arguments, body)?;
    anyhow::ensure!(
        (200..300).contains(&status),
        "request returned HTTP {status} ({} bytes; body withheld)",
        body.len()
    );
    serde_json::from_slice(&body).map_err(|error| {
        anyhow::anyhow!(
            "HTTP {status} response was not JSON ({} bytes; body withheld): {error}",
            body.len()
        )
    })
}

/// 32 characters from [A-Za-z0-9], uniformly distributed. Alphanumeric only so the value drops
/// straight into a PostgreSQL URL with no percent-encoding and into `ALTER ROLE ... PASSWORD`
/// with no quoting. Replaces a 16-digit numeric password (~53 bits, digits only).
///
/// Source bytes come from v4 UUIDs; bytes 6 and 8 carry the fixed version/variant bits so they
/// are skipped, and values >= 248 (4 Ã— 62) are rejected so `% 62` is unbiased.
fn generate_password() -> String {
    const CHARS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";
    let mut password = String::with_capacity(32);
    while password.len() < 32 {
        for (index, byte) in Uuid::new_v4().as_bytes().iter().enumerate() {
            if index == 6 || index == 8 || *byte >= 248 {
                continue;
            }
            password.push(CHARS[(*byte % 62) as usize] as char);
            if password.len() == 32 {
                break;
            }
        }
    }
    password
}

fn decode_url_component(value: &str) -> anyhow::Result<String> {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%' {
            anyhow::ensure!(
                index + 2 < bytes.len(),
                "Invalid percent-encoded PostgreSQL URL component"
            );
            let hex = std::str::from_utf8(&bytes[index + 1..index + 3])?;
            decoded.push(u8::from_str_radix(hex, 16)?);
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    Ok(String::from_utf8(decoded)?)
}

fn pg_url_parts(url: &str) -> anyhow::Result<(String, String, String, String)> {
    let (scheme, rest) = url
        .split_once("://")
        .ok_or_else(|| anyhow::anyhow!("Invalid PostgreSQL URL"))?;
    anyhow::ensure!(
        scheme == "postgres" || scheme == "postgresql",
        "Invalid PostgreSQL URL scheme"
    );
    let at = rest
        .rfind('@')
        .ok_or_else(|| anyhow::anyhow!("Invalid PostgreSQL URL authority"))?;
    let user_info = &rest[..at];
    let (username, password) = user_info
        .split_once(':')
        .ok_or_else(|| anyhow::anyhow!("Invalid PostgreSQL URL login"))?;
    let target = &rest[at + 1..];
    let (host, path) = target
        .split_once('/')
        .ok_or_else(|| anyhow::anyhow!("Invalid PostgreSQL URL database"))?;
    let database = path.split('?').next().unwrap_or(path);
    anyhow::ensure!(
        !host.is_empty() && !database.is_empty(),
        "Invalid PostgreSQL URL target"
    );
    Ok((
        decode_url_component(username)?,
        decode_url_component(password)?,
        host.to_owned(),
        database.to_owned(),
    ))
}

async fn set_application_password(pool: &PgPool, password: &str) -> anyhow::Result<()> {
    // The account name is fixed and checked by the rotation command. PostgreSQL
    // does not bind a role name, so it remains a literal; quote the password for
    // the rollback path where the previous URL can contain special characters.
    let escaped_password = password.replace('\'', "''");
    sqlx::query(&crate::tenants::sql(&format!(
        "ALTER ROLE software_asset_manager_app PASSWORD '{escaped_password}'"
    )))
    .execute(pool)
    .await?;
    Ok(())
}

async fn rotate_database_password() -> anyhow::Result<()> {
    let client_id = env::var("AZURE_CLIENT_ID")?;
    let tenant_id = env::var("AZURE_TENANT_ID")?;
    let token_file = env::var("AZURE_FEDERATED_TOKEN_FILE")?;
    let vault_uri = env::var("KEY_VAULT_URI")?.trim_end_matches('/').to_owned();
    let owner_secret = env::var("DATABASE_OWNER_SECRET")?;
    let app_secret = env::var("DATABASE_APP_SECRET")?;
    let token_url = format!("https://login.microsoftonline.com/{tenant_id}/oauth2/v2.0/token");
    let token = curl_json(
        &[
            "-X".into(),
            "POST".into(),
            token_url,
            "--data-urlencode".into(),
            "grant_type=client_credentials".into(),
            "--data-urlencode".into(),
            format!("client_id={client_id}"),
            "--data-urlencode".into(),
            "scope=https://vault.azure.net/.default".into(),
            "--data-urlencode".into(),
            "client_assertion_type=urn:ietf:params:oauth:client-assertion-type:jwt-bearer".into(),
            "--data-urlencode".into(),
            format!("client_assertion@{token_file}"),
        ],
        None,
    )?;
    let access_token = token["access_token"]
        .as_str()
        .ok_or_else(|| anyhow::anyhow!("Azure did not return a Key Vault access token"))?;

    let get_secret = |name: &str| -> anyhow::Result<String> {
        let url = format!("{vault_uri}/secrets/{name}?api-version=7.4");
        let result = curl_json(
            &[
                "-H".into(),
                format!("Authorization: Bearer {access_token}"),
                url,
            ],
            None,
        )?;
        result["value"]
            .as_str()
            .map(str::to_owned)
            .ok_or_else(|| anyhow::anyhow!("Key Vault secret '{name}' has no value"))
    };
    let owner_url = get_secret(&owner_secret)?;
    let current_app_url = get_secret(&app_secret)?;
    let (owner_login, _, owner_host, owner_database) = pg_url_parts(&owner_url)?;
    let (app_login, current_app_password, app_host, app_database) = pg_url_parts(&current_app_url)?;
    anyhow::ensure!(
        owner_login == "sam_bootstrap_admin",
        "Owner secret does not contain the SAM database owner login"
    );
    anyhow::ensure!(
        app_login == "software_asset_manager_app",
        "Application secret does not contain the SAM app login"
    );
    anyhow::ensure!(
        owner_host == app_host
            && owner_database == app_database
            && app_database == "software_asset_manager",
        "Database owner and app URLs do not target the same SAM database"
    );

    let next_password = generate_password();
    let scheme_end = current_app_url.find("://").unwrap() + 3;
    let at = current_app_url.rfind('@').unwrap();
    let colon = current_app_url[scheme_end..at].find(':').unwrap() + scheme_end;
    let next_app_url = format!(
        "{}{}{}",
        &current_app_url[..=colon],
        next_password,
        &current_app_url[at..]
    );
    let app_secret_url = format!("{vault_uri}/secrets/{app_secret}?api-version=7.4");
    let put_secret = |value: &str| -> anyhow::Result<()> {
        // The PUT response is not trusted as confirmation. On 2026-10-06 Key Vault accepted a PUT
        // and answered with an empty body; the old code parsed that as a failure and rolled the
        // database back while Key Vault kept the new value â€” the two would have disagreed. The only
        // confirmation that counts is reading the secret back, which the caller does.
        let _ = curl_raw(
            &[
                "-X".into(),
                "PUT".into(),
                app_secret_url.clone(),
                "-H".into(),
                format!("Authorization: Bearer {access_token}"),
                "-H".into(),
                "Content-Type: application/json".into(),
            ],
            Some(&json!({"value": value, "contentType": "text/plain"})),
        )?;
        Ok(())
    };

    let owner_pool = PgPoolOptions::new()
        .max_connections(1)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(&owner_url)
        .await?;
    set_application_password(&owner_pool, &next_password).await?;

    // Tracks whether Key Vault may now hold the new value. If anything fails after this flips,
    // the rollback must restore Key Vault as well as the database, or they end up disagreeing.
    let mut key_vault_touched = false;
    let update_result: anyhow::Result<()> = async {
        let app_pool = PgPoolOptions::new()
            .max_connections(1)
            .acquire_timeout(std::time::Duration::from_secs(30))
            .connect(&next_app_url)
            .await?;
        let verified: i32 = sqlx::query_scalar(&crate::tenants::sql("SELECT 1"))
            .fetch_one(&app_pool)
            .await?;
        anyhow::ensure!(
            verified == 1,
            "New app database password verification failed"
        );
        app_pool.close().await;

        key_vault_touched = true;
        put_secret(&next_app_url)?;
        let stored = get_secret(&app_secret)?;
        anyhow::ensure!(
            stored == next_app_url,
            "Key Vault does not hold the new app connection secret after the update"
        );
        Ok(())
    }
    .await;

    if let Err(error) = update_result {
        let db_rollback = set_application_password(&owner_pool, &current_app_password).await;
        owner_pool.close().await;
        let kv_rollback: anyhow::Result<()> = if key_vault_touched {
            put_secret(&current_app_url).and_then(|()| {
                let stored = get_secret(&app_secret)?;
                anyhow::ensure!(
                    stored == current_app_url,
                    "Key Vault still does not hold the previous app connection secret"
                );
                Ok(())
            })
        } else {
            Ok(())
        };
        return Err(match (db_rollback, kv_rollback) {
            (Ok(()), Ok(())) => error.context(
                "Database password rotation was rolled back (database and Key Vault restored) because verification or the Key Vault update failed",
            ),
            (Err(db), Ok(())) => error.context(format!(
                "Database password rotation failed and the DATABASE rollback failed: {db}. Key Vault holds the previous value; the database may not."
            )),
            (Ok(()), Err(kv)) => error.context(format!(
                "Database password rotation failed and the KEY VAULT rollback failed: {kv}. The database holds the previous password; Key Vault may not. Fix Key Vault by hand before the next secret sync."
            )),
            (Err(db), Err(kv)) => error.context(format!(
                "Database password rotation failed and BOTH rollbacks failed (database: {db}; Key Vault: {kv}). Manual recovery required."
            )),
        });
    }
    owner_pool.close().await;
    println!("Database password rotated, verified against the database, and confirmed in Key Vault by read-back.");
    Ok(())
}

#[derive(Debug)]
struct ApiError(StatusCode, String);
impl IntoResponse for ApiError {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error":self.1}))).into_response()
    }
}
impl From<sqlx::Error> for ApiError {
    fn from(error: sqlx::Error) -> Self {
        eprintln!("Database request failed: {error}");
        Self(
            StatusCode::SERVICE_UNAVAILABLE,
            "The database is unavailable. Please retry.".into(),
        )
    }
}
type ApiResult<T> = Result<T, ApiError>;
fn invalid(message: &str) -> ApiError {
    ApiError(StatusCode::UNPROCESSABLE_ENTITY, message.into())
}
fn header_text<'a>(headers: &'a HeaderMap, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
}
fn identity(app: &App, headers: &HeaderMap) -> ApiResult<User> {
    if let Some(t) = tenants::current() {
        let name = if app.auth == "local" {
            "Local developer"
        } else {
            header_text(headers, "x-auth-request-email")
        };
        return Ok(User {
            name: name.into(),
            role: t.role,
        });
    }
    if app.auth == "local" {
        return Ok(User {
            name: "Local developer".into(),
            role: "admin".into(),
        });
    }
    let name = header_text(headers, "x-auth-request-email").trim();
    if name.is_empty() {
        return Err(ApiError(
            StatusCode::UNAUTHORIZED,
            "Sign in through the application gateway.".into(),
        ));
    }
    let groups: Vec<_> = header_text(headers, "x-auth-request-groups")
        .split(',')
        .map(str::trim)
        .filter(|group| !group.is_empty())
        .collect();
    let role = [
        ("ADMIN_GROUP", "asset-admin", "admin"),
        ("EDITOR_GROUP", "asset-editor", "editor"),
        ("VIEWER_GROUP", "asset-viewer", "viewer"),
    ]
    .into_iter()
    .find_map(|(key, default, role)| {
        groups
            .contains(&env::var(key).unwrap_or(default.into()).as_str())
            .then_some(role)
    })
    .ok_or_else(|| {
        ApiError(
            StatusCode::FORBIDDEN,
            "Your account has no portfolio role.".into(),
        )
    })?;
    Ok(User {
        name: name.into(),
        role: role.into(),
    })
}
fn authorize_write(app: &App, headers: &HeaderMap) -> ApiResult<User> {
    let user = identity(app, headers)?;
    if app.read_only || user.role == "viewer" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "This session has read-only access.".into(),
        ));
    }
    verify_request(app, headers)?;
    Ok(user)
}
fn verify_request(app: &App, headers: &HeaderMap) -> ApiResult<()> {
    if app.read_only {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Writes are disabled.".into(),
        ));
    }
    if header_text(headers, "x-requested-with") != "software-asset-manager" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Missing request verification header.".into(),
        ));
    }
    let origin = header_text(headers, "origin");
    let scheme = if app.auth == "proxy" {
        header_text(headers, "x-forwarded-proto")
    } else {
        "http"
    };
    let expected = format!(
        "{}://{}",
        if scheme.is_empty() { "https" } else { scheme },
        header_text(headers, "host")
    );
    if (!origin.is_empty() && origin != expected)
        || header_text(headers, "sec-fetch-site") == "cross-site"
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Cross-origin changes are not allowed.".into(),
        ));
    }
    Ok(())
}

fn asset_json(row: &sqlx::postgres::PgRow) -> Value {
    let snapshot_id: String = row.get("snapshot_id");
    let latest: Option<String> = row.get("latest_snapshot_id");
    json!({"id":row.get::<String,_>("id"), "source":row.get::<Value,_>("source"), "management":row.get::<Value,_>("management"), "version":row.get::<i64,_>("version"), "snapshot_id":snapshot_id,"source_present_in_latest":row.get::<Value,_>("source")["origin"]=="Manual" || latest.as_ref().map(|id|id==&snapshot_id).unwrap_or(true)})
}
fn next_statuses(status: &str) -> &'static [&'static str] {
    match status {
        "Detected" => &["Triaged"],
        "Triaged" => &["Evidence supplied"],
        "Evidence supplied" => &["SME reviewed"],
        "SME reviewed" => &["Accepted", "Corrected", "Rejected", "Exception"],
        "Accepted" | "Corrected" | "Rejected" | "Exception" => &["Revalidated"],
        "Revalidated" => &["Closed"],
        "Closed" => &["Triaged"],
        _ => &[],
    }
}
fn finding_json(row: &sqlx::postgres::PgRow) -> Value {
    let mut value = json!({"version":row.get::<i64,_>("version")});
    for key in [
        "id", "asset_id", "rule", "title", "severity", "status", "assignee", "due_date",
        "decision", "evidence",
    ] {
        value[key] = json!(row.get::<String, _>(key));
    }
    value["allowed_next_statuses"] = json!(next_statuses(value["status"].as_str().unwrap_or("")));
    value
}

fn text_field<'a>(value: &'a Value, key: &str) -> ApiResult<&'a str> {
    let text = value
        .get(key)
        .and_then(Value::as_str)
        .ok_or_else(|| invalid(&format!("{key} must be text.")))?;
    if text.len() > 4000 {
        return Err(invalid(&format!("{key} is too long.")));
    }
    Ok(text.trim())
}
fn valid_date(value: &str) -> bool {
    value.is_empty() || (value.len() == 10 && NaiveDate::parse_from_str(value, "%Y-%m-%d").is_ok())
}
fn named_person(value: &str) -> bool {
    !matches!(
        value.trim().to_lowercase().as_str(),
        "" | "unknown" | "missing" | "n/a" | "na" | "tbd" | "unassigned" | "none" | "-"
    )
}
fn transition_allowed(before: &str, after: &str) -> bool {
    before == after
        || match before {
            "Unknown" => ["Proposed", "Active"].contains(&after),
            "Proposed" => ["Active", "Retired"].contains(&after),
            "Active" => after == "Retiring",
            "Retiring" => ["Active", "Retired"].contains(&after),
            "Retired" => after == "Proposed",
            _ => false,
        }
}
fn validate_management(
    before: &Value,
    after: &Value,
    reason: &str,
    evidence: &str,
) -> ApiResult<()> {
    if reason.trim().is_empty()
        || evidence.trim().is_empty()
        || reason.len() > 4000
        || evidence.len() > 4000
    {
        return Err(invalid(
            "A decision reason and evidence reference are required (up to 4000 characters each).",
        ));
    }
    let allowed = [
        "lifecycle",
        "business_owner",
        "technical_owner",
        "purpose",
        "criticality",
        "renewal_date",
        "notice_date",
        "next_review_date",
        "owner_attestation",
        "mapping_status",
        "service_principal_ids",
        "decision_reason",
        "evidence_ref",
        "name",
        "business_unit",
        "business_owner_id",
        "technical_owner_id",
        "business_owner_ids",
        "technical_owner_ids",
        "technical_cost_center_ids",
    ];
    let object = after
        .as_object()
        .ok_or_else(|| invalid("management must be an object."))?;
    if object.keys().any(|k| !allowed.contains(&k.as_str())) {
        return Err(invalid("Unknown management field."));
    }
    for key in allowed.iter().filter(|k| {
        ![
            "service_principal_ids",
            "business_owner_ids",
            "technical_owner_ids",
            "technical_cost_center_ids",
        ]
        .contains(k)
    }) {
        if after.get(*key).is_some()
            || ![
                "name",
                "business_unit",
                "business_owner_id",
                "technical_owner_id",
            ]
            .contains(key)
        {
            text_field(after, key)?;
        }
    }
    for key in ["renewal_date", "notice_date", "next_review_date"] {
        if !valid_date(text_field(after, key)?) {
            return Err(invalid("Dates must use YYYY-MM-DD."));
        }
    }
    let lifecycle = text_field(after, "lifecycle")?;
    if !["Unknown", "Proposed", "Active", "Retiring", "Retired"].contains(&lifecycle)
        || !transition_allowed(before["lifecycle"].as_str().unwrap_or("Unknown"), lifecycle)
    {
        return Err(invalid(
            "Unsupported lifecycle transition. Active assets must enter Retiring before Retired.",
        ));
    }
    if !["Unknown", "Low", "Medium", "High", "Critical"]
        .contains(&text_field(after, "criticality")?)
    {
        return Err(invalid("Unknown criticality."));
    }
    let owner_status = text_field(after, "owner_attestation")?;
    let mapping_status = text_field(after, "mapping_status")?;
    if !["Unverified", "Accepted", "Rejected"].contains(&owner_status)
        || !["Unreviewed", "Accepted", "Rejected", "Not applicable"].contains(&mapping_status)
    {
        return Err(invalid("Unknown review status."));
    }
    if owner_status == "Accepted" && !named_person(text_field(after, "business_owner")?) {
        return Err(invalid(
            "An accepted owner attestation requires a named business owner.",
        ));
    }
    let ids = after["service_principal_ids"]
        .as_array()
        .ok_or_else(|| invalid("Service principal IDs must be an array."))?;
    let mut unique = std::collections::HashSet::new();
    if ids.len() > 100
        || ids.iter().any(|id| {
            id.as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .map(|id| !unique.insert(id))
                .unwrap_or(true)
        })
    {
        return Err(invalid(
            "Service principal IDs must be unique UUIDs (maximum 100).",
        ));
    }
    if mapping_status == "Accepted" && ids.is_empty() {
        return Err(invalid(
            "An accepted mapping needs at least one service principal ID.",
        ));
    }
    if mapping_status == "Not applicable" && !ids.is_empty() {
        return Err(invalid(
            "A mapping marked Not applicable must have no service principal IDs.",
        ));
    }
    if lifecycle == "Retired"
        && (owner_status != "Accepted" || !["Accepted", "Not applicable"].contains(&mapping_status))
    {
        return Err(invalid("Retirement requires accepted ownership and an accepted or explicitly inapplicable application mapping."));
    }
    Ok(())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct AssetChange {
    version: i64,
    management: Value,
    reason: String,
    evidence: String,
}
async fn change_asset(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(mut change): Json<AssetChange>,
) -> ApiResult<Json<Value>> {
    let user = permissions::write(&app, &headers, "portfolio.write").await?;
    let mut tx = app.pool.begin().await?;
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM assets WHERE id=$1 FOR UPDATE",
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Asset not found.".into()))?;
    if row.get::<i64, _>("version") != change.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "This asset changed. Reload before saving.".into(),
        ));
    }
    let before: Value = row.get("management");
    // Partial field changes are merged with the retained management overlay, never source evidence.
    let mut merged = before.clone();
    let fields = change
        .management
        .as_object()
        .ok_or_else(|| invalid("management must be an object."))?;
    for (key, value) in fields {
        merged[key] = value.clone();
    }
    merged["decision_reason"] = json!(change.reason.trim());
    merged["evidence_ref"] = json!(change.evidence.trim());
    portfolio::Catalog::references(&mut tx, &row.get::<Value, _>("source"), &merged)
        .await?
        .validate(&row.get::<Value, _>("source"), &before, &mut merged)?;
    validate_management(&before, &merged, &change.reason, &change.evidence)?;
    change.management = merged;
    sqlx::query(&crate::tenants::sql(
        "UPDATE assets SET management=$1,version=version+1,updated_at=now() WHERE id=$2",
    ))
    .bind(&change.management)
    .bind(&id)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('asset',$1,$2,'Management decision',$3,$4)"))
        .bind(&id).bind(&user.name).bind(&before).bind(&change.management).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FindingChange {
    version: i64,
    status: String,
    assignee: String,
    due_date: String,
    decision: String,
    evidence: String,
}
fn validate_finding(before: &str, change: &FindingChange) -> ApiResult<()> {
    if change.status != before && !next_statuses(before).contains(&change.status.as_str()) {
        return Err(invalid(
            "Follow the review stages in order; closed findings can be reopened to Triaged.",
        ));
    }
    if !valid_date(&change.due_date)
        || [&change.assignee, &change.decision, &change.evidence]
            .iter()
            .any(|s| s.len() > 4000)
    {
        return Err(invalid("Invalid date or overlong review text."));
    }
    if change.decision.trim().is_empty() || change.evidence.trim().is_empty() {
        return Err(invalid(
            "Every review change requires a decision and evidence reference.",
        ));
    }
    if change.status == "Exception"
        && (!named_person(&change.assignee)
            || NaiveDate::parse_from_str(&change.due_date, "%Y-%m-%d")
                .map(|d| d <= Utc::now().date_naive())
                .unwrap_or(true))
    {
        return Err(invalid(
            "Exceptions require an accountable assignee and a future expiry date.",
        ));
    }
    Ok(())
}
async fn change_finding(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(change): Json<FindingChange>,
) -> ApiResult<Json<Value>> {
    let user = permissions::write(&app, &headers, "reviews.write").await?;
    let mut tx = app.pool.begin().await?;
    let row = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM findings WHERE id=$1 FOR UPDATE",
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    .ok_or_else(|| ApiError(StatusCode::NOT_FOUND, "Finding not found.".into()))?;
    if row.get::<i64, _>("version") != change.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "This review changed. Reload before saving.".into(),
        ));
    }
    let before = finding_json(&row);
    validate_finding(before["status"].as_str().unwrap_or(""), &change)?;
    let after = json!({"status":change.status,"assignee":change.assignee,"due_date":change.due_date,"decision":change.decision,"evidence":change.evidence});
    sqlx::query(&crate::tenants::sql("UPDATE findings SET status=$1,assignee=$2,due_date=$3,decision=$4,evidence=$5,version=version+1 WHERE id=$6"))
        .bind(&change.status).bind(&change.assignee).bind(&change.due_date).bind(&change.decision).bind(&change.evidence).bind(&id).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('finding',$1,$2,'Review decision',$3,$4)")).bind(&id).bind(&user.name).bind(&before).bind(after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"ok":true})))
}

async fn audit(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<HashMap<String, String>>,
) -> ApiResult<Json<Value>> {
    permissions::identity(&app, &headers)?;
    let id = query
        .get("asset_id")
        .ok_or_else(|| invalid("asset_id is required."))?;
    let rows = sqlx::query(&crate::tenants::sql("SELECT * FROM audit WHERE (entity_type='asset' AND entity_id=$1) OR (entity_type='finding' AND entity_id IN(SELECT id FROM findings WHERE asset_id=$1)) ORDER BY at DESC,id DESC LIMIT 200"))
        .bind(id).fetch_all(&app.pool).await?;
    Ok(Json(json!(rows.iter().map(|r|json!({"actor":r.get::<String,_>("actor"),"action":r.get::<String,_>("action"),"at":r.get::<chrono::DateTime<Utc>,_>("at"),"before":r.get::<Option<Value>,_>("before_data"),"after":r.get::<Option<Value>,_>("after_data")})).collect::<Vec<_>>())))
}

fn csv_cell(value: &Value) -> String {
    let text = match value {
        Value::Null => String::new(),
        Value::String(v) => v.clone(),
        _ => value.to_string(),
    };
    let safe = if text.trim_start().starts_with(['=', '+', '-', '@'])
        || text.starts_with(['\t', '\r', '\n'])
    {
        format!("'{text}")
    } else {
        text
    };
    format!("\"{}\"", safe.replace('"', "\"\""))
}
async fn report(
    State(app): State<App>,
    Path(name): Path<String>,
    headers: HeaderMap,
) -> ApiResult<Response> {
    permissions::identity(&app, &headers)?;
    let mut output = String::new();
    if name == "assets.csv" {
        let mut tx = app.pool.begin().await?;
        sqlx::query(&crate::tenants::sql(
            "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
        ))
        .execute(&mut *tx)
        .await?;
        let current = technical::Current::load(&mut tx).await?;
        output.push_str("Asset ID,Application,Business unit,Lifecycle,SAM workflow,Reviewed business owner,Owner attestation,Mapping review,Annual amount,Currency,Cost basis,Renewal date,Notice date,Next review,Completeness percent,Source snapshot,Source warnings,Source business owner,Source technical owner,Reviewed technical owner,Total users (assignment reach),Active users (30 days),Sign-in events (30 days),SCIM evidence,Provisioning evidence,Package relationship,Source mapping,Reviewed service principal IDs,Decision reason,Evidence reference,Current assignment reach,Current active users (30 days),Current sign-ins (30 days),Current mapping basis,Current technical provenance,Business owner Entra ID,Technical owner Entra ID,Business owner Entra IDs,Technical owner Entra IDs,Technical owner cost center IDs\r\n");
        for r in sqlx::query(&crate::tenants::sql(
            "SELECT * FROM assets ORDER BY source->>'name',id",
        ))
        .fetch_all(&mut *tx)
        .await?
        {
            let s: Value = r.get("source");
            let m: Value = r.get("management");
            let technical = current.project(&s, &m);
            let values = [
                json!(r.get::<String, _>("id")),
                json!(portfolio::effective(&s, &m, "name")),
                json!(portfolio::effective(&s, &m, "business_unit")),
                m["lifecycle"].clone(),
                s["sam_status"].clone(),
                m["business_owner"].clone(),
                m["owner_attestation"].clone(),
                m["mapping_status"].clone(),
                s["annual_cost"].clone(),
                s["currency"].clone(),
                s["cost_basis"].clone(),
                if m["renewal_date"].as_str().unwrap_or("").is_empty() {
                    s["renewal_date"].clone()
                } else {
                    m["renewal_date"].clone()
                },
                m["notice_date"].clone(),
                m["next_review_date"].clone(),
                s["completeness"].clone(),
                json!(r.get::<String, _>("snapshot_id")),
                s["source_warnings"].clone(),
                s["business_owner"].clone(),
                s["technical_owner"].clone(),
                m["technical_owner"].clone(),
                s["total_users"].clone(),
                s["active_users_30d"].clone(),
                s["sign_ins_30d"].clone(),
                s["scim"].clone(),
                s["provisioning_status"].clone(),
                s["governed"].clone(),
                s["match_status"].clone(),
                m["service_principal_ids"].clone(),
                m["decision_reason"].clone(),
                m["evidence_ref"].clone(),
                technical["total_users"].clone(),
                technical["active_users_30d"].clone(),
                technical["sign_ins_30d"].clone(),
                technical["mapping_basis"].clone(),
                technical["sources"].clone(),
                m["business_owner_id"].clone(),
                m["technical_owner_id"].clone(),
                m["business_owner_ids"].clone(),
                m["technical_owner_ids"].clone(),
                m["technical_cost_center_ids"].clone(),
            ];
            output.push_str(&values.iter().map(csv_cell).collect::<Vec<_>>().join(","));
            output.push_str("\r\n");
        }
        tx.commit().await?;
    } else if name == "findings.csv" {
        output.push_str("Finding ID,Asset ID,Rule,Title,Severity,Status,Assignee,Due date,Decision,Evidence\r\n");
        for r in sqlx::query(&crate::tenants::sql("SELECT * FROM findings ORDER BY id"))
            .fetch_all(&app.pool)
            .await?
        {
            let value = finding_json(&r);
            output.push_str(
                &[
                    "id", "asset_id", "rule", "title", "severity", "status", "assignee",
                    "due_date", "decision", "evidence",
                ]
                .iter()
                .map(|k| csv_cell(&value[k]))
                .collect::<Vec<_>>()
                .join(","),
            );
            output.push_str("\r\n");
        }
    } else {
        return Err(ApiError(StatusCode::NOT_FOUND, "Report not found.".into()));
    }
    Ok((
        [
            (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                header::CONTENT_DISPOSITION,
                &crate::insights_reports::disposition(name.trim_end_matches(".csv")),
            ),
        ],
        output,
    )
        .into_response())
}

async fn ready(State(app): State<App>) -> StatusCode {
    if sqlx::query(&crate::tenants::sql("SELECT 1"))
        .execute(&app.pool)
        .await
        .is_ok()
    {
        StatusCode::OK
    } else {
        StatusCode::SERVICE_UNAVAILABLE
    }
}
fn router(app: App) -> Router {
    secure_router(platform_routes().merge(mcp::routes()), app)
}

// Shared HTTP handlers; deliberately excludes the MCP transport to prevent recursion.
fn platform_routes() -> Router<App> {
    Router::new()
        .route(
            "/api/collection/jobs",
            get(delta::status).post(delta::queue),
        )
        .route("/api/collection/plan", get(delta::preview))
        .route("/api/collection/jobs/:id", get(delta::detail))
        .route("/api/collection/jobs/:id/resume", post(delta::queue_resume))
        .route("/api/collection/jobs/:id/cancel", post(delta::cancel))
        .merge(shadow_links::routes())
        .merge(shadow_relationships::routes())
        .merge(portfolio_approvals::routes())
        .route(
            "/portfolio-approvals.js",
            get(|| async {
                (
                    [(
                        header::CONTENT_TYPE,
                        "application/javascript; charset=utf-8",
                    )],
                    include_str!("../web/portfolio-approvals.js"),
                )
            }),
        )
        .merge(service::routes())
        .route(
            "/",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/portfolio/:slug",
            get(|| async { Html(include_str!("../web/index.html")) }),
        )
        .route(
            "/app.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/app.js"),
                )
            }),
        )
        .route(
            "/styles.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/styles.css"),
                )
            }),
        )
        .route(
            "/admin",
            get(|| async { axum::response::Redirect::temporary("/service") }),
        )
        .route(
            "/admin.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/admin.js"),
                )
            }),
        )
        .route(
            "/shadow-ai",
            get(|| async { Html(include_str!("../web/shadow-ai.html")) }),
        )
        .route(
            "/shadow-ai.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/shadow-ai.js"),
                )
            }),
        )
        .route(
            "/shadow-ai.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/shadow-ai.css"),
                )
            }),
        )
        .route("/api/shadow-ai", get(shadow_ai::report))
        .route(
            "/shadow-app-details.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "application/javascript")],
                    include_str!("../web/shadow-app-details.js"),
                )
            }),
        )
        .route(
            "/api/shadow-ai/selection",
            axum::routing::put(shadow_ai::save_selection),
        )
        .route("/it", get(it::page))
        .route(
            "/integration",
            get(|| async { Html(include_str!("../web/integration.html")) }),
        )
        .route(
            "/integration.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/integration.js"),
                )
            }),
        )
        .route(
            "/it.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/it.js"),
                )
            }),
        )
        .route(
            "/it.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/it.css"),
                )
            }),
        )
        .route("/api/it/bootstrap", get(it::bootstrap))
        .route(
            "/api/it/applications/:id",
            get(it::detail).patch(it::change),
        )
        .route("/api/it/report.csv", get(it::report))
        .route(
            "/portal-links.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/portal-links.js"),
                )
            }),
        )
        .route(
            "/api/it/applications/:id/connections",
            get(relationships::app_connections),
        )
        .route("/api/objects", get(relationships::object))
        .route("/api/objects/people", get(relationship_people::read))
        .route("/api/profile", get(relationships::profile))
        .route("/api/it/activity", get(relationships::activity))
        .merge(integration::routes())
        .route(
            "/objects",
            get(|State(app): State<App>, headers: HeaderMap| async move {
                permissions::identity(&app, &headers)?;
                Ok::<_, ApiError>(Html(include_str!("../web/objects.html")))
            }),
        )
        .route(
            "/objects.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/objects.js"),
                )
            }),
        )
        .route(
            "/objects.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/objects.css"),
                )
            }),
        )
        .route(
            "/sources",
            get(|uri: axum::http::Uri| async move {
                let target = format!(
                    "/insights/explorer{}",
                    uri.query().map(|q| format!("?{q}")).unwrap_or_default()
                );
                axum::response::Redirect::temporary(&target)
            }),
        )
        .route(
            "/sources.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/sources.js"),
                )
            }),
        )
        .route(
            "/sources.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/sources.css"),
                )
            }),
        )
        .route(
            "/dependencies.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/dependencies.js"),
                )
            }),
        )
        .route(
            "/dependencies.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/dependencies.css"),
                )
            }),
        )
        .route("/api/sources", get(explorer::catalog))
        .route("/api/sources/:id/rows", get(explorer::rows))
        .route("/api/sources/:id/row/:row_id", get(explorer::row))
        .route("/api/sources/:id/export.csv", get(explorer::export))
        .route(
            "/api/platform/import-portfolio",
            post(admin::import_portfolio),
        )
        .route("/api/platform/import-it", post(admin::import_it))
        .route("/api/admin/status", get(admin::status))
        .route("/api/admin/ingest", post(admin::ingest))
        .route("/api/admin/import-portfolio", post(admin::import_portfolio))
        .route("/api/admin/import-it", post(admin::import_it))
        .route(
            "/api/admin/connections/:id",
            patch(admin::change_connection),
        )
        .route("/healthz", get(|| async { StatusCode::OK }))
        .route("/readyz", get(ready))
        .merge(tenants::routes())
        .merge(permissions::routes())
        .merge(ad::routes())
        .route("/api/bootstrap", get(portfolio_grid::bootstrap))
        .route(
            "/api/assets/:id",
            patch(change_asset).get(portfolio_grid::detail),
        )
        .route("/api/assets", post(portfolio::create))
        .route("/api/portfolio/catalog", get(portfolio::catalog))
        .route("/api/portfolio/preview", get(portfolio::preview))
        .route("/api/portfolio/contracts", get(portfolio::contracts))
        .route("/api/portfolio/snapshots/:id", get(portfolio::snapshot))
        .route("/api/findings/:id", patch(change_finding))
        .route("/api/audit", get(audit))
        .route("/api/reports/:name", get(report))
        .merge(insights::routes())
        .merge(identity_reports::routes())
        .merge(mcp_admin::routes())
        .merge(database_admin::routes())
        .merge(scheduler_admin::routes())
}

fn service_router(app: App) -> Router {
    secure_router(
        service::routes()
            .merge(endpoints::assets())
            .merge(insights_m365::dashboard_assets())
            .route("/service/assets/insights.js", get(insights::script))
            .route(
                "/service/assets/insights-dashboard.js",
                get(insights::dashboard_script),
            )
            .merge(tenants::routes())
            .route("/healthz", get(|| async { StatusCode::OK }))
            .route("/readyz", get(ready)),
        app,
    )
}

fn secure_router(routes: Router<App>, app: App) -> Router {
    routes.layer(DefaultBodyLimit::max(64*1024))
        .layer(axum::middleware::from_fn_with_state(app.clone(), access::guard))
        .layer(axum::middleware::from_fn_with_state(app.clone(), tenants::guard))
        .layer(axum::middleware::from_fn_with_state(app.clone(), mcp::authenticate))
        .layer(axum::middleware::map_response(|mut response: Response| async move {
            let h = response.headers_mut();
            h.insert(header::CACHE_CONTROL,"no-store".parse().unwrap());
            if !h.contains_key(header::CONTENT_SECURITY_POLICY) { h.insert(header::CONTENT_SECURITY_POLICY,"default-src 'self'; connect-src 'self' https://login.microsoftonline.com; script-src 'self'; style-src 'self'; img-src 'self' data:; object-src 'none'; base-uri 'none'; frame-ancestors 'none'; form-action 'self'".parse().unwrap()); }
            h.insert("x-content-type-options","nosniff".parse().unwrap());
            if !h.contains_key("referrer-policy") { h.insert("referrer-policy","same-origin".parse().unwrap()); }
            response
        })).with_state(app)
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let args: Vec<_> = env::args().skip(1).collect();
    let command = args.first().map(String::as_str).unwrap_or("serve");
    if command == "prepare-collection-schema" {
        anyhow::ensure!(args.len() == 1, "Usage: prepare-collection-schema");
        schema_bootstrap::prepare().await?;
        return Ok(());
    }
    if command == "migrate" {
        anyhow::ensure!(args.len() == 1, "Usage: migrate");
        anyhow::ensure!(
            env::var("SAM_TENANT_CODE").is_err(),
            "Migrations run at database scope"
        );
        schema_bootstrap::migrate().await?;
        return Ok(());
    }
    if ["--help", "-h", "help"].contains(&command) {
        println!("Usage: software-asset-manager [serve | serve-service | migrate | delta-status | delta-start --sources users,groups | delta-worker --run UUID | demo | import --sam PATH [--dashboard PATH] | import-ad --file PATH --actor OPERATOR | ingest-sources [--source ID] | rotate-database-password]\nDATABASE_URL is required except for rotate-database-password. Local mode requires AUTH_MODE=local and APP_ENV=development.");
        return Ok(());
    }
    anyhow::ensure!(
        ["serve", "serve-service", "demo", "import", "import-ad", "ingest-sources", "delta-worker", "delta-status", "delta-plan", "delta-start", "scheduled-sync", "jira-check", "jamf-check", "tenant-preflight", "rotate-database-password"].contains(&command),
        "Usage: software-asset-manager [serve | serve-service | migrate | delta-status | delta-start --sources users,groups | delta-worker --run UUID | demo | import --sam PATH [--dashboard PATH] | import-ad --file PATH --actor OPERATOR | ingest-sources [--source ID] | rotate-database-password]"
    );
    if command == "rotate-database-password" {
        anyhow::ensure!(args.len() == 1, "Usage: rotate-database-password");
        rotate_database_password().await?;
        return Ok(());
    }
    let auth = env::var("AUTH_MODE").unwrap_or("proxy".into());
    let environment = env::var("APP_ENV").unwrap_or("production".into());
    anyhow::ensure!(
        ["proxy", "local"].contains(&auth.as_str()),
        "AUTH_MODE must be proxy or local"
    );
    anyhow::ensure!(
        ["production", "development"].contains(&environment.as_str()),
        "APP_ENV must be production or development"
    );
    anyhow::ensure!(
        auth != "local" || environment == "development",
        "Local authentication is only permitted with APP_ENV=development"
    );
    let mut configured_groups = std::collections::HashSet::new();
    for (key, fallback) in [
        ("ADMIN_GROUP", "asset-admin"),
        ("EDITOR_GROUP", "asset-editor"),
        ("VIEWER_GROUP", "asset-viewer"),
    ] {
        let value = env::var(key).unwrap_or(fallback.into());
        anyhow::ensure!(!value.trim().is_empty() && value.trim() == value && !value.contains(',') && configured_groups.insert(value), "Role groups must be distinct, nonblank single group names without surrounding whitespace: {key}");
    }
    let pool = PgPoolOptions::new()
        .max_connections(10)
        .acquire_timeout(std::time::Duration::from_secs(30))
        .connect(
            &env::var("DATABASE_URL").map_err(|_| anyhow::anyhow!("DATABASE_URL is required"))?,
        )
        .await?;
    schema_bootstrap::run_migrations(&pool).await?;
    if env::var("SAM_TENANT_CODE").is_ok() || command == "tenant-preflight" {
        return tenants::worker(&pool, command, &args).await;
    }
    admin::recover_interrupted(&pool).await?;
    match command {
        "scheduled-sync" => {
            anyhow::ensure!(
                args.len() == 3 && args[1] == "--source",
                "Usage: scheduled-sync --source ID"
            );
            ingestion_setup::scheduled(&pool, &args[2]).await?;
        }
        "jamf-check" => {
            anyhow::ensure!(
                args.len() == 3 && args[1] == "--id",
                "Usage: jamf-check --id UUID"
            );
            jamf_service::run_check(&pool, Uuid::parse_str(&args[2])?).await?;
        }
        "jira-check" => {
            anyhow::ensure!(
                args.len() == 3 && args[1] == "--id",
                "Usage: jira-check --id UUID"
            );
            jira_service::check(&pool, Uuid::parse_str(&args[2])?).await?;
        }
        "import-ad" => {
            anyhow::ensure!(
                args.len() == 5
                    && args[1] == "--file"
                    && args[3] == "--actor"
                    && !args[4].trim().is_empty(),
                "Usage: import-ad --file PATH --actor OPERATOR"
            );
            let doc: Value =
                serde_json::from_reader(std::io::BufReader::new(std::fs::File::open(&args[2])?))?;
            let result = ad::import_document(&pool, &args[4], &doc)
                .await
                .map_err(|e| anyhow::anyhow!("{}", e.1))?;
            println!("{result}");
        }
        "delta-status" => {
            println!(
                "{}",
                serde_json::to_string_pretty(&delta::summary(&pool).await?)?
            );
        }
        "delta-plan" => {
            anyhow::ensure!(
                args.len() == 3 && args[1] == "--sources",
                "Usage: delta-plan --sources users,groups"
            );
            let requested = args[2].split(',').map(str::to_owned).collect::<Vec<_>>();
            println!(
                "{}",
                serde_json::to_string_pretty(
                    &json!({"requested_sources":requested,"sources":collection_contract::plan(&pool,&requested).await?,"retained":collection_contract::retained_status(&pool).await?,"contracts":collection_contract::contracts()})
                )?
            );
        }
        "delta-start" => {
            anyhow::ensure!(
                args.len() == 3 && args[1] == "--sources",
                "Usage: delta-start --sources users,groups"
            );
            let sources = args[2].split(',').map(str::to_owned).collect::<Vec<_>>();
            let run = delta::enqueue(&pool, &sources, "Kubernetes operator").await?;
            if env::var("DELTA_JOB_IMAGE").is_ok() {
                delta::dispatch(&pool, run)
                    .await
                    .map_err(|e| anyhow::anyhow!("{}", e.1))?;
            }
            println!("{run}");
        }
        "delta-worker" => {
            anyhow::ensure!(
                args.len() == 3 && args[1] == "--run",
                "Usage: delta-worker --run UUID"
            );
            delta::run(&pool, Uuid::parse_str(&args[2])?).await?;
        }
        "import" => {
            anyhow::ensure!(
                args.len() == 3 || args.len() == 5,
                "Usage: import --sam PATH [--dashboard PATH]"
            );
            anyhow::ensure!(
                args[1] == "--sam" && (args.len() == 3 || args[3] == "--dashboard"),
                "Usage: import --sam PATH [--dashboard PATH]"
            );
            importer::import(
                &pool,
                std::path::Path::new(&args[2]),
                args.get(4).map(std::path::Path::new),
            )
            .await?;
        }
        "ingest-sources" => {
            anyhow::ensure!(
                args.len() == 1 || (args.len() == 3 && args[1] == "--source"),
                "Usage: ingest-sources [--source ID]"
            );
            let root = env::var("SOURCE_DIRECTORY")
                .map(std::path::PathBuf::from)
                .map_err(|_| anyhow::anyhow!("SOURCE_DIRECTORY is required for ingest-sources"))?;
            admin::operator_ingest_sources(&pool, &root, args.get(2).map(String::as_str)).await?;
        }
        "demo" => {
            anyhow::ensure!(
                environment == "development",
                "Demo data is only permitted in development"
            );
            importer::demo(&pool).await?;
        }
        _ => {
            let bind = env::var("BIND_ADDR").unwrap_or("0.0.0.0:8080".into());
            let read_only = match env::var("READ_ONLY").unwrap_or("false".into()).as_str() {
                "true" => true,
                "false" => false,
                _ => anyhow::bail!("READ_ONLY must be true or false"),
            };
            let listener = tokio::net::TcpListener::bind(&bind).await?;
            if command == "serve-service" && !read_only && env::var("DELTA_JOB_IMAGE").is_ok() {
                let enhancement_pool = pool.clone();
                tokio::spawn(async move {
                    loop {
                        if let Err(error) = tenants::reconcile_enhancements(&enhancement_pool).await
                        {
                            eprintln!("Enhancement dispatcher: {error:#}");
                        }
                        tokio::time::sleep(std::time::Duration::from_secs(10)).await;
                    }
                });
            }
            println!("Asset Intelligence listening on {bind}; auth={auth}; read_only={read_only}");
            axum::serve(
                listener,
                (if command == "serve-service" {
                    service_router
                } else {
                    router
                })(App {
                    pool,
                    auth,
                    read_only,
                    source_root: env::var("SOURCE_DIRECTORY")
                        .ok()
                        .filter(|s| !s.trim().is_empty())
                        .map(std::path::PathBuf::from),
                }),
            )
            .with_graceful_shutdown(async {
                let _ = tokio::signal::ctrl_c().await;
            })
            .await?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn management() -> Value {
        json!({"lifecycle":"Unknown","business_owner":"","technical_owner":"","purpose":"","criticality":"Unknown","renewal_date":"","notice_date":"","next_review_date":"","owner_attestation":"Unverified","mapping_status":"Unreviewed","service_principal_ids":[],"decision_reason":"","evidence_ref":""})
    }
    #[test]
    fn cannot_skip_retirement_review() {
        let mut old = management();
        old["lifecycle"] = json!("Active");
        let mut next = old.clone();
        next["lifecycle"] = json!("Retired");
        assert!(validate_management(&old, &next, "reason", "ticket/1").is_err());
        next["lifecycle"] = json!("Retiring");
        assert!(validate_management(&old, &next, "reason", "ticket/1").is_ok());
    }
    #[test]
    fn accepted_mapping_and_owner_need_values() {
        let old = management();
        let mut next = old.clone();
        next["owner_attestation"] = json!("Accepted");
        assert!(validate_management(&old, &next, "reason", "ticket/1").is_err());
        next["business_owner"] = json!("Unknown");
        assert!(validate_management(&old, &next, "reason", "ticket/1").is_err());
        next["business_owner"] = json!("Owner");
        next["mapping_status"] = json!("Accepted");
        assert!(validate_management(&old, &next, "reason", "ticket/1").is_err());
        next["service_principal_ids"] = json!(["cf0ee0f4-a83b-4cb5-b77a-03d13b5a0cc1"]);
        assert!(validate_management(&old, &next, "reason", "ticket/1").is_ok());
    }
    #[test]
    fn finding_cannot_close_without_review() {
        let change = FindingChange {
            version: 1,
            status: "Closed".into(),
            assignee: "".into(),
            due_date: "".into(),
            decision: "reason".into(),
            evidence: "ticket/1".into(),
        };
        assert!(validate_finding("Detected", &change).is_err());
        assert!(validate_finding("Revalidated", &change).is_ok());
    }
    #[test]
    fn csv_disarms_formulas_and_quotes() {
        assert_eq!(
            csv_cell(&json!(" =HYPERLINK(\"x\")")),
            "\"' =HYPERLINK(\"\"x\"\")\""
        );
        assert_eq!(csv_cell(&Value::Null), "\"\"");
    }
    #[test]
    fn date_validation() {
        assert!(!valid_date("2026-02-30"));
        assert!(valid_date("2026-09-24"));
    }
    #[tokio::test]
    async fn identity_and_csrf_fail_closed() {
        let app = App {
            pool: PgPoolOptions::new()
                .connect_lazy("postgres://unused:unused@localhost/unused")
                .unwrap(),
            auth: "proxy".into(),
            read_only: false,
            source_root: None,
        };
        let mut h = HeaderMap::new();
        assert!(identity(&app, &h).is_err());
        h.insert(
            "x-auth-request-email",
            "owner@example.test".parse().unwrap(),
        );
        assert!(identity(&app, &h).is_err());
        h.insert("x-auth-request-groups", "asset-viewer".parse().unwrap());
        assert_eq!(identity(&app, &h).unwrap().role, "viewer");
        assert!(authorize_write(&app, &h).is_err());
        h.insert("x-auth-request-groups", "asset-editor".parse().unwrap());
        assert!(authorize_write(&app, &h).is_err());
        h.insert(
            "x-requested-with",
            "software-asset-manager".parse().unwrap(),
        );
        assert!(authorize_write(&app, &h).is_ok());
        h.insert("origin", "https://attacker.test".parse().unwrap());
        assert!(authorize_write(&app, &h).is_err());
    }
}

#[cfg(test)]
mod rotation_tests {
    use super::*;

    /// Key Vault legitimately answers a PUT with an empty body. That must parse as "empty body,
    /// status N", never as an error â€” the 2026-10-06 rotation treated it as failure and rolled the
    /// database back while Key Vault kept the new value.
    #[test]
    fn split_handles_an_empty_body() {
        let (body, status) = split_write_out(b"\n200").unwrap();
        assert!(body.is_empty());
        assert_eq!(status, 200);
    }

    #[test]
    fn split_separates_body_from_trailing_status() {
        let (body, status) = split_write_out(b"{\"id\":\"x\"}\n201").unwrap();
        assert_eq!(body, b"{\"id\":\"x\"}");
        assert_eq!(status, 201);
    }

    /// A body that itself ends in a newline keeps that newline; only the status line is stripped.
    #[test]
    fn split_keeps_a_body_newline_and_strips_only_the_status() {
        let (body, status) = split_write_out(b"{}\n\n404").unwrap();
        assert_eq!(body, b"{}\n");
        assert_eq!(status, 404);
    }

    #[test]
    fn split_rejects_output_without_a_status_line() {
        assert!(split_write_out(b"no newline here").is_err());
        assert!(split_write_out(b"body\nnot-a-number").is_err());
    }

    #[test]
    fn password_is_32_alphanumeric_chars_and_not_repeated() {
        let a = generate_password();
        let b = generate_password();
        assert_eq!(a.len(), 32);
        assert!(a.bytes().all(|c| c.is_ascii_alphanumeric()), "{a}");
        assert_ne!(a, b);
    }
}

#[cfg(test)]
mod dashboard_asset_tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;
    #[tokio::test]
    async fn insights_assets_are_identical_on_web_and_collection_routers() {
        let app = App {
            pool: sqlx::postgres::PgPoolOptions::new()
                .connect_lazy("postgres://unused:unused@localhost/unused")
                .unwrap(),
            auth: "local".into(),
            read_only: true,
            source_root: None,
        };
        let web = router(app.clone());
        let service = service_router(app);
        let pages = [
            include_str!("../web/insights.html"),
            include_str!("../web/insights-dashboard.html"),
            include_str!("../web/insights-m365.html"),
        ];
        let mut assets: std::collections::BTreeSet<_> = pages
            .iter()
            .flat_map(|html| html.split('"'))
            .filter(|s| s.starts_with("/service/assets/"))
            .collect();
        assets.extend([
            "/service/assets/pdfmake.min.js",
            "/service/assets/pdfmake-fonts.js",
            "/service/assets/teams-product.svg",
            "/service/assets/sharepoint-product.svg",
            "/service/assets/onedrive-product.svg",
            "/service/assets/exchange-product.svg",
        ]);
        assert!(assets.contains("/service/assets/insights-dashboard.js"));
        for path in assets {
            let request = || Request::builder().uri(path).body(Body::empty()).unwrap();
            let a = web.clone().oneshot(request()).await.unwrap();
            let b = service.clone().oneshot(request()).await.unwrap();
            assert_eq!(a.status(), StatusCode::OK, "web {path}");
            assert_eq!(b.status(), StatusCode::OK, "collection {path}");
            assert_eq!(
                a.headers()[header::CONTENT_TYPE],
                b.headers()[header::CONTENT_TYPE],
                "{path}"
            );
            assert_eq!(
                to_bytes(a.into_body(), 2 * 1024 * 1024).await.unwrap(),
                to_bytes(b.into_body(), 2 * 1024 * 1024).await.unwrap(),
                "{path}"
            );
        }
    }
}
