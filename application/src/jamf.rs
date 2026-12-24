//! Read-only Jamf Pro v4 inventory. IDs, credentials and evidence remain workspace scoped.
use crate::collection_contract::text;
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
    time::Duration,
};
use tokio::sync::Mutex;

pub const SOURCE: &str = "jamf_devices";
pub const PROFILE: &str = "jamf-pro-inventory-v4";
pub const GATEWAY_PROFILE: &str = "jamf-platform-pro-inventory-v4";
pub const SECTIONS: &[&str] = &[
    "GENERAL",
    "HARDWARE",
    "OPERATING_SYSTEM",
    "STORAGE",
    "APPLICATIONS",
    "USER_AND_LOCATION",
    "SECURITY",
    "DISK_ENCRYPTION",
    "EXTENSION_ATTRIBUTES",
];

#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub connection_id: uuid::Uuid,
    pub origin: String,
    pub client_id: String,
    pub vault_name: String,
    pub secret_name: String,
    pub tenant_id: uuid::Uuid,
    /// Jamf tenant context, distinct from the workspace's Entra directory.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_tenant_id: Option<uuid::Uuid>,
    /// Environment-scoped Platform integrations use this instead of a tenant header.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub gateway_environment_id: Option<uuid::Uuid>,
    pub profile: String,
    pub enabled: bool,
    #[serde(default)]
    pub site_ids: BTreeSet<String>,
    #[serde(default)]
    pub attributes: BTreeMap<String, Attribute>,
    #[serde(default)]
    pub entra_attribute_id: Option<String>,
    #[serde(default)]
    pub entra_attribute_provenance: Option<String>,
    pub freshness_hours: u32,
    #[serde(default)]
    pub readiness: crate::jamf_readiness::Rules,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_calls: Option<crate::connector_calls::Calls>,
}
#[derive(Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Attribute {
    pub label: String,
    pub data_type: String,
    pub unit: String,
}
pub fn native_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 20 && id.bytes().all(|b| b.is_ascii_digit())
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        if let Some(calls) = &self.api_calls {
            crate::connector_calls::validate(SOURCE, calls)?;
        }
        let u = reqwest::Url::parse(&self.origin).context("Jamf origin must be an HTTPS URL")?;
        ensure!(
            u.scheme() == "https"
                && u.host_str().is_some_and(|h| h.ends_with(".jamfcloud.com"))
                && u.username().is_empty()
                && u.password().is_none()
                && u.port().is_none()
                && u.path() == "/"
                && u.query().is_none()
                && u.fragment().is_none(),
            "Use the exact Jamf Cloud HTTPS origin without credentials, query or path"
        );
        ensure!(
            !self.connection_id.is_nil() && !self.tenant_id.is_nil(),
            "Jamf connection and directory IDs must be nonempty UUIDs"
        );
        ensure!(
            self.profile == PROFILE || self.profile == GATEWAY_PROFILE,
            "Unsupported Jamf API compatibility profile"
        );
        let gateway_host = matches!(
            u.host_str(),
            Some("us.api.jamfcloud.com" | "eu.api.jamfcloud.com" | "apac.api.jamfcloud.com")
        );
        if self.profile == GATEWAY_PROFILE {
            ensure!(
                gateway_host,
                "Choose a regional Jamf Gateway: us, eu or apac.api.jamfcloud.com"
            );
            let context = match (self.gateway_tenant_id, self.gateway_environment_id) {
                (Some(id), None) | (None, Some(id)) => Some(id),
                _ => None,
            };
            ensure!(context.is_some_and(|id| !id.is_nil() && id != self.tenant_id), "Gateway requires exactly one Jamf tenant or environment ID, distinct from the workspace Entra directory ID");
        } else {
            ensure!(
                !gateway_host
                    && u.host_str() != Some("api.jamfcloud.com")
                    && !u
                        .host_str()
                        .is_some_and(|h| h.ends_with(".api.jamfcloud.com")),
                "A Jamf Gateway requires the Platform Gateway profile"
            );
            ensure!(
                self.gateway_tenant_id.is_none() && self.gateway_environment_id.is_none(),
                "Direct Jamf Pro connections do not accept a Gateway context ID"
            );
        }
        ensure!(
            !self.client_id.is_empty()
                && self.client_id.len() <= 256
                && !self.client_id.chars().any(char::is_control),
            "Invalid Jamf API client ID"
        );
        for (value, max) in [(&self.vault_name, 24), (&self.secret_name, 127)] {
            ensure!(
                !value.is_empty()
                    && value.len() <= max
                    && value
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'-'),
                "Invalid Key Vault secret reference"
            );
        }
        ensure!(
            (1..=8760).contains(&self.freshness_hours)
                && self.attributes.len() <= 32
                && self.site_ids.len() <= 100,
            "Invalid Jamf scope or freshness limits"
        );
        ensure!(
            self.site_ids.iter().all(|s| native_id(s) || s == "-1"),
            "Invalid Jamf site ID"
        );
        for (id, a) in &self.attributes {
            ensure!(
                native_id(id)
                    && !a.label.is_empty()
                    && a.label.len() <= 100
                    && ["STRING", "INTEGER", "DATE_TIME"].contains(&a.data_type.as_str())
                    && a.unit.len() <= 40,
                "Invalid health extension attribute definition"
            );
        }
        if let Some(id) = &self.entra_attribute_id {
            ensure!(
                self.attributes.contains_key(id)
                    && self
                        .entra_attribute_provenance
                        .as_ref()
                        .is_some_and(|v| !v.trim().is_empty() && v.len() <= 1000),
                "Entra mapping requires an allowlisted attribute and verified semantic provenance"
            );
        }
        self.readiness.validate()?;
        Ok(())
    }
    pub fn fingerprint(&self) -> String {
        let mut value = json!(self);
        if self
            .api_calls
            .as_ref()
            .is_some_and(|calls| *calls == crate::connector_calls::defaults(SOURCE))
        {
            value.as_object_mut().unwrap().remove("api_calls");
        }
        crate::software_inventory::key(&value)
    }
    pub fn id(&self, native: &str) -> Result<String> {
        ensure!(native_id(native), "Invalid Jamf computer ID");
        Ok(format!("{}-{native}", self.connection_id))
    }
    pub fn native<'a>(&self, id: &'a str) -> Result<&'a str> {
        let native = id
            .strip_prefix(&format!("{}-", self.connection_id))
            .context("Jamf computer belongs to another connection")?;
        ensure!(native_id(native), "Invalid Jamf computer ID");
        Ok(native)
    }
}

