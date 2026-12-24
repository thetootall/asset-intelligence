//! Read-only Jira Cloud transport and the existing SVR record shape.
use anyhow::{bail, ensure, Context, Result};
use reqwest::{Client, Method};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, BTreeSet},
    time::Duration,
};

/// Remove only an unquoted trailing ORDER BY before adding updated-time bounds.
/// Numeric Jira dates are epoch milliseconds, independent of account time zone.
pub fn updated_range(jql: &str, start_ms: i64, end_ms: i64) -> Result<String> {
    ensure!(
        start_ms <= end_ms,
        "Jira coverage is ahead of the frozen run"
    );
    let bytes = jql.as_bytes();
    let mut quote = None;
    let mut escape = false;
    let mut end = jql.len();
    for (i, &byte) in bytes.iter().enumerate() {
        if escape {
            escape = false;
            continue;
        }
        if byte == b'\\' && quote.is_some() {
            escape = true;
            continue;
        }
        if let Some(q) = quote {
            if byte == q {
                quote = None;
            }
            continue;
        }
        if byte == b'\'' || byte == b'"' {
            quote = Some(byte);
            continue;
        }
        if bytes[i..]
            .get(..8)
            .is_some_and(|value| value.eq_ignore_ascii_case(b"order by"))
            && (i == 0 || bytes[i - 1].is_ascii_whitespace())
            && bytes.get(i + 8).is_none_or(u8::is_ascii_whitespace)
        {
            end = i;
            break;
        }
    }
    ensure!(quote.is_none(), "Unterminated Jira query string");
    Ok(format!(
        "({}) AND updated >= {} AND updated < {} ORDER BY updated ASC, key ASC",
        jql[..end].trim(),
        start_ms / 60000 * 60000,
        end_ms / 60000 * 60000
    ))
}

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Config {
    pub site: String,
    pub email: String,
    #[serde(default)]
    pub cloud_id: Option<String>,
    #[serde(default)]
    pub filter_id: Option<String>,
    #[serde(default)]
    pub jql: Option<String>,
    pub vault_name: String,
    pub secret_name: String,
    #[serde(default)]
    pub fields: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_calls: Option<crate::connector_calls::Calls>,
}
pub const FIELD_NAMES: &[(&str, &str)] = &[
    ("vendor", "Vendor Name"),
    ("business_unit", "Business Unit"),
    ("assessment", "Assessment Type"),
    ("application_owner", "Application Owner"),
];
fn safe_name(s: &str) -> bool {
    !s.is_empty() && s.len() <= 127 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}