struct Session {
    token: String,
    expires: tokio::time::Instant,
    next: tokio::time::Instant,
}
#[derive(Clone)]
pub struct Client {
    pub config: Config,
    http: reqwest::Client,
    session: Arc<Mutex<Session>>,
    secret: Arc<String>,
    base: String,
    token_url: String,
    budget_pool: Option<sqlx::PgPool>,
}
async fn body(mut response: reqwest::Response) -> Result<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Jamf response read failed"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= 32 * 1024 * 1024,
            "Jamf response exceeds 32 MiB"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes).map_err(|_| anyhow::anyhow!("Jamf response is not valid JSON"))
}
fn retry_delay(response: &reqwest::Response, attempt: u32) -> Result<u64> {
    let delay = response
        .headers()
        .get("retry-after")
        .and_then(|v| v.to_str().ok())
        .and_then(|v| {
            v.parse::<u64>().ok().or_else(|| {
                chrono::DateTime::parse_from_rfc2822(v).ok().map(|d| {
                    (d.with_timezone(&chrono::Utc) - chrono::Utc::now())
                        .num_seconds()
                        .max(1) as u64
                })
            })
        })
        .unwrap_or(1 << attempt);
    ensure!(
        delay <= 120,
        "Jamf requested a long retry delay; resume after the upstream limit clears"
    );
    Ok(delay.max(1))
}

impl Client {
    pub async fn new(pool: &sqlx::PgPool, config: Config) -> Result<Self> {
        config.validate()?;
        let (secret, _) =
            crate::jira::vault_credential(&config.vault_name, &config.secret_name).await?;
        let mut client = Self::with_secret(config, secret)?;
        client.budget_pool = Some(pool.clone());
        Ok(client)
    }
    fn with_secret(config: Config, secret: String) -> Result<Self> {
        let origin = config.origin.trim_end_matches('/');
        let gateway = config.profile == GATEWAY_PROFILE;
        let base = format!("{origin}/{}", if gateway { "pro" } else { "api" });
        let token_url = format!(
            "{origin}/{}",
            if gateway {
                "auth/token"
            } else {
                "api/oauth/token"
            }
        );
        Ok(Self {
            config,
            http: reqwest::Client::builder()
                .timeout(Duration::from_secs(90))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            session: Arc::new(Mutex::new(Session {
                token: String::new(),
                expires: tokio::time::Instant::now(),
                next: tokio::time::Instant::now(),
            })),
            secret: Arc::new(secret),
            base,
            token_url,
            budget_pool: None,
        })
    }
    #[cfg(test)]
    pub(crate) fn with_test_budget(mut self, pool: &sqlx::PgPool) -> Self {
        self.budget_pool = Some(pool.clone());
        self
    }
    async fn reserve_request(&self) -> Result<()> {
        if let Some(pool) = &self.budget_pool {
            // Short atomic reservation; no database transaction remains open during HTTP.
            let delay:f64=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO public.platform_jamf_request_budget(origin,next_at) VALUES($1,clock_timestamp()+interval '500 milliseconds') ON CONFLICT(origin) DO UPDATE SET next_at=greatest(clock_timestamp(),platform_jamf_request_budget.next_at)+interval '500 milliseconds' RETURNING greatest(0,extract(epoch FROM (next_at-clock_timestamp()-interval '500 milliseconds')))::float8")).bind(self.config.origin.trim_end_matches('/')).fetch_one(pool).await?;
            ensure!(
                delay <= 120.0,
                "Jamf origin request queue exceeded its bound; resume later"
            );
            tokio::time::sleep(Duration::from_secs_f64(delay.max(0.0))).await;
        }
        Ok(())
    }
    async fn defer_origin(&self, seconds: u64) -> Result<()> {
        if let Some(pool) = &self.budget_pool {
            sqlx::query(&crate::tenants::sql("UPDATE public.platform_jamf_request_budget SET next_at=greatest(next_at,clock_timestamp()+make_interval(secs=>$2)) WHERE origin=$1")).bind(self.config.origin.trim_end_matches('/')).bind(seconds as f64).execute(pool).await?;
        }
        Ok(())
    }
    // A shared request gate serializes this origin's workers, including token refresh
    // and Retry-After. No upstream URL, redirect or response body is trusted/logged.
    pub async fn get(&self, path: &str, query: &[(String, String)]) -> Result<Option<Value>> {
        ensure!(
            path.starts_with("/v4/computers-inventory")
                || path == "/v1/computer-extension-attributes",
            "Unsupported Jamf read endpoint"
        );
        let calls = self
            .config
            .api_calls
            .clone()
            .unwrap_or_else(|| crate::connector_calls::defaults(SOURCE));
        let recipe = crate::connector_calls::resolve(
            &calls,
            "jamf",
            "GET",
            path.trim_start_matches('/'),
            query,
            None,
        )?;
        let mut session = self.session.lock().await;
        let mut refreshed = false;
        for attempt in 0..5u32 {
            tokio::time::sleep_until(session.next).await;
            if session.token.is_empty() || session.expires <= tokio::time::Instant::now() {
                self.reserve_request().await?;
                let response = match self
                    .http
                    .post(&self.token_url)
                    .form(&[
                        ("grant_type", "client_credentials"),
                        ("client_id", self.config.client_id.as_str()),
                        ("client_secret", self.secret.as_str()),
                    ])
                    .send()
                    .await
                {
                    Ok(response) => response,
                    Err(_) if attempt < 4 => {
                        session.next =
                            tokio::time::Instant::now() + Duration::from_secs(1 << attempt);
                        continue;
                    }
                    Err(_) => anyhow::bail!("Jamf token transport failed"),
                };
                if matches!(response.status().as_u16(), 408 | 429 | 500..=599) && attempt < 4 {
                    session.next = tokio::time::Instant::now()
                        + Duration::from_secs(retry_delay(&response, attempt)?);
                    self.defer_origin(retry_delay(&response, attempt)?).await?;
                    continue;
                }
                let status = response.status();
                ensure!(
                    status.is_success(),
                    "Jamf token exchange returned HTTP {}",
                    status.as_u16()
                );
                let value = body(response).await?;
                session.token = value["access_token"]
                    .as_str()
                    .filter(|v| !v.is_empty())
                    .context("Jamf token missing")?
                    .to_owned();
                let seconds = value["expires_in"]
                    .as_u64()
                    .filter(|v| *v > 30 && *v <= 86400)
                    .context("Jamf token lifetime invalid")?;
                session.expires = tokio::time::Instant::now() + Duration::from_secs(seconds - 30);
            }
            session.next = tokio::time::Instant::now() + Duration::from_millis(500);
            self.reserve_request().await?;
            let mut request = self
                .http
                .request(
                    recipe.method.clone(),
                    format!("{}/{}", self.base, recipe.path),
                )
                .query(&recipe.query)
                .bearer_auth(&session.token);
            if let Some(tenant) = self.config.gateway_tenant_id {
                request = request.header("X-Tenant-Id", tenant.to_string());
            }
            if let Some(environment) = self.config.gateway_environment_id {
                request = request.header("X-Environment-Id", environment.to_string());
            }
            let response = match request.send().await {
                Ok(r) => r,
                Err(_) if attempt < 4 => {
                    session.next = tokio::time::Instant::now() + Duration::from_secs(1 << attempt);
                    continue;
                }
                Err(_) => anyhow::bail!("Jamf inventory transport failed"),
            };
            let status = response.status().as_u16();
            if status == 401 && !refreshed {
                session.token.clear();
                refreshed = true;
                continue;
            }
            if status == 404 {
                return Ok(None);
            }
            if (status == 408 || status == 429 || status >= 500) && attempt < 4 {
                let delay = retry_delay(&response, attempt)?;
                self.defer_origin(delay).await?;
                session.next = tokio::time::Instant::now() + Duration::from_secs(delay.max(1));
                continue;
            }
            ensure!(
                (200..300).contains(&status),
                "Jamf inventory returned HTTP {status}; accepted evidence retained"
            );
            return Ok(Some(body(response).await?));
        }
        anyhow::bail!("Jamf retry budget exhausted; accepted evidence retained")
    }
    pub fn sections(&self) -> Vec<(String, String)> {
        SECTIONS
            .iter()
            .map(|s| ("section".into(), s.to_string()))
            .collect()
    }
    pub async fn inventory(&self) -> Result<BTreeSet<String>> {
        let mut all = BTreeSet::new();
        let mut selected = BTreeSet::new();
        let mut total = None;
        for page in 0..10000 {
            let query = vec![
                ("section".into(), "GENERAL".into()),
                ("page".into(), page.to_string()),
                ("page-size".into(), "100".into()),
                ("sort".into(), "id:asc".into()),
            ];
            let value = self
                .get("/v4/computers-inventory", &query)
                .await?
                .context("Jamf v4 inventory unavailable")?;
            let count = value["totalCount"]
                .as_u64()
                .context("Jamf inventory total missing")?;
            ensure!(
                total.is_none_or(|t| t == count) && count <= 1_000_000,
                "Jamf inventory changed or exceeds supported scope; no removals accepted"
            );
            total = Some(count);
            let rows = value["results"]
                .as_array()
                .context("Jamf inventory results missing")?;
            ensure!(
                rows.len() <= 100 && (!rows.is_empty() || all.len() as u64 == count),
                "Jamf inventory pagination did not progress"
            );
            for row in rows {
                let id = self.config.id(text(row, "id"))?;
                ensure!(
                    all.insert(id.clone()),
                    "Jamf inventory repeated a computer ID"
                );
                if self.config.site_ids.is_empty()
                    || self
                        .config
                        .site_ids
                        .contains(text(&row["general"]["site"], "id"))
                {
                    selected.insert(id);
                }
            }
            ensure!(all.len() as u64 <= count, "Jamf inventory count mismatch");
            if all.len() as u64 == count {
                return Ok(selected);
            }
        }
        anyhow::bail!("Jamf inventory page limit reached")
    }
    pub async fn device(&self, id: &str) -> Result<Option<Value>> {
        let native = self.config.native(id)?;
        let Some(raw) = self
            .get(
                &format!("/v4/computers-inventory/{native}"),
                &self.sections(),
            )
            .await?
        else {
            return Ok(None);
        };
        ensure!(text(&raw, "id") == native, "Jamf detail identity mismatch");
        ensure!(
            self.config.site_ids.is_empty()
                || self
                    .config
                    .site_ids
                    .contains(text(&raw["general"]["site"], "id")),
            "Jamf computer changed site during collection; retained evidence unchanged"
        );
        Ok(Some(normalize(&self.config, &raw)?))
    }
    async fn attribute_definitions(&self) -> Result<Value> {
        if self.config.attributes.is_empty() {
            return Ok(json!([]));
        }
        let mut seen = BTreeSet::new();
        let mut found = BTreeMap::new();
        let mut expected = None;
        for page in 0..100 {
            let query = vec![
                ("page".into(), page.to_string()),
                ("page-size".into(), "100".into()),
                ("sort".into(), "id:asc".into()),
            ];
            let response = self
                .get("/v1/computer-extension-attributes", &query)
                .await?
                .context("Jamf extension attribute definitions unavailable")?;
            let total = response["totalCount"]
                .as_u64()
                .context("Jamf attribute definition total missing")?;
            ensure!(
                total <= 10000 && expected.is_none_or(|n| n == total),
                "Jamf attribute definition coverage changed or exceeded budget"
            );
            expected = Some(total);
            let rows = response["results"]
                .as_array()
                .context("Jamf attribute definitions missing")?;
            ensure!(
                rows.len() <= 100,
                "Jamf attribute definition page exceeds requested limit"
            );
            for row in rows {
                let id = text(row, "id");
                ensure!(
                    native_id(id) && seen.insert(id.to_owned()),
                    "Jamf attribute definition identity missing or repeated"
                );
                if let Some(configured) = self.config.attributes.get(id) {
                    let coverage = if row["enabled"] == false {
                        "Disabled"
                    } else if row["dataType"] != configured.data_type {
                        "Unsupported"
                    } else {
                        "Available"
                    };
                    let mut definition = pick(
                        row,
                        &[
                            "id",
                            "name",
                            "dataType",
                            "enabled",
                            "inputType",
                            "inventoryDisplayType",
                        ],
                    );
                    definition["coverage"] = json!(coverage);
                    definition["unit"] = json!(configured.unit);
                    found.insert(id.to_owned(), definition);
                }
            }
            ensure!(
                seen.len() as u64 <= total,
                "Jamf attribute definition total inconsistent"
            );
            if seen.len() as u64 == total {
                return Ok(json!(self
                    .config
                    .attributes
                    .keys()
                    .map(|id| found
                        .remove(id)
                        .unwrap_or_else(|| json!({"id":id,"coverage":"Missing"})))
                    .collect::<Vec<_>>()));
            }
            ensure!(
                !rows.is_empty(),
                "Jamf attribute definition pagination made no progress"
            );
        }
        anyhow::bail!("Jamf attribute definition pagination exceeded budget")
    }
    pub async fn check(&self) -> Result<Value> {
        let definitions = self.attribute_definitions().await?;
        let mut q = self.sections();
        q.extend([
            ("page".into(), "0".into()),
            ("page-size".into(), "1".into()),
            ("sort".into(), "id:asc".into()),
        ]);
        let v = self
            .get("/v4/computers-inventory", &q)
            .await?
            .context("Jamf v4 inventory unsupported")?;
        let total = v["totalCount"]
            .as_u64()
            .context("Jamf inventory total missing")?;
        let rows = v["results"]
            .as_array()
            .context("Jamf inventory results missing")?;
        ensure!(
            rows.len() <= 1 && (total == 0) == rows.is_empty(),
            "Jamf readiness inventory inconsistent"
        );
        for row in rows {
            normalize(&self.config, row)?;
        }
        Ok(
            json!({"status":"Passed","profile":self.config.profile,"total_computers":total,"sampled":rows.len(),"required_sections":SECTIONS,"attribute_definitions":definitions,"attribute_coverage":rows.first().map(|r|health(&self.config,r)),"checked_at":chrono::Utc::now()}),
        )
    }
}