impl Config {
    pub fn validate(&self) -> Result<()> {
        if let Some(calls) = &self.api_calls {
            crate::connector_calls::validate("jira", calls)?;
        }
        let u = reqwest::Url::parse(&self.site).context("Jira site must be an HTTPS origin")?;
        ensure!(
            u.scheme() == "https"
                && u.host_str().is_some_and(|h| h.ends_with(".atlassian.net"))
                && u.username().is_empty()
                && u.password().is_none()
                && u.port().is_none()
                && u.query().is_none()
                && u.fragment().is_none()
                && u.path() == "/",
            "Use the Jira Cloud HTTPS site origin only"
        );
        ensure!(
            self.email.contains('@')
                && self.email.len() <= 254
                && !self.email.contains(['\r', '\n', ':']),
            "A Jira API-token account email is required"
        );
        if let Some(id) = &self.cloud_id {
            uuid::Uuid::parse_str(id).context("Invalid Jira cloud ID")?;
        }
        ensure!(
            self.filter_id.is_some() != self.jql.is_some(),
            "Specify either a saved filter ID or JQL"
        );
        if let Some(id) = &self.filter_id {
            ensure!(
                !id.is_empty() && id.len() <= 20 && id.bytes().all(|c| c.is_ascii_digit()),
                "Filter ID must be numeric"
            );
        }
        if let Some(jql) = &self.jql {
            ensure!(
                !jql.trim().is_empty() && jql.len() <= 10000,
                "JQL must contain 1–10000 bytes"
            );
        }
        ensure!(
            safe_name(&self.vault_name)
                && self.vault_name.len() <= 24
                && safe_name(&self.secret_name),
            "Invalid Key Vault or secret name"
        );
        for (key, value) in &self.fields {
            ensure!(
                FIELD_NAMES.iter().any(|(k, _)| k == key)
                    && value
                        .strip_prefix("customfield_")
                        .is_some_and(|v| !v.is_empty() && v.bytes().all(|c| c.is_ascii_digit())),
                "Field overrides must map known roles to customfield_N IDs"
            );
        }
        Ok(())
    }
    fn base(&self) -> String {
        match &self.cloud_id {
            Some(id) => format!("https://api.atlassian.com/ex/jira/{id}/rest/api/3/"),
            None => format!("{}/rest/api/3/", self.site.trim_end_matches('/')),
        }
    }
}
fn client() -> Result<Client> {
    Ok(Client::builder()
        .timeout(Duration::from_secs(90))
        .redirect(reqwest::redirect::Policy::none())
        .build()?)
}
async fn json_body(mut response: reqwest::Response) -> Result<Value> {
    let mut bytes = Vec::new();
    while let Some(chunk) = response
        .chunk()
        .await
        .map_err(|_| anyhow::anyhow!("Remote response read failed"))?
    {
        ensure!(
            bytes.len() + chunk.len() <= 32 * 1024 * 1024,
            "Remote response exceeded 32 MiB limit"
        );
        bytes.extend_from_slice(&chunk);
    }
    serde_json::from_slice(&bytes)
        .map_err(|_| anyhow::anyhow!("Remote response was not valid JSON"))
}
async fn credential(config: &Config) -> Result<(String, String)> {
    if std::env::var("SAM_JIRA_TEST_URL").is_ok() {
        ensure!(
            std::env::var("APP_ENV").as_deref() == Ok("development"),
            "Jira test transport requires development mode"
        );
        return Ok(("synthetic-test-token".into(), "test-version".into()));
    }
    vault_credential(&config.vault_name, &config.secret_name).await
}
/// Shared workload-identity secret-reference resolver; never returned by Web/MCP.
pub(crate) async fn vault_credential(
    vault_name: &str,
    secret_name: &str,
) -> Result<(String, String)> {
    let tenant = uuid::Uuid::parse_str(&std::env::var("AZURE_TENANT_ID")?)?;
    let id = uuid::Uuid::parse_str(&std::env::var("AZURE_CLIENT_ID")?)?;
    let assertion = tokio::fs::read_to_string(std::env::var("AZURE_FEDERATED_TOKEN_FILE")?)
        .await
        .context("Workload assertion unavailable")?;
    let client = client()?;
    let response = client
        .post(format!(
            "https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"
        ))
        .form(&[
            ("client_id", id.to_string()),
            ("scope", "https://vault.azure.net/.default".into()),
            ("grant_type", "client_credentials".into()),
            (
                "client_assertion_type",
                "urn:ietf:params:oauth:client-assertion-type:jwt-bearer".into(),
            ),
            ("client_assertion", assertion.trim().into()),
        ])
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Key Vault workload token exchange transport failed"))?;
    ensure!(
        response.status().is_success(),
        "Key Vault workload token exchange returned HTTP {}",
        response.status().as_u16()
    );
    let token = json_body(response).await?;
    let bearer = token["access_token"]
        .as_str()
        .context("Key Vault token exchange returned no token")?;
    let response = client
        .get(format!(
            "https://{}.vault.azure.net/secrets/{}?api-version=7.4",
            vault_name, secret_name
        ))
        .bearer_auth(bearer)
        .send()
        .await
        .map_err(|_| anyhow::anyhow!("Key Vault transport failed"))?;
    ensure!(response.status().is_success(),"Key Vault secret read returned HTTP {}; verify secret-scoped collector RBAC and secret availability",response.status().as_u16());
    let secret = json_body(response).await?;
    let value = secret["value"]
        .as_str()
        .filter(|s| !s.trim().is_empty())
        .context("Collector credential secret is empty")?
        .to_string();
    let version = secret["id"]
        .as_str()
        .and_then(|s| s.rsplit('/').next())
        .filter(|s| safe_name(s))
        .context("Key Vault did not return a secret version")?
        .to_string();
    Ok((value, version))
}
pub struct Jira {
    client: Client,
    base: String,
    email: String,
    token: String,
    forms_base: tokio::sync::OnceCell<String>,
    pub secret_version: String,
    calls: crate::connector_calls::Calls,
}
impl Jira {
    pub async fn new(config: &Config) -> Result<Self> {
        config.validate()?;
        let (token, secret_version) = credential(config).await?;
        let base = std::env::var("SAM_JIRA_TEST_URL").unwrap_or_else(|_| config.base());
        Ok(Self {
            client: client()?,
            base,
            email: config.email.clone(),
            token,
            forms_base: tokio::sync::OnceCell::new(),
            secret_version,
            calls: config
                .api_calls
                .clone()
                .unwrap_or_else(|| crate::connector_calls::defaults("jira")),
        })
    }
    pub async fn request(
        &self,
        method: Method,
        path: &str,
        body: Option<&Value>,
        missing: bool,
    ) -> Result<Option<Value>> {
        ensure!(
            !path.starts_with('/') && !path.contains("://") && !path.contains(".."),
            "Invalid Jira API path"
        );
        self.request_at(&self.base, method, path, body, missing)
            .await
    }
    // Only internal, validated Jira/Forms origins reach this method; callers cannot supply URLs.
    async fn request_at(
        &self,
        base: &str,
        method: Method,
        path: &str,
        body: Option<&Value>,
        missing: bool,
    ) -> Result<Option<Value>> {
        let provider = if base == self.base {
            "jira"
        } else {
            "jira_forms"
        };
        let recipe = crate::connector_calls::resolve_url(
            &self.calls,
            provider,
            method.as_str(),
            path,
            body,
        )?;
        let path = recipe.relative_url();
        let method = recipe.method;
        let body = recipe.body.as_ref();
        for attempt in 0..5u32 {
            let mut request = self
                .client
                .request(method.clone(), format!("{base}{path}"))
                .basic_auth(&self.email, Some(&self.token))
                .header("Accept", "application/json");
            if let Some(value) = body {
                request = request.json(value);
            }
            let response = request.send().await.map_err(|_| {
                anyhow::anyhow!("Jira transport failed; accepted evidence retained")
            })?;
            let status = response.status().as_u16();
            if missing && status == 404 {
                return Ok(None);
            }
            if (status == 429 || status >= 500) && attempt < 4 {
                let delay = response
                    .headers()
                    .get("retry-after")
                    .and_then(|h| h.to_str().ok())
                    .and_then(|s| s.parse::<u64>().ok())
                    .unwrap_or(2u64.pow(attempt + 1));
                ensure!(
                    delay <= 60,
                    "Jira requested a retry delay longer than 60 seconds; retry the run later"
                );
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }
            ensure!((200..300).contains(&status),"Jira HTTP {status} at {}; verify token, scopes, project permissions and filter access. Accepted evidence retained",path.split('?').next().unwrap_or("request"));
            return Ok(Some(json_body(response).await?));
        }
        bail!("Jira retry limit reached")
    }
    pub async fn guest_forms(
        &self,
        config: &Config,
        key: &str,
        form: Option<&str>,
    ) -> Result<Value> {
        ensure!(
            key.strip_prefix("SDHC-")
                .is_some_and(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit())),
            "Invalid SDHC key"
        );
        let base = self
            .forms_base
            .get_or_try_init(|| async {
                let cloud = match &config.cloud_id {
                    Some(id) => id.clone(),
                    None => {
                        let discovery = crate::connector_calls::resolve_url(
                            &self.calls,
                            "jira_site",
                            "GET",
                            "_edge/tenant_info",
                            None,
                        )?;
                        let response = self
                            .client
                            .request(
                                discovery.method.clone(),
                                format!(
                                    "{}/{}",
                                    config.site.trim_end_matches('/'),
                                    discovery.relative_url()
                                ),
                            )
                            .send()
                            .await
                            .map_err(|_| anyhow::anyhow!("Jira cloud discovery failed"))?;
                        ensure!(
                            response.status().is_success(),
                            "Jira cloud discovery failed"
                        );
                        json_body(response).await?["cloudId"]
                            .as_str()
                            .context("Jira cloud ID missing")?
                            .to_owned()
                    }
                };
                uuid::Uuid::parse_str(&cloud).context("Invalid Jira cloud ID")?;
                let base = std::env::var("SAM_JIRA_TEST_URL")
                    .map(|u| format!("{u}forms/"))
                    .unwrap_or_else(|_| {
                        format!("https://api.atlassian.com/jira/forms/cloud/{cloud}/")
                    });
                Ok::<_, anyhow::Error>(base)
            })
            .await?;
        let path = match form {
            Some(id) => {
                uuid::Uuid::parse_str(id).context("Invalid form ID")?;
                format!("issue/{key}/form/{id}/format/answers")
            }
            None => format!("issue/{key}/form"),
        };
        self.request_at(base, Method::GET, &path, None, false)
            .await?
            .context("Guest forms response missing")
    }
    pub async fn scope(&self, config: &Config) -> Result<(String, BTreeMap<String, String>)> {
        let me = self
            .request(Method::GET, "myself", None, false)
            .await?
            .unwrap();
        ensure!(
            me["accountId"].as_str().is_some_and(|s| !s.is_empty()) && me["active"] != false,
            "Jira account is missing or inactive"
        );
        if let Some(mail) = me["emailAddress"].as_str() {
            ensure!(
                mail.eq_ignore_ascii_case(&config.email),
                "Jira authenticated account differs from configured email"
            );
        }
        let jql = if let Some(id) = &config.filter_id {
            let f = self
                .request(Method::GET, &format!("filter/{id}"), None, false)
                .await?
                .unwrap();
            f["jql"]
                .as_str()
                .filter(|s| !s.trim().is_empty())
                .context("Saved filter contains no JQL")?
                .to_string()
        } else {
            config.jql.clone().unwrap()
        };
        let fields = self
            .request(Method::GET, "field", None, false)
            .await?
            .unwrap();
        let fields = fields.as_array().context("Jira field catalog malformed")?;
        let mut mapping = BTreeMap::new();
        for (role, name) in FIELD_NAMES {
            let candidates: Vec<&Value> = fields
                .iter()
                .filter(|v| match config.fields.get(*role) {
                    Some(id) => v["id"] == *id,
                    None => v["name"]
                        .as_str()
                        .is_some_and(|s| s.eq_ignore_ascii_case(name)),
                })
                .collect();
            ensure!(
                candidates.len() == 1,
                "Jira field '{name}' is missing or ambiguous; configure its custom-field ID"
            );
            let id = candidates[0]["id"]
                .as_str()
                .context("Jira field ID missing")?;
            ensure!(
                id.starts_with("customfield_") && id[12..].bytes().all(|c| c.is_ascii_digit()),
                "Unexpected Jira custom field ID"
            );
            mapping.insert(role.to_string(), id.to_string());
        }
        Ok((jql, mapping))
    }
    pub async fn identities(&self, jql: &str, next: Option<&str>) -> Result<Value> {
        let mut body = json!({"jql":jql,"maxResults":100,"fields":["updated"]});
        if let Some(next) = next {
            body["nextPageToken"] = json!(next);
        }
        self.request(Method::POST, "search/jql", Some(&body), false)
            .await?
            .context("Jira identity search missing")
    }

    pub async fn page(
        &self,
        jql: &str,
        fields: &BTreeMap<String, String>,
        next: Option<&str>,
        limit: u32,
    ) -> Result<Value> {
        let mut selected = vec![
            "summary",
            "status",
            "issuetype",
            "project",
            "reporter",
            "assignee",
            "creator",
            "created",
            "updated",
            "resolutiondate",
            "duedate",
            "priority",
            "resolution",
            "labels",
            "description",
        ]
        .into_iter()
        .map(str::to_owned)
        .collect::<Vec<_>>();
        selected.extend(fields.values().cloned());
        let mut body = json!({"jql":jql,"maxResults":limit,"fields":selected});
        if let Some(next) = next {
            body["nextPageToken"] = json!(next);
        }
        Ok(self
            .request(Method::POST, "search/jql", Some(&body), false)
            .await?
            .unwrap())
    }
    pub async fn issue(&self, id: &str) -> Result<Option<Value>> {
        ensure!(
            !id.is_empty()
                && id.len() < 100
                && id.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-'),
            "Invalid retained Jira identity"
        );
        self.request(
            Method::GET,
            &format!("issue/{id}?fields=id,key"),
            None,
            true,
        )
        .await
    }
}
pub fn scalar(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(scalar)
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("; "),
        Value::Object(_) => ["displayName", "value", "name", "text"]
            .iter()
            .find_map(|k| v[*k].as_str())
            .unwrap_or("")
            .into(),
        Value::Number(n) => n.to_string(),
        _ => String::new(),
    }
}
fn text(v: &Value, k: &str) -> String {
    scalar(&v[k])
}
pub fn shape(raw: &Value, config: &Config, fields: &BTreeMap<String, String>) -> Result<Value> {
    let id = raw["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 30 && s.bytes().all(|c| c.is_ascii_digit()))
        .context("Jira issue ID missing or invalid")?;
    let key = raw["key"]
        .as_str()
        .filter(|s| {
            !s.is_empty()
                && s.len() <= 100
                && s.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
        .context("Jira issue key missing or invalid")?;
    let f = raw["fields"]
        .as_object()
        .context("Jira issue fields missing")?;
    ensure!(
        f.contains_key("summary") && f.contains_key("updated") && f.contains_key("status"),
        "Jira issue required fields missing"
    );
    for field in fields.values() {
        ensure!(
            f.contains_key(field),
            "Mapped Jira field omitted from issue; verify field visibility before collecting"
        );
    }
    let f = &raw["fields"];
    ensure!(
        f["summary"].is_string() && f["status"]["name"].as_str().is_some_and(|s| !s.is_empty()),
        "Jira summary/status is malformed"
    );
    chrono::DateTime::parse_from_rfc3339(
        f["updated"]
            .as_str()
            .context("Jira updated timestamp missing")?,
    )
    .or_else(|_| {
        chrono::DateTime::parse_from_str(
            f["updated"].as_str().unwrap_or(""),
            "%Y-%m-%dT%H:%M:%S%.f%z",
        )
    })
    .context("Invalid Jira updated timestamp")?;
    let summary = text(f, "summary");
    let mut vendor = text(f, &fields["vendor"]);
    if vendor.trim().is_empty() {
        vendor = summary
            .strip_prefix("SVR -")
            .unwrap_or(&summary)
            .trim()
            .into();
    }
    let assessment = text(f, &fields["assessment"]);
    let reporter = text(f, "reporter");
    let application_owner = text(f, &fields["application_owner"]);
    let assessment_key = assessment
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase();
    let (owner, owner_source, owner_rule) = match assessment_key.as_str() {
        "new review" => (reporter.as_str(), "Reporter", "New Review -> Reporter"),
        "annual reassessment" | "annual reinstatement" => (
            application_owner.as_str(),
            "Application Owner",
            "Annual Reinstatement/Reassessment -> Application Owner",
        ),
        _ => (
            "",
            "Unmapped",
            "No owner rule configured for this assessment type",
        ),
    };
    let normalized = vendor
        .to_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    Ok(
        json!({"SvrRequestKey":key,"IssueId":id,"DisplayName":summary,"Summary":summary,"IssueType":f["issuetype"]["name"],"ProjectKey":f["project"]["key"],"ProjectName":f["project"]["name"],"OfficialApplicationName":vendor,"NormalizedApplicationName":normalized,"VendorName":vendor,"BusinessUnit":text(f,&fields["business_unit"]),"AssessmentType":assessment,"ApplicationOwner":application_owner,"Reporter":reporter,"ReporterId":f["reporter"]["accountId"],"Assignee":text(f,"assignee"),"AssigneeId":f["assignee"]["accountId"],"Creator":text(f,"creator"),"CreatorId":f["creator"]["accountId"],"Owner":owner,"OwnerSource":owner_source,"OwnerRule":owner_rule,"CreatedDate":f["created"],"UpdatedDate":f["updated"],"ResolvedDate":f["resolutiondate"],"DueDate":f["duedate"],"Priority":text(f,"priority"),"Resolution":text(f,"resolution"),"Labels":text(f,"labels"),"Description":f["description"],"Status":text(f,"status"),"SourceFields":f,"JiraIssueUrl":format!("{}/browse/{key}",config.site.trim_end_matches('/')),"InFilter":true,"ScopeStatus":"InFilter","SourceSystem":"Jira Cloud API"}),
    )
}
pub fn validate(v: &Value) -> Result<()> {
    ensure!(
        v["SvrRequestKey"].as_str().is_some_and(|s| !s.is_empty()),
        "SVR key missing"
    );
    ensure!(
        v["InFilter"].is_boolean()
            && ["InFilter", "OutsideFilter", "MissingOrInaccessible"]
                .contains(&v["ScopeStatus"].as_str().unwrap_or("")),
        "SVR scope evidence missing"
    );
    Ok(())
}
/// Candidate evidence only. Never writes portfolio relationships or owner decisions.
pub async fn enrich(pool: &sqlx::PgPool, records: &mut BTreeMap<String, Value>) -> Result<Value> {
    use sqlx::Row;
    let generations=sqlx::query(&crate::tenants::sql("SELECT id,imported_at::text AS generation FROM source_documents WHERE id IN ('enterprise','users') AND metadata->>'collection_status'='Complete'")).fetch_all(pool).await?;
    let manifest: serde_json::Map<String, Value> = generations
        .iter()
        .map(|r| {
            (
                r.get::<String, _>("id"),
                json!(r.get::<String, _>("generation")),
            )
        })
        .collect();
    let rows=sqlx::query(&crate::tenants::sql("SELECT source_id,data FROM source_entity_current WHERE (source_id='enterprise' AND collection='Resources') OR (source_id='users' AND collection='Users') ORDER BY source_id,object_id")).fetch_all(pool).await?;
    let normalize = |s: &str| {
        s.to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
    };
    let mut apps: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut users: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    for row in rows {
        let source: String = row.get("source_id");
        if !manifest.contains_key(&source) {
            continue;
        }
        let data: Value = row.get("data");
        let name = normalize(data["DisplayName"].as_str().unwrap_or(""));
        if name.is_empty() {
            continue;
        }
        if source == "enterprise" {
            if let Some(id) = data["ServicePrincipalId"].as_str() {
                apps.entry(name).or_default().push(json!({"ServicePrincipalId":id,"AppId":data["AppId"],"DisplayName":data["DisplayName"],"EvidenceUrl":format!("/service/sources?source=enterprise&collection=Resources&field=ServicePrincipalId&value={id}")}));
            }
        } else if let Some(id) = data["Id"].as_str() {
            users.entry(name).or_default().push(json!({"Id":id,"DisplayName":data["DisplayName"],"UserPrincipalName":data["UserPrincipalName"],"EvidenceUrl":format!("/service/sources?source=users&collection=Users&field=Id&value={id}")}));
        }
    }
    for row in records.values_mut() {
        let app = apps
            .get(&normalize(
                row["OfficialApplicationName"].as_str().unwrap_or(""),
            ))
            .cloned()
            .unwrap_or_default();
        let owners = users
            .get(&normalize(row["Owner"].as_str().unwrap_or("")))
            .cloned()
            .unwrap_or_default();
        let status = |available: bool, n: usize| {
            if !available {
                "EvidenceUnavailable"
            } else if n == 0 {
                "Unmatched"
            } else if n == 1 {
                "Candidate"
            } else {
                "Ambiguous"
            }
        };
        row["ApplicationMatchStatus"] =
            json!(status(manifest.contains_key("enterprise"), app.len()));
        row["ApplicationCandidates"] = json!(app);
        row["OwnerMatchStatus"] = json!(status(manifest.contains_key("users"), owners.len()));
        row["OwnerCandidates"] = json!(owners);
        row["CandidateMatchMethod"] =
            json!("Exact normalized display name; not an approved portfolio relationship");
    }
    Ok(Value::Object(manifest))
}
pub fn reconcile(
    saved: &BTreeMap<String, Value>,
    current: Vec<Value>,
) -> Result<BTreeMap<String, Value>> {
    let mut result = BTreeMap::new();
    let mut ids = BTreeSet::new();
    let mut old_ids = BTreeMap::new();
    for (key, row) in saved {
        if let Some(id) = row["IssueId"].as_str().filter(|s| !s.is_empty()) {
            ensure!(
                old_ids.insert(id, key).is_none(),
                "Existing SVR issue ID is ambiguous; repair duplicates before collection"
            );
        }
    }
    for row in current {
        let key = row["SvrRequestKey"]
            .as_str()
            .context("Shaped SVR key missing")?
            .to_ascii_lowercase();
        let id = row["IssueId"].as_str().context("Shaped SVR ID missing")?;
        ensure!(
            ids.insert(id.to_string()),
            "Duplicate Jira issue across search pages; retry a fresh scan"
        );
        if let Some(old) = saved.get(&key) {
            ensure!(
                old["IssueId"]
                    .as_str()
                    .is_none_or(|s| s.is_empty() || s == id),
                "SVR key maps to a different immutable issue ID"
            );
        }
        ensure!(result.insert(key, row).is_none(), "Duplicate Jira key");
    }
    for (key, row) in saved {
        if result.contains_key(key) {
            continue;
        }
        if row["IssueId"].as_str().is_some_and(|s| ids.contains(s)) {
            continue;
        }
        result.insert(key.clone(), row.clone());
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    #[test]
    fn incremental_jql_preserves_quoted_order_words_and_uses_absolute_boundaries() {
        let query = super::updated_range(
            "project = ITSEC AND summary ~ \"order by name\" ORDER BY key DESC",
            120001,
            240999,
        )
        .unwrap();
        assert_eq!(query,"(project = ITSEC AND summary ~ \"order by name\") AND updated >= 120000 AND updated < 240000 ORDER BY updated ASC, key ASC");
        assert!(super::updated_range("project = ITSEC", 240000, 120000).is_err());
    }

    use super::*;
    fn config() -> Config {
        serde_json::from_value(json!({"site":"https://fixture.atlassian.net","email":"fixture@example.invalid","filter_id":"123","vault_name":"fixture-vault","secret_name":"software-asset-manager-jira-svr-token"})).unwrap()
    }
    fn fields() -> BTreeMap<String, String> {
        FIELD_NAMES
            .iter()
            .enumerate()
            .map(|(i, (key, _))| (key.to_string(), format!("customfield_{}", i + 1)))
            .collect()
    }
    fn issue() -> Value {
        json!({"id":"100","key":"SVR-1","fields":{"summary":"SVR - Test App","updated":"2026-10-13T12:00:00.000+0000","status":{"name":"Done"},"customfield_1":"A&B, Inc.","customfield_2":{"value":"Datasite"},"customfield_3":{"value":"New Review"},"customfield_4":{"displayName":"Application owner"},"reporter":{"displayName":"Reporter","accountId":"user-1"}}})
    }
    #[test]
    fn restrict_origins_and_config_to_nonsecret_fields() {
        let c = config();
        c.validate().unwrap();
        for bad in [
            "http://fixture.atlassian.net",
            "https://fixture.atlassian.net.evil.invalid",
            "https://u:p@fixture.atlassian.net",
            "https://fixture.atlassian.net/path",
            "https://fixture.atlassian.net?token=x",
        ] {
            let mut c = c.clone();
            c.site = bad.into();
            assert!(c.validate().is_err());
        }
        let mut c = c.clone();
        c.jql = Some("project=SVR".into());
        assert!(c.validate().is_err());
        let mut v = json!(config());
        v["token"] = json!("forbidden");
        assert!(serde_json::from_value::<Config>(v).is_err());
    }
    #[test]
    fn shape_preserves_csv_owner_rules_and_normalization() {
        let mut raw = issue();
        let s = shape(&raw, &config(), &fields()).unwrap();
        assert_eq!(s["NormalizedApplicationName"], "a b inc");
        assert_eq!(s["Owner"], "Reporter");
        assert_eq!(s["BusinessUnit"], "Datasite");
        assert_eq!(s["SourceFields"], raw["fields"]);
        raw["fields"]["customfield_3"] = json!(" Annual   Reassessment ");
        assert_eq!(
            shape(&raw, &config(), &fields()).unwrap()["Owner"],
            "Application owner"
        );
        raw["fields"]["customfield_3"] = json!("Unknown");
        assert_eq!(
            shape(&raw, &config(), &fields()).unwrap()["OwnerSource"],
            "Unmapped"
        );
        raw["fields"]
            .as_object_mut()
            .unwrap()
            .remove("customfield_1");
        assert!(shape(&raw, &config(), &fields()).is_err());
    }
    #[test]
    fn reconcile_existing_lowercase_keys_renames_and_ambiguity() {
        let row = shape(&issue(), &config(), &fields()).unwrap();
        let saved = BTreeMap::from([("svr-1".into(), row.clone())]);
        assert_eq!(reconcile(&saved, vec![row.clone()]).unwrap().len(), 1);
        let mut renamed = row.clone();
        renamed["SvrRequestKey"] = json!("SVR-2");
        let result = reconcile(&saved, vec![renamed]).unwrap();
        assert!(!result.contains_key("svr-1"));
        assert!(result.contains_key("svr-2"));
        assert_eq!(reconcile(&saved, vec![]).unwrap(), saved);
        assert!(reconcile(&saved, vec![row.clone(), row.clone()]).is_err());
        let mut conflict = row;
        conflict["IssueId"] = json!("999");
        assert!(reconcile(&saved, vec![conflict]).is_err());
    }
}