fn pick(raw: &Value, fields: &[&str]) -> Value {
    let mut v = json!({});
    for f in fields {
        if let Some(value) = raw.get(*f) {
            v[*f] = value.clone();
        }
    }
    v
}
fn mb(value: &Value) -> Value {
    value
        .as_u64()
        .filter(|n| *n > 0)
        .and_then(|n| n.checked_mul(1_000_000))
        .map_or(Value::Null, |v| json!(v))
}
fn health(c: &Config, raw: &Value) -> Value {
    let mut all = BTreeMap::new();
    for section in [
        raw,
        &raw["general"],
        &raw["hardware"],
        &raw["operatingSystem"],
        &raw["userAndLocation"],
    ] {
        for a in section["extensionAttributes"]
            .as_array()
            .into_iter()
            .flatten()
        {
            let id = text(a, "definitionId");
            if c.attributes.contains_key(id) {
                all.entry(id.to_owned()).or_insert_with(Vec::new).push(a);
            }
        }
    }
    json!(c.attributes.iter().map(|(id,definition)| {let matches=all.get(id);let attr=matches.filter(|m|m.iter().all(|a|*a==m[0])).map(|m|m[0]);let coverage=match attr {None if matches.is_some()=>"Ambiguous",None=>"Missing",Some(a) if a["enabled"]==false=>"Disabled",Some(a) if a["dataType"]!=definition.data_type=>"Unsupported",Some(a) if a["values"].as_array().is_none_or(|v|v.is_empty())=>"Missing",Some(a) if a["values"].as_array().is_some_and(|values| values.iter().any(|v| match definition.data_type.as_str() {"STRING"=>!v.is_string(),"INTEGER"=>!v.as_str().is_some_and(|s|s.parse::<i64>().is_ok()) && !v.is_i64(),"DATE_TIME"=>!v.as_str().is_some_and(|s|chrono::DateTime::parse_from_rfc3339(s).is_ok()),_=>true}))=>"Unsupported",_=>"Available"};json!({"id":id,"label":definition.label,"data_type":definition.data_type,"unit":definition.unit,"coverage":coverage,"values":if coverage=="Available" {attr.unwrap()["values"].clone()}else{Value::Null},"reported_at":raw["general"]["reportDate"]})}).collect::<Vec<_>>())
}
pub fn normalize(c: &Config, raw: &Value) -> Result<Value> {
    for key in [
        "general",
        "hardware",
        "operatingSystem",
        "storage",
        "userAndLocation",
        "security",
        "diskEncryption",
    ] {
        ensure!(raw[key].is_object(), "Jamf required section missing: {key}");
    }
    for (section, fields) in [
        (
            "general",
            &[
                "name",
                "managementId",
                "reportDate",
                "lastCheckIn",
                "lastContact",
                "lastEnrolledDate",
                "initialEntryDate",
            ][..],
        ),
        (
            "hardware",
            &[
                "make",
                "model",
                "modelIdentifier",
                "serialNumber",
                "batteryHealth",
            ][..],
        ),
        (
            "operatingSystem",
            &["name", "version", "build", "fileVault2Status"][..],
        ),
    ] {
        for field in fields {
            ensure!(
                raw[section][*field].is_null() || raw[section][*field].is_string(),
                "Jamf field has unexpected type: {section}.{field}"
            );
        }
    }
    ensure!(
        raw["general"]["remoteManagement"]["managed"].is_null()
            || raw["general"]["remoteManagement"]["managed"].is_boolean(),
        "Jamf management state has unexpected type"
    );
    let apps = raw["applications"]
        .as_array()
        .context("Jamf applications section missing; not an empty installation list")?;
    ensure!(
        apps.len() <= 50000,
        "Jamf applications exceed supported per-device limit"
    );
    let g = &raw["general"];
    let h = &raw["hardware"];
    let os = &raw["operatingSystem"];
    let mut software = BTreeMap::new();
    for app in apps {
        ensure!(
            app.is_object() && !text(app, "name").is_empty(),
            "Jamf application name missing"
        );
        let mut row = pick(
            app,
            &[
                "name",
                "path",
                "version",
                "cfBundleShortVersionString",
                "cfBundleVersion",
                "bundleId",
                "macAppStore",
                "sizeMegabytes",
                "updateAvailable",
                "externalVersionId",
            ],
        );
        row["reportedVersion"] = row["version"].clone();
        let version_field = ["version", "cfBundleShortVersionString", "cfBundleVersion"]
            .into_iter()
            .find(|f| row[*f].as_str().is_some_and(|v| !v.trim().is_empty()));
        row["version"] = version_field.map_or(Value::Null, |f| row[f].clone());
        row["versionBasis"] = json!(version_field);
        row["id"] = json!(crate::software_inventory::key(&json!([
            c.connection_id,
            raw["id"],
            row["bundleId"],
            row["name"],
            row["version"],
            row["cfBundleShortVersionString"],
            row["cfBundleVersion"],
            row["path"]
        ])));
        row["productIdentity"] = json!(crate::software_inventory::key(&json!([
            c.connection_id,
            row["bundleId"],
            row["name"]
        ])));
        row["displayName"] = row["name"].clone();
        row["publisher"] = Value::Null;
        row["platform"] = json!("macOS");
        software.insert(row["id"].as_str().unwrap().to_owned(), row);
    }
    let attributes = health(c, raw);
    let entra = c
        .entra_attribute_id
        .as_ref()
        .and_then(|id| {
            attributes
                .as_array()?
                .iter()
                .find(|a| a["id"] == *id && a["coverage"] == "Available")
        })
        .and_then(|a| a["values"].as_array())
        .filter(|v| v.len() == 1)
        .and_then(|v| v[0].as_str())
        .and_then(|s| uuid::Uuid::parse_str(s).ok())
        .filter(|id| !id.is_nil());
    let disks = raw["storage"]["disks"]
        .as_array()
        .context("Jamf storage disks missing")?;
    let boots: Vec<_> = disks
        .iter()
        .flat_map(|d| d["partitions"].as_array().into_iter().flatten())
        .filter(|p| p["partitionType"] == "BOOT")
        .collect();
    let (total, free) = if let [boot] = boots.as_slice() {
        let total = mb(&boot["sizeMegabytes"]);
        let free = boot["availableMegabytes"]
            .as_u64()
            .and_then(|n| n.checked_mul(1_000_000))
            .map_or(Value::Null, |v| json!(v));
        if total
            .as_u64()
            .zip(free.as_u64())
            .is_some_and(|(t, f)| f <= t)
        {
            (total, free)
        } else {
            (Value::Null, Value::Null)
        }
    } else {
        (Value::Null, Value::Null)
    };
    let mut result = json!({"Id":c.id(text(raw,"id"))?,"JamfComputerId":raw["id"],"ConnectionId":c.connection_id,"Udid":raw["udid"],"ManagementId":g["managementId"],"DeviceName":g["name"],"Manufacturer":h["make"],"Model":h["model"],"ModelIdentifier":h["modelIdentifier"],"SerialNumber":h["serialNumber"],"OperatingSystem":os["name"],"OsVersion":os["version"],"OsBuild":os["build"],"Architecture":h["processorArchitecture"],"PhysicalMemoryInBytes":mb(&h["totalRamMegabytes"]),"NativeMemory":{"value":h["totalRamMegabytes"],"unit":"MB","bytes_per_unit":1000000},"TotalStorageSpaceInBytes":total,"FreeStorageSpaceInBytes":free,"UsedStorageSpaceInBytes":total.as_u64().zip(free.as_u64()).and_then(|(t,f)|t.checked_sub(f))});
    result.as_object_mut().unwrap().extend(json!({"Storage":raw["storage"],"StorageBasis":if boots.len()==1{"Single reported boot partition; MB converted to bytes"}else{"Unknown: no unique boot partition"},"Managed":g["remoteManagement"]["managed"],"ManagementBasis":"Jamf remoteManagement.managed","AssignedUser":pick(&raw["userAndLocation"],&["username","realname","email","position","departmentId","buildingId","room"]),"OwnerBasis":"Jamf assigned user; distinct from Intune primary users and Entra registered owners","EnrollmentDate":g["lastEnrolledDate"],"InitialEntryDate":g["initialEntryDate"],"InventoryReportDate":g["reportDate"],"LastCheckIn":g["lastCheckIn"],"LastContact":g["lastContact"],"Site":g["site"],"FileVaultStatus":os["fileVault2Status"],"IsEncrypted":raw["diskEncryption"]["fileVault2Enabled"].as_bool(),"Security":pick(&raw["security"],&["sipStatus","gatekeeperStatus","firewallEnabled","secureBootLevel","activationLockEnabled","lockdownModeEnabled","xprotectVersion"]),"BatteryHealth":h["batteryHealth"],"BatteryChargePercent":h["batteryCapacityPercent"],"HealthAttributes":attributes,"VerifiedEntraDeviceId":entra,"EntraIdentityProvenance":c.entra_attribute_provenance,"InstalledSoftware":software.into_values().collect::<Vec<_>>(),"SoftwareCollectedAt":g["reportDate"],"ApiProfile":PROFILE}).as_object().unwrap().clone());
    for f in [
        "InventoryReportDate",
        "LastCheckIn",
        "LastContact",
        "EnrollmentDate",
    ] {
        if let Some(s) = result[f].as_str().filter(|s| !s.is_empty()) {
            chrono::DateTime::parse_from_rfc3339(s).context("Invalid Jamf inventory timestamp")?;
        }
    }
    result["BatteryChargePercent"] = h["batteryCapacityPercent"]
        .as_u64()
        .filter(|n| *n <= 100)
        .map_or(Value::Null, |n| json!(n));
    result["BatteryApplicability"] = json!(match text(h, "modelIdentifier") {
        m if m.starts_with("MacBook") => "Applicable",
        m if ["iMac", "Macmini", "MacPro", "MacStudio"]
            .iter()
            .any(|prefix| m.starts_with(prefix)) =>
            "Not applicable",
        _ => "Unknown",
    });
    // Native evidence carries upstream timestamps. Local retrieval time belongs
    // in the run/receipt, never in the material-change digest.
    crate::device_inventory::canonicalize(&mut result);
    Ok(result)
}

/// Retain last-known optional values explicitly; they are never current coverage.
pub fn retain_optional_health(current: &mut Value, previous: &Value) {
    if let Some(attributes) = current["HealthAttributes"].as_array_mut() {
        for a in attributes {
            if a["coverage"] == "Available" {
                continue;
            }
            if let Some(old) = previous["HealthAttributes"].as_array().and_then(|rows| {
                rows.iter().find(|old| {
                    old["id"] == a["id"]
                        && old["data_type"] == a["data_type"]
                        && old["unit"] == a["unit"]
                })
            }) {
                if old["coverage"] == "Available" {
                    a["last_known"] =
                        json!({"values":old["values"],"reported_at":old["reported_at"]});
                } else if let Some(saved) = old.get("last_known") {
                    a["last_known"] = saved.clone();
                }
            }
        }
    }
    if current["BatteryHealth"].is_null()
        || current["BatteryHealth"] == "UNKNOWN"
        || current["BatteryHealth"] == "UNSUPPORTED"
    {
        let saved = if previous["BatteryHealth"]
            .as_str()
            .is_some_and(|v| ["NORMAL", "SERVICE_RECOMMENDED", "NON_GENUINE"].contains(&v))
        {
            json!({"value":previous["BatteryHealth"],"reported_at":previous["InventoryReportDate"]})
        } else {
            previous["LastKnownBatteryHealth"].clone()
        };
        if !saved.is_null() {
            current["LastKnownBatteryHealth"] = saved;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    pub fn config() -> Config {
        serde_json::from_value(json!({"connection_id":"11111111-1111-4111-8111-111111111111","origin":"https://fixture.jamfcloud.com","client_id":"fixture","vault_name":"fixture-vault","secret_name":"fixture-secret","tenant_id":"22222222-2222-4222-8222-222222222222","profile":PROFILE,"enabled":true,"freshness_hours":24})).unwrap()
    }
    pub fn computer(id: &str) -> Value {
        json!({"id":id,"udid":"33333333-3333-4333-8333-333333333333","general":{"name":"Fixture Mac","managementId":"44444444-4444-4444-8444-444444444444","remoteManagement":{"managed":true},"reportDate":"2026-12-08T01:00:00Z","lastCheckIn":"2026-12-08T02:00:00Z","lastContact":"2026-12-08T03:00:00Z","lastEnrolledDate":"2025-01-01T00:00:00Z","site":{"id":"1"}},"hardware":{"make":"Apple","model":"MacBook Pro","serialNumber":"FIXTURE","totalRamMegabytes":16000,"batteryHealth":"NORMAL","batteryCapacityPercent":83},"operatingSystem":{"name":"macOS","version":"15.2","fileVault2Status":"BOOT_ENCRYPTED"},"storage":{"disks":[{"id":"1","sizeMegabytes":500000,"partitions":[{"partitionType":"BOOT","sizeMegabytes":400000,"availableMegabytes":100000},{"partitionType":"OTHER","sizeMegabytes":400000,"availableMegabytes":100000}]}]},"applications":[{"name":"Example App","bundleId":"com.example.app","version":"2.10","cfBundleShortVersionString":"2.10","cfBundleVersion":"120","path":"/Applications/Example.app"}],"userAndLocation":{"username":"fixture"},"security":{"firewallEnabled":true,"password":"must-not-survive"},"diskEncryption":{"fileVault2Enabled":true,"recoveryKey":"must-not-survive"}})
    }
    #[test]
    fn optional_health_preserves_last_known_and_version_fallback() {
        let mut c = config();
        c.attributes.insert(
            "1".into(),
            Attribute {
                label: "Cycles".into(),
                data_type: "INTEGER".into(),
                unit: "cycles".into(),
            },
        );
        let mut raw = computer("1");
        raw["extensionAttributes"] =
            json!([{"definitionId":"1","enabled":true,"dataType":"INTEGER","values":["100"]}]);
        let old = normalize(&c, &raw).unwrap();
        raw["extensionAttributes"] = json!([]);
        raw["hardware"]["batteryHealth"] = Value::Null;
        raw["hardware"]["batteryCapacityPercent"] = json!(900);
        raw["applications"][0]["version"] = Value::Null;
        let mut current = normalize(&c, &raw).unwrap();
        retain_optional_health(&mut current, &old);
        assert_eq!(current["HealthAttributes"][0]["coverage"], "Missing");
        assert!(current["HealthAttributes"][0]["values"].is_null());
        assert_eq!(
            current["HealthAttributes"][0]["last_known"]["values"],
            json!(["100"])
        );
        assert!(current["BatteryHealth"].is_null());
        assert!(current["BatteryChargePercent"].is_null());
        assert_eq!(current["LastKnownBatteryHealth"]["value"], "NORMAL");
        assert_eq!(current["InstalledSoftware"][0]["version"], "2.10");
        assert_eq!(
            current["InstalledSoftware"][0]["versionBasis"],
            "cfBundleShortVersionString"
        );
        let mut repeated = normalize(&c, &raw).unwrap();
        retain_optional_health(&mut repeated, &current);
        assert_eq!(current, repeated);
    }
    #[test]
    fn normalization_preserves_semantics_and_never_infers_identity() {
        let c = config();
        c.validate().unwrap();
        let r = normalize(&c, &computer("7")).unwrap();
        assert!(r["VerifiedEntraDeviceId"].is_null());
        assert!(r["EntraObjectId"].is_null());
        assert!(r["PrimaryUsers"].is_null());
        assert!(r["ComplianceState"].is_null());
        assert_eq!(r["PhysicalMemoryInBytes"], 16_000_000_000u64);
        assert_eq!(r["TotalStorageSpaceInBytes"], 400_000_000_000u64);
        assert_eq!(r["UsedStorageSpaceInBytes"], 300_000_000_000u64);
        assert_ne!(r["LastCheckIn"], r["InventoryReportDate"]);
        assert!(!r.to_string().contains("must-not-survive"));
        let m = crate::software_inventory::model(SOURCE, &r).unwrap();
        assert_eq!(
            m["SoftwareEvidence"][0]["kind"],
            "Jamf installed application"
        );
        assert!(m["SoftwareEvidence"][0]["sha256"].is_null());
        assert!(m["SoftwareReleases"][0]["publisher"].is_null());
        assert_eq!(
            m["SoftwareEvidence"][0]["path"],
            "/Applications/Example.app"
        );
    }
    #[test]
    fn missing_required_sections_and_ambiguous_boot_storage() {
        let c = config();
        let mut raw = computer("7");
        raw.as_object_mut().unwrap().remove("applications");
        assert!(normalize(&c, &raw).is_err());
        raw["applications"] = json!([]);
        assert!(normalize(&c, &raw).is_ok());
        raw["storage"]["disks"][0]["partitions"][1]["partitionType"] = json!("BOOT");
        assert!(normalize(&c, &raw).unwrap()["TotalStorageSpaceInBytes"].is_null());
        raw["hardware"]["totalRamMegabytes"] = json!(u64::MAX);
        assert!(normalize(&c, &raw).unwrap()["PhysicalMemoryInBytes"].is_null());
    }
    #[test]
    fn software_replays_order_versions_and_paths() {
        let c = config();
        let mut raw = computer("7");
        let a = raw["applications"][0].clone();
        let mut b = a.clone();
        b["path"] = json!("/Other/Example.app");
        let mut v = a.clone();
        v["version"] = json!("3");
        raw["applications"] = json!([a.clone(), b.clone(), v.clone(), a]);
        let r = normalize(&c, &raw).unwrap();
        assert_eq!(r["InstalledSoftware"].as_array().unwrap().len(), 3);
        raw["applications"].as_array_mut().unwrap().reverse();
        assert_eq!(normalize(&c, &raw).unwrap(), r);
        let m = crate::software_inventory::model(SOURCE, &r).unwrap();
        assert_eq!(m["SoftwareInstallations"].as_array().unwrap().len(), 3);
    }
    #[test]
    fn extension_attribute_mapping_requires_provenance_and_exact_guid() {
        let mut c = config();
        c.entra_attribute_id = Some("12".into());
        assert!(c.validate().is_err());
        c.attributes.insert(
            "12".into(),
            Attribute {
                label: "Directory device ID".into(),
                data_type: "STRING".into(),
                unit: "UUID".into(),
            },
        );
        c.entra_attribute_provenance =
            Some("Verified producer emits Entra deviceId, not object ID".into());
        c.validate().unwrap();
        let mut raw = computer("7");
        raw["extensionAttributes"] = json!([{"definitionId":"12","enabled":true,"dataType":"STRING","values":["55555555-5555-4555-8555-555555555555"]},{"definitionId":"99","values":["not-allowlisted"]}]);
        let r = normalize(&c, &raw).unwrap();
        assert_eq!(
            r["VerifiedEntraDeviceId"],
            "55555555-5555-4555-8555-555555555555"
        );
        assert!(!r.to_string().contains("not-allowlisted"));
        raw["extensionAttributes"][0]["enabled"] = json!(false);
        assert!(normalize(&c, &raw).unwrap()["VerifiedEntraDeviceId"].is_null());
    }
    #[test]
    fn origin_and_namespace_are_strict() {
        let mut c = config();
        for origin in [
            "http://fixture.jamfcloud.com",
            "https://user:pass@fixture.jamfcloud.com",
            "https://fixture.jamfcloud.com/other",
            "https://fixture.jamfcloud.com.evil.invalid",
        ] {
            c.origin = origin.into();
            assert!(c.validate().is_err());
        }
        c = config();
        assert!(c.native(&c.id("123").unwrap()).is_ok());
        assert!(c.id("../123").is_err());
        let mut other = c.clone();
        other.connection_id = uuid::Uuid::new_v4();
        assert!(other.native(&c.id("123").unwrap()).is_err());
    }
    pub fn fixture_client(base: String) -> Client {
        let mut c = Client::with_secret(config(), "synthetic-secret".into()).unwrap();
        assert!(base.starts_with("http://127.0.0.1:"));
        c.token_url = format!("{base}/oauth/token");
        c.base = base;
        c
    }
    #[test]
    fn gateway_configuration_is_explicit_and_preserves_legacy_fingerprints() {
        let mut c = config();
        let old = serde_json::to_value(&c).unwrap();
        assert!(old.get("gateway_tenant_id").is_none());
        assert!(old.get("gateway_environment_id").is_none());
        assert_eq!(c.fingerprint(), crate::software_inventory::key(&old));
        c.origin = "https://us.api.jamfcloud.com".into();
        assert!(c.validate().is_err());
        c.profile = GATEWAY_PROFILE.into();
        assert!(c.validate().is_err());
        c.gateway_tenant_id = Some(c.tenant_id);
        assert!(c.validate().is_err());
        c.gateway_tenant_id = Some(uuid::Uuid::nil());
        assert!(c.validate().is_err());
        c.gateway_tenant_id =
            Some(uuid::Uuid::parse_str("55555555-5555-4555-8555-555555555555").unwrap());
        for region in ["us", "eu", "apac"] {
            c.origin = format!("https://{region}.api.jamfcloud.com");
            c.validate().unwrap();
            let client = Client::with_secret(c.clone(), "fixture".into()).unwrap();
            assert_eq!(client.base, format!("{}/pro", c.origin));
            assert_eq!(client.token_url, format!("{}/auth/token", c.origin));
        }
        let tenant_fingerprint = c.fingerprint();
        let tenant_json = serde_json::to_value(&c).unwrap();
        assert!(tenant_json.get("gateway_environment_id").is_none());
        assert_eq!(
            tenant_fingerprint,
            crate::software_inventory::key(&tenant_json)
        );
        c.gateway_environment_id = c.gateway_tenant_id;
        assert!(c.validate().is_err());
        c.gateway_tenant_id = None;
        c.validate().unwrap();
        c.gateway_environment_id = Some(c.tenant_id);
        assert!(c.validate().is_err());
        c.gateway_environment_id = Some(uuid::Uuid::nil());
        assert!(c.validate().is_err());
        c.gateway_environment_id = Some(uuid::Uuid::new_v4());
        c.validate().unwrap();
        let mut direct = c.clone();
        direct.profile = PROFILE.into();
        direct.origin = "https://fixture.jamfcloud.com".into();
        assert!(direct.validate().is_err());
        for origin in [
            "https://fixture.jamfcloud.com",
            "https://api.jamfcloud.com",
            "https://us.api.jamfcloud.com.evil.invalid",
            "https://us.api.jamfcloud.com/pro",
            "https://us.api.jamfcloud.com/?region=eu",
        ] {
            c.origin = origin.into();
            assert!(c.validate().is_err());
        }
    }
    #[tokio::test]
    async fn gateway_transport_pages_refreshes_and_preserves_tenant_context() -> Result<()> {
        gateway_transport(false).await
    }
    #[tokio::test]
    async fn gateway_transport_pages_refreshes_and_preserves_environment_context() -> Result<()> {
        gateway_transport(true).await
    }
    async fn gateway_transport(environment: bool) -> Result<()> {
        use axum::{
            extract::Query,
            http::{HeaderMap, StatusCode, Uri},
            response::IntoResponse,
            routing::{get, post},
            Form, Json, Router,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        const TENANT: &str = "55555555-5555-4555-8555-555555555555";
        fn context(h: &HeaderMap, environment: bool) {
            let (expected, absent) = if environment {
                ("x-environment-id", "x-tenant-id")
            } else {
                ("x-tenant-id", "x-environment-id")
            };
            assert_eq!(h[expected], TENANT);
            assert!(!h.contains_key(absent));
            assert_eq!(h["authorization"], "Bearer fixture-token");
        }
        let tokens = Arc::new(AtomicUsize::new(0));
        let seen_tokens = tokens.clone();
        let details = Arc::new(AtomicUsize::new(0));
        let seen_details = details.clone();
        let router = Router::new()
            .route("/auth/token", post(move |headers: HeaderMap, Form(form): Form<BTreeMap<String,String>>| {
                let count = seen_tokens.clone();
                async move {
                    assert!(!headers.contains_key("x-tenant-id"));
                    assert!(!headers.contains_key("x-environment-id"));
                    assert_eq!(form["grant_type"], "client_credentials");
                    assert_eq!(form["client_id"], "fixture");
                    assert_eq!(form["client_secret"], "synthetic-secret");
                    count.fetch_add(1, Ordering::SeqCst);
                    Json(json!({"access_token":"fixture-token","expires_in":900}))
                }
            }))
            .route("/pro/v4/computers-inventory", get(move |h: HeaderMap, Query(q): Query<BTreeMap<String,String>>| async move {
                context(&h, environment);
                assert_eq!(q["page-size"], "100");
                assert_eq!(q["sort"], "id:asc");
                let id = if q["page"] == "0" { "1" } else { "2" };
                Json(json!({"totalCount":2,"results":[{"id":id}]}))
            }))
            .route("/pro/v4/computers-inventory/1", get(move |h: HeaderMap, uri: Uri| {
                let count = seen_details.clone();
                async move {
                    context(&h, environment);
                    assert!(uri.query().unwrap().contains("section=HARDWARE"));
                    if count.fetch_add(1, Ordering::SeqCst) == 0 { StatusCode::UNAUTHORIZED.into_response() }
                    else { Json(computer("1")).into_response() }
                }
            }))
            .route("/pro/v4/computers-inventory/2", get(move |h: HeaderMap| async move { context(&h, environment); StatusCode::NOT_FOUND }))
            .route("/pro/v1/computer-extension-attributes", get(move |h: HeaderMap| async move { context(&h, environment); Json(json!({"totalCount":1,"results":[{"id":"1","name":"Cycles","dataType":"INTEGER","enabled":true}]})) }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut c = config();
        c.profile = GATEWAY_PROFILE.into();
        c.origin = "https://us.api.jamfcloud.com".into();
        if environment {
            c.gateway_environment_id = Some(uuid::Uuid::parse_str(TENANT)?);
        } else {
            c.gateway_tenant_id = Some(uuid::Uuid::parse_str(TENANT)?);
        }
        c.attributes.insert(
            "1".into(),
            Attribute {
                label: "Cycles".into(),
                data_type: "INTEGER".into(),
                unit: "cycles".into(),
            },
        );
        c.validate()?;
        let mut client = Client::with_secret(c, "synthetic-secret".into())?;
        client.base = format!("{base}/pro");
        client.token_url = format!("{base}/auth/token");
        assert_eq!(client.inventory().await?.len(), 2);
        assert!(client.device(&client.config.id("1")?).await?.is_some());
        assert!(client.device(&client.config.id("2")?).await?.is_none());
        assert_eq!(
            client.attribute_definitions().await?[0]["coverage"],
            "Available"
        );
        assert_eq!(tokens.load(Ordering::SeqCst), 2);
        assert_eq!(details.load(Ordering::SeqCst), 2);
        server.abort();
        Ok(())
    }
    #[tokio::test]
    async fn transport_refreshes_once_and_does_not_follow_redirects() -> Result<()> {
        use axum::{
            http::StatusCode,
            response::IntoResponse,
            routing::{get, post},
            Json, Router,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let router = Router::new()
            .route(
                "/oauth/token",
                post(|| async { Json(json!({"access_token":"fixture","expires_in":300})) }),
            )
            .route(
                "/v4/computers-inventory/1",
                get(move || {
                    let seen = seen.clone();
                    async move {
                        if seen.fetch_add(1, Ordering::SeqCst) == 0 {
                            StatusCode::UNAUTHORIZED.into_response()
                        } else {
                            Json(computer("1")).into_response()
                        }
                    }
                }),
            )
            .route(
                "/v4/computers-inventory/2",
                get(|| async {
                    (
                        StatusCode::FOUND,
                        [("location", "http://127.0.0.1:1/secret")],
                    )
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = fixture_client(base);
        assert!(client.device(&client.config.id("1")?).await?.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 2);
        assert!(client.device(&client.config.id("2")?).await.is_err());
        server.abort();
        Ok(())
    }
    #[tokio::test]
    async fn attribute_definitions_are_paged_allowlisted_and_script_free() -> Result<()> {
        use axum::{
            extract::Query,
            routing::{get, post},
            Json, Router,
        };
        let router = Router::new()
            .route("/oauth/token", post(|| async { Json(json!({"access_token":"fixture","expires_in":300})) }))
            .route("/v1/computer-extension-attributes", get(|Query(q): Query<BTreeMap<String,String>>| async move {
                let page = q["page"].parse::<usize>().unwrap();
                let rows: Vec<Value> = if page == 0 {(1..=100).map(|id| json!({"id":id.to_string(),"dataType":"INTEGER","enabled":false,"scriptContents":"SECRET-SCRIPT"})).collect()}
                    else {vec![json!({"id":"101","dataType":"STRING","enabled":true,"scriptContents":"SECRET-SCRIPT"})]};
                Json(json!({"totalCount":101,"results":rows}))
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut client = fixture_client(base);
        for (id, kind) in [("1", "INTEGER"), ("101", "STRING"), ("999", "STRING")] {
            client.config.attributes.insert(
                id.into(),
                Attribute {
                    label: id.into(),
                    data_type: kind.into(),
                    unit: "".into(),
                },
            );
        }
        let definitions = client.attribute_definitions().await?;
        server.abort();
        assert_eq!(definitions.as_array().unwrap().len(), 3);
        assert_eq!(definitions[0]["coverage"], "Disabled");
        assert_eq!(definitions[1]["coverage"], "Available");
        assert_eq!(definitions[2]["coverage"], "Missing");
        assert!(!definitions.to_string().contains("SECRET-SCRIPT"));
        Ok(())
    }
    #[tokio::test]
    async fn transport_retries_transients_and_stops_on_denied_access() -> Result<()> {
        use axum::{
            http::StatusCode,
            response::IntoResponse,
            routing::{get, post},
            Json, Router,
        };
        use std::sync::atomic::{AtomicUsize, Ordering};
        let calls = Arc::new(AtomicUsize::new(0));
        let seen = calls.clone();
        let denied = Arc::new(AtomicUsize::new(0));
        let seen_denied = denied.clone();
        let router = Router::new()
            .route(
                "/oauth/token",
                post(|| async { Json(json!({"access_token":"fixture","expires_in":300})) }),
            )
            .route(
                "/v4/computers-inventory/1",
                get(move || {
                    let seen = seen.clone();
                    async move {
                        match seen.fetch_add(1, Ordering::SeqCst) {
                            0 => (StatusCode::SERVICE_UNAVAILABLE, [("retry-after", "0")])
                                .into_response(),
                            1 => (StatusCode::TOO_MANY_REQUESTS, [("retry-after", "0")])
                                .into_response(),
                            _ => Json(computer("1")).into_response(),
                        }
                    }
                }),
            )
            .route(
                "/v4/computers-inventory/2",
                get(move || {
                    let seen = seen_denied.clone();
                    async move {
                        seen.fetch_add(1, Ordering::SeqCst);
                        StatusCode::FORBIDDEN
                    }
                }),
            );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}", listener.local_addr()?);
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let client = fixture_client(base);
        assert!(client.device(&client.config.id("1")?).await?.is_some());
        assert_eq!(calls.load(Ordering::SeqCst), 3);
        let err = client
            .device(&client.config.id("2")?)
            .await
            .unwrap_err()
            .to_string();
        assert!(err.contains("403"));
        assert!(!err.contains("synthetic-secret"));
        assert_eq!(denied.load(Ordering::SeqCst), 1);
        server.abort();
        Ok(())
    }
}
