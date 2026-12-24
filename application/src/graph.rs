//! Direct HTTPS Graph transport. Only the collector Job receives federated credentials.
use anyhow::{ensure, Context, Result};
use reqwest::Client;
use serde_json::Value;
use std::{
    collections::HashSet,
    time::{Duration, Instant},
};

#[derive(Debug)]
pub struct GraphStatus(pub u16);
impl std::fmt::Display for GraphStatus {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Graph returned HTTP {}; accepted evidence and checkpoint were retained",
            self.0
        )
    }
}
impl std::error::Error for GraphStatus {}

/// Only the documented result-size rejection permits a smaller hunting window.
/// Keep GraphStatus in the error chain for existing transport/status consumers.
#[derive(Debug)]
pub struct HuntingResultLimit;
impl std::fmt::Display for HuntingResultLimit {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Defender hunting result size limit exceeded")
    }
}

fn hunting_error(status: u16, body: &Value, request_id: Option<&str>) -> anyhow::Error {
    let error = anyhow::Error::new(GraphStatus(status));
    if status == 400
        && body["error"]["message"].as_str().is_some_and(|message| {
            message.starts_with("Query execution has exceeded the allowed result size.")
        })
    {
        return error.context(HuntingResultLimit);
    }
    // Do not persist upstream messages: they may quote queries or source data.
    let code = body["error"]["code"]
        .as_str()
        .filter(|code| {
            code.len() <= 80
                && !code.is_empty()
                && code.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_')
        })
        .unwrap_or("unclassified");
    let request_id = request_id
        .and_then(|id| uuid::Uuid::parse_str(id).ok())
        .map(|id| id.to_string())
        .unwrap_or_else(|| "unavailable".into());
    error.context(format!(
        "Defender hunting failed (code={code}, request_id={request_id})"
    ))
}

#[derive(Clone)]
pub struct Graph {
    client: Client,
    token: String,
    expires: Instant,
    base: String,
    auth: crate::collector_auth::TokenCache,
    calls: Option<crate::connector_calls::Calls>,
    pub(crate) graph_relationships:
        Option<Vec<crate::collection_enrichment::relationships::Recipe>>,
    pub(crate) registration_relationships:
        Option<Vec<crate::collection_enrichment::relationships::Recipe>>,
    api_provider: &'static str,
}
impl Graph {
    pub fn new() -> Result<Self> {
        let base = match std::env::var("SAM_GRAPH_TEST_URL") {
            Ok(url) => {
                ensure!(
                    std::env::var("APP_ENV").as_deref() == Ok("development"),
                    "Graph test transport requires development mode"
                );
                url
            }
            Err(_) => "https://graph.microsoft.com/v1.0/".into(),
        };
        Ok(Self {
            client: Client::builder()
                .timeout(Duration::from_secs(90))
                .redirect(reqwest::redirect::Policy::none())
                .build()?,
            token: String::new(),
            expires: Instant::now(),
            base,
            auth: Default::default(),
            calls: None,
            graph_relationships: None,
            registration_relationships: None,
            api_provider: "graph",
        })
    }
    #[cfg(test)]
    pub(crate) fn fixture(base: String) -> Result<Self> {
        ensure!(
            base.starts_with("http://127.0.0.1:"),
            "Loopback fixture required"
        );
        Ok(Self {
            client: Client::new(),
            token: String::new(),
            expires: Instant::now(),
            base,
            auth: Default::default(),
            calls: None,
            graph_relationships: None,
            registration_relationships: None,
            api_provider: "graph",
        })
    }
    fn url(&self, url: &str) -> Result<String> {
        let url = if url.starts_with("http") {
            url.to_owned()
        } else {
            format!("{}{}", self.base, url)
        };
        ensure!(
            url.starts_with(&self.base),
            "Graph continuation URL is outside the configured Graph v1.0 origin"
        );
        Ok(url)
    }
    pub fn bind_calls(&mut self, source: &str, profile: &Value) -> Result<()> {
        self.graph_relationships = profile
            .get("graph_relationships")
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        if let Some(recipes) = &self.graph_relationships {
            crate::collection_enrichment::relationships::validate(source, recipes)?;
        }
        self.registration_relationships = profile
            .get("registration_relationships")
            .filter(|v| !v.is_null())
            .cloned()
            .map(serde_json::from_value)
            .transpose()?;
        if let Some(recipes) = &self.registration_relationships {
            ensure!(
                source == "enterprise",
                "Registration relationships belong to enterprise"
            );
            crate::collection_enrichment::relationships::validate(
                "application_registrations",
                recipes,
            )?;
        }
        self.calls = profile
            .get("api_calls")
            .filter(|v| !v.is_null())
            .map(|v| {
                let mut calls = v.clone();
                crate::connector_calls::restore_service_principal_inventory(source, &mut calls);
                serde_json::from_value(calls)
            })
            .transpose()?;
        if self.calls.is_none() {
            // Historical jobs did not record request recipes. Use the versioned compatibility
            // catalog, never current saved settings, and leave their durable JSON untouched.
            self.calls = Some(crate::connector_calls::defaults(source));
        }
        if let Some(calls) = &self.calls {
            crate::connector_calls::validate(source, calls)?;
        }
        Ok(())
    }
    pub(crate) fn has_directory_change_audit(&self, source: &str) -> bool {
        self.calls
            .as_ref()
            .is_some_and(|calls| calls.contains_key(&format!("{source}.directory_audit")))
    }
    fn provider(&self) -> &'static str {
        self.api_provider
    }
    fn recipe(
        &self,
        method: &str,
        path: &str,
        body: Option<&Value>,
    ) -> Result<Option<crate::connector_calls::Request>> {
        let Some(calls) = &self.calls else {
            return Ok(None);
        };
        // Continuations come only from the upstream or a durable cursor. Their full URL is
        // checked against this client's origin; changing query parameters invalidates tokens.
        if path.starts_with("http") {
            self.url(path)?;
            return Ok(None);
        }
        let parsed = reqwest::Url::parse(&self.url(path)?)?;
        if method == "GET"
            && parsed.query_pairs().any(|(key, _)| {
                key.eq_ignore_ascii_case("$skiptoken") || key.eq_ignore_ascii_case("$deltatoken")
            })
        {
            return Ok(None);
        }
        Ok(Some(crate::connector_calls::resolve_url(
            calls,
            self.provider(),
            method,
            path,
            body,
        )?))
    }
    pub async fn authenticate(&mut self) -> Result<()> {
        self.authenticate_scope(if self.base == "https://api.security.microsoft.com/api/" {
            "https://api.securitycenter.microsoft.com/.default"
        } else {
            "https://graph.microsoft.com/.default"
        })
        .await
    }
    pub async fn exchange_token(&self) -> Result<String> {
        let mut exchange = self.clone();
        exchange.token.clear();
        exchange.expires = Instant::now();
        exchange
            .authenticate_scope("https://outlook.office365.com/.default")
            .await?;
        Ok(exchange.token)
    }
    pub fn exchange_command(&self) -> Result<Value> {
        let defaults = crate::connector_calls::defaults("exchange_soa");
        let calls = self.calls.as_ref().unwrap_or(&defaults);
        let request = crate::connector_calls::resolve_url(
            calls,
            "exchange",
            "COMMAND",
            "Get-Mailbox",
            Some(&serde_json::json!({"ResultSize":"Unlimited"})),
        )?;
        Ok(serde_json::json!({"command":request.path,"parameters":request.body}))
    }
    async fn authenticate_scope(&mut self, scope: &str) -> Result<()> {
        if ![
            "https://graph.microsoft.com/v1.0/",
            "https://graph.microsoft.com/beta/",
            "https://api.security.microsoft.com/api/",
        ]
        .contains(&self.base.as_str())
        {
            return Ok(());
        }
        let tenant = crate::delta::tenant()?;
        let client_id = match crate::tenants::current() {
            Some(t) => t.client,
            None => std::env::var("AZURE_CLIENT_ID")?,
        };
        uuid::Uuid::parse_str(&client_id).context("Invalid workload client ID")?;
        let assertion_file = std::env::var("AZURE_FEDERATED_TOKEN_FILE")?;
        let endpoint = format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token");
        let token = self
            .auth
            .acquire(
                &self.client,
                (tenant, client_id, scope.to_owned()),
                &endpoint,
                || async { Ok(tokio::fs::read_to_string(&assertion_file).await?) },
            )
            .await?;
        self.token = token.value;
        self.expires = token.expires;
        Ok(())
    }
    pub fn defender_device_client(&self) -> Self {
        let mut client = self.clone();
        client.api_provider = "defender";
        if client.base == "https://graph.microsoft.com/v1.0/" {
            client.base = "https://api.security.microsoft.com/api/".into();
            client.token.clear();
            client.expires = Instant::now();
        } else if client.base.starts_with("http://") {
            // Development fixtures must distinguish Graph from Defender routes.
            // Graph::new only accepts a custom base in development mode.
            if let Some(origin) = client.base.strip_suffix("/v1.0/") {
                client.base = format!("{origin}/api/");
            }
        }
        client
    }
    pub fn discovery_client(&self) -> Self {
        let mut client = self.clone();
        client.api_provider = "graph_beta";
        if client.base == "https://graph.microsoft.com/v1.0/" {
            client.base = "https://graph.microsoft.com/beta/".into();
        }
        client
    }
    pub async fn hunt(&mut self, query: &str, timespan: &str) -> Result<Value> {
        self.hunt_with_timeout(query, timespan, Duration::from_secs(240))
            .await
    }
    async fn hunt_with_timeout(
        &mut self,
        query: &str,
        timespan: &str,
        timeout: Duration,
    ) -> Result<Value> {
        let original_body = serde_json::json!({"Query":query,"Timespan":timespan});
        let recipe = self.recipe("POST", "security/runHuntingQuery", Some(&original_body))?;
        let url = self.url(
            &recipe
                .as_ref()
                .map(|r| r.relative_url())
                .unwrap_or_else(|| "security/runHuntingQuery".into()),
        )?;
        let body = recipe
            .as_ref()
            .and_then(|r| r.body.as_ref())
            .unwrap_or(&original_body);
        let mut refreshed = false;
        for attempt in 0..6 {
            self.authenticate().await?;
            let response = self
                .client
                .post(&url)
                .timeout(timeout)
                .bearer_auth(&self.token)
                .json(body)
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) => {
                    if (error.is_timeout() || error.is_connect()) && attempt < 5 {
                        eprintln!(
                            "Endpoint hunting transport interrupted; retry {}/5",
                            attempt + 1
                        );
                        tokio::time::sleep(report_retry_delay(None, attempt)).await;
                        continue;
                    }
                    return Err(error.without_url()).context(
                        "Endpoint hunting transport failed; accepted evidence and checkpoint retained",
                    );
                }
            };
            crate::collector_watchdog::progress();
            let status = response.status();
            if status.as_u16() == 401 && !refreshed {
                refreshed = true;
                self.auth.invalidate(&self.token).await;
                self.expires = Instant::now();
                continue;
            }
            if (matches!(status.as_u16(), 408 | 429) || status.is_server_error()) && attempt < 5 {
                let delay = report_retry_delay(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                    attempt,
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            if !status.is_success() {
                let request_id = response
                    .headers()
                    .get("request-id")
                    .and_then(|value| value.to_str().ok())
                    .map(str::to_owned);
                let body = response.json::<Value>().await.unwrap_or(Value::Null);
                return Err(hunting_error(status.as_u16(), &body, request_id.as_deref()));
            }
            let body: Value = match response.json().await {
                Ok(body) => body,
                Err(error) => {
                    if error.is_timeout() && attempt < 5 {
                        eprintln!(
                            "Endpoint hunting response timed out; retry {}/5",
                            attempt + 1
                        );
                        tokio::time::sleep(report_retry_delay(None, attempt)).await;
                        continue;
                    }
                    return Err(error.without_url()).context(
                        "Endpoint hunting response failed; accepted evidence and checkpoint retained",
                    );
                }
            };
            ensure!(
                body.get("error").is_none(),
                "Defender returned a partial/error response"
            );
            return Ok(body);
        }
        anyhow::bail!("Defender retry limit exhausted")
    }
    pub async fn get(&mut self, url: &str) -> Result<Value> {
        let recipe = self.recipe("GET", url, None)?;
        let url = self.url(
            &recipe
                .as_ref()
                .map(|r| r.relative_url())
                .unwrap_or_else(|| url.to_owned()),
        )?;
        for attempt in 0..6 {
            self.authenticate().await?;
            let response = self
                .client
                .get(&url)
                .header("Prefer", "include-unknown-enum-members")
                .bearer_auth(&self.token)
                .send()
                .await;
            let response = match response {
                Ok(response) => response,
                Err(error) if (error.is_timeout() || error.is_connect()) && attempt < 5 => {
                    tokio::time::sleep(Duration::from_secs(2u64.pow(attempt + 1))).await;
                    continue;
                }
                Err(error) => return Err(error.without_url()).context("Graph transport failed"),
            };
            let status = response.status();
            if status.as_u16() == 401 && attempt == 0 {
                self.auth.invalidate(&self.token).await;
                self.expires = Instant::now();
                continue;
            }
            if (matches!(status.as_u16(), 408 | 429) || status.is_server_error()) && attempt < 5 {
                let delay = response
                    .headers()
                    .get("retry-after")
                    .and_then(|v| v.to_str().ok())
                    .and_then(|v| v.parse::<u64>().ok())
                    .unwrap_or(2u64.pow(attempt + 1))
                    .min(300);
                eprintln!(
                    "Graph HTTP {} on {}; retry {}/5 after {} seconds",
                    status.as_u16(),
                    reqwest::Url::parse(&url)?.path(),
                    attempt + 1,
                    delay
                );
                tokio::time::sleep(Duration::from_secs(delay)).await;
                continue;
            }
            if !status.is_success() {
                let path = reqwest::Url::parse(&url)?.path().to_owned();
                let body: Value = response.json().await.unwrap_or(Value::Null);
                let code = body["error"]["code"].as_str().unwrap_or("Unknown");
                let code: String = code
                    .chars()
                    .filter(|c| c.is_ascii_alphanumeric() || ['_', '.', '-'].contains(c))
                    .take(80)
                    .collect();
                // Never include bearer tokens, delta query strings or response payloads.
                return Err(anyhow::Error::new(GraphStatus(status.as_u16()))
                    .context(format!("Graph GET {path} failed ({code})")));
            }
            let body = response.json().await;
            match body {
                Ok(body) => {
                    crate::collector_watchdog::progress();
                    return Ok(body);
                }
                Err(error) if error.is_timeout() && attempt < 5 => continue,
                Err(error) => {
                    return Err(error.without_url()).context("Graph returned invalid JSON")
                }
            }
        }
        anyhow::bail!("Graph retry limit exhausted")
    }
    /// Graph usage reports redirect to short-lived, pre-authorized CSV downloads.
    /// Keep the normal Graph origin check for the API request, then follow only
    /// the HTTPS download location without forwarding the workload token.
    pub async fn report_csv(&mut self, path: &str) -> Result<String> {
        let recipe = self.recipe("GET", path, None)?;
        let url = self.url(
            &recipe
                .as_ref()
                .map(|r| r.relative_url())
                .unwrap_or_else(|| path.to_owned()),
        )?;
        let response = self.report_request(&url, true).await?;
        let status = response.status();
        let download = if status.is_redirection() {
            response
                .headers()
                .get(reqwest::header::LOCATION)
                .and_then(|v| v.to_str().ok())
                .context("Graph report redirect has no download location")?
                .to_owned()
        } else if status.is_success() {
            return response
                .text()
                .await
                .map_err(reqwest::Error::without_url)
                .context("Graph report response was not text");
        } else {
            let path = reqwest::Url::parse(&url)?.path().to_owned();
            return Err(anyhow::Error::new(GraphStatus(status.as_u16()))
                .context(format!("Graph GET {path} failed (usage report)")));
        };
        let location =
            reqwest::Url::parse(&download).context("Graph report redirect URL is invalid")?;
        ensure!(
            location.scheme() == "https",
            "Graph report download is not HTTPS"
        );
        let response = self.report_request(location.as_str(), false).await?;
        ensure!(
            response.status().is_success(),
            "Graph report download returned HTTP {}",
            response.status()
        );
        response
            .text()
            .await
            .map_err(reqwest::Error::without_url)
            .context("Graph report CSV was not text")
    }
    // Retry both the Graph report request and its pre-authorized download.
    // Downloads must never receive the Graph bearer token, even on a retry.
    async fn report_request(
        &mut self,
        url: &str,
        authenticated: bool,
    ) -> Result<reqwest::Response> {
        let stage = if authenticated {
            "Graph report"
        } else {
            "Report download"
        };
        let mut refreshed = false;
        for attempt in 0..6 {
            let mut request = self.client.get(url);
            if authenticated {
                self.authenticate().await?;
                request = request.bearer_auth(&self.token);
            }
            let response = match request.send().await {
                Ok(response) => response,
                Err(error) => {
                    if (error.is_timeout() || error.is_connect()) && attempt < 5 {
                        let delay = report_retry_delay(None, attempt);
                        eprintln!(
                            "{stage}: transient transport failure; retry {} of 5 in {}s",
                            attempt + 1,
                            delay.as_secs()
                        );
                        tokio::time::sleep(delay).await;
                        continue;
                    }
                    // A download URL is itself a credential. Do not leak it in errors.
                    return Err(error.without_url()).context(format!("{stage} transport failed"));
                }
            };
            let status = response.status();
            if authenticated && status.as_u16() == 401 && !refreshed && attempt < 5 {
                self.auth.invalidate(&self.token).await;
                self.expires = Instant::now();
                refreshed = true;
                continue;
            }
            if (matches!(status.as_u16(), 408 | 429) || status.is_server_error()) && attempt < 5 {
                let delay = report_retry_delay(
                    response
                        .headers()
                        .get("retry-after")
                        .and_then(|v| v.to_str().ok()),
                    attempt,
                );
                eprintln!(
                    "{stage}: HTTP {}; retry {} of 5 in {}s",
                    status.as_u16(),
                    attempt + 1,
                    delay.as_secs()
                );
                tokio::time::sleep(delay).await;
                continue;
            }
            if status.is_client_error() || status.is_server_error() {
                return Err(anyhow::Error::new(GraphStatus(status.as_u16()))
                    .context(format!("{stage} request failed")));
            }
            return Ok(response);
        }
        anyhow::bail!("{stage} retry limit exhausted")
    }
    /// The initial URL is composed only from validated recipe fields. A
    /// continuation can carry upstream tokens but cannot change host or route.
    pub(crate) async fn relationship_presence(
        &mut self,
        collection: &str,
        recipe: &crate::collection_enrichment::relationships::Recipe,
    ) -> Result<crate::collection_enrichment::relationships::Presence> {
        let mut url = reqwest::Url::parse(&self.url(collection)?)?;
        url.query_pairs_mut().extend_pairs(recipe.query());
        let origin = url.origin();
        let path = url.path().to_owned();
        let mut visited = HashSet::new();
        let mut parents = std::collections::BTreeSet::new();
        let mut evidence = crate::collection_enrichment::relationships::Presence::new();
        for _ in 0..500 {
            ensure!(
                visited.insert(url.to_string()),
                "Graph relationship pagination loop"
            );
            let body = self.get(url.as_str()).await?;
            ensure!(
                body.get("@odata.deltaLink").is_none(),
                "Unexpected delta link on Graph relationship snapshot"
            );
            recipe.index_page(
                body["value"]
                    .as_array()
                    .context("Graph relationship page missing value array")?,
                &mut parents,
                &mut evidence,
            )?;
            for row in body["value"].as_array().unwrap() {
                if recipe.direct_owner_fallback(row) {
                    let parent = crate::collection_contract::guid(row, "id")?;
                    if let Ok(rows) = self.read_relationship_owners(collection, &parent).await {
                        if let Some(result) = recipe.replace_with_direct(&rows) {
                            evidence.insert(parent, result);
                        }
                    }
                }
            }
            let Some(next) = body.get("@odata.nextLink") else {
                return Ok(evidence);
            };
            url = reqwest::Url::parse(
                next.as_str()
                    .context("Invalid Graph relationship continuation")?,
            )?;
            ensure!(
                url.origin() == origin
                    && url.path() == path
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none(),
                "Graph relationship continuation changed origin or route"
            );
        }
        anyhow::bail!("Graph relationship exceeded its page budget")
    }

    /// Fetch all owner pages from a qualified Graph parent only. Never trust the
    /// nested expand URL, and hold the continuation to this origin and route.
    async fn read_relationship_owners(&mut self, collection: &str, id: &str) -> Result<Vec<Value>> {
        ensure!(
            matches!(collection, "groups" | "applications" | "servicePrincipals"),
            "Unsupported ownership route"
        );
        let id = uuid::Uuid::parse_str(id)?;
        let mut url = reqwest::Url::parse(&self.url(&format!("{collection}/{id}/owners"))?)?;
        url.query_pairs_mut()
            .append_pair("$select", "id,displayName");
        let origin = url.origin();
        let route = url.path().to_owned();
        let mut visited = HashSet::new();
        let mut rows = Vec::new();
        for _ in 0..100 {
            ensure!(
                visited.insert(url.to_string()),
                "Graph owner pagination loop"
            );
            let page = self.get(url.as_str()).await?;
            ensure!(
                page.get("@odata.deltaLink").is_none(),
                "Unexpected owner delta link"
            );
            rows.extend(
                page["value"]
                    .as_array()
                    .context("Graph owners page missing value")?
                    .iter()
                    .cloned(),
            );
            let Some(next) = page.get("@odata.nextLink") else {
                return Ok(rows);
            };
            url = reqwest::Url::parse(next.as_str().context("Invalid owner continuation")?)?;
            ensure!(
                url.origin() == origin
                    && url.path() == route
                    && url.username().is_empty()
                    && url.password().is_none()
                    && url.fragment().is_none(),
                "Graph owner continuation changed origin or route"
            );
        }
        anyhow::bail!("Graph owners exceeded page budget")
    }

    pub async fn pages(&mut self, url: &str) -> Result<(Vec<Value>, Option<String>)> {
        let mut url = url.to_owned();
        let mut seen = HashSet::new();
        let mut rows = Vec::new();
        loop {
            ensure!(
                seen.insert(url.clone()),
                "Graph repeated a pagination cursor"
            );
            let body = self.get(&url).await.with_context(|| {
                format!("Graph pagination failed on page {} ({} rows read; unfinished page sequence discarded)", seen.len(), rows.len())
            })?;
            rows.extend(
                body["value"]
                    .as_array()
                    .context("Graph page missing value array")?
                    .clone(),
            );
            if let Some(next) = body.get("@odata.nextLink") {
                url = next.as_str().context("Invalid nextLink")?.to_owned();
            } else {
                let cursor = body
                    .get("@odata.deltaLink")
                    .map(|v| v.as_str().context("Invalid deltaLink").map(str::to_owned))
                    .transpose()?;
                if let Some(c) = &cursor {
                    self.url(c)?;
                }
                return Ok((rows, cursor));
            }
        }
    }
}

pub(crate) fn report_retry_delay(retry_after: Option<&str>, attempt: u32) -> Duration {
    let seconds = retry_after
        .and_then(|value| {
            value.parse::<u64>().ok().or_else(|| {
                chrono::DateTime::parse_from_rfc2822(value)
                    .ok()
                    .map(|date| {
                        (date.with_timezone(&chrono::Utc) - chrono::Utc::now())
                            .num_seconds()
                            .max(0) as u64
                    })
            })
        })
        .unwrap_or(2u64.pow(attempt + 1))
        .min(300);
    Duration::from_secs(seconds)
}

#[cfg(test)]
mod hunting_tests {
    use super::*;
    use axum::{extract::State, http::StatusCode, response::IntoResponse, Json, Router};
    use std::sync::{Arc, Mutex};

    #[derive(Clone)]
    struct Reply {
        status: u16,
        delay: u64,
        body: &'static str,
    }
    type Requests = Arc<Mutex<Vec<Value>>>;
    async fn fixture(replies: Vec<Reply>) -> (Graph, Requests, tokio::task::JoinHandle<()>) {
        let requests: Requests = Arc::new(Mutex::new(Vec::new()));
        let state = (Arc::new(replies), requests.clone());
        let app = Router::new()
            .fallback(axum::routing::post(
                |State((replies, requests)): State<(Arc<Vec<Reply>>, Requests)>,
                 Json(body): Json<Value>| async move {
                    let reply = {
                        let mut requests = requests.lock().unwrap();
                        let reply = replies[requests.len()].clone();
                        requests.push(body);
                        reply
                    };
                    tokio::time::sleep(Duration::from_millis(reply.delay)).await;
                    (
                        StatusCode::from_u16(reply.status).unwrap(),
                        [("retry-after", "0")],
                        reply.body,
                    )
                        .into_response()
                },
            ))
            .with_state(state);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let graph = Graph {
            client: Client::builder()
                .timeout(Duration::from_millis(10))
                .build()
                .unwrap(),
            token: "synthetic".into(),
            expires: Instant::now() + Duration::from_secs(300),
            base,
            auth: Default::default(),
            calls: None,
            graph_relationships: None,
            registration_relationships: None,
            api_provider: "graph",
        };
        (graph, requests, task)
    }
    #[tokio::test]
    async fn configured_relationship_query_follows_pages_and_rejects_route_changes() {
        use axum::{extract::OriginalUri, routing::get};
        use serde_json::json;

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1.0/", listener.local_addr().unwrap());
        let fixture_base = base.clone();
        let router = Router::new().route("/v1.0/groups", get(move |OriginalUri(uri): OriginalUri| {
            let fixture_base = fixture_base.clone();
            async move {
                let parsed = reqwest::Url::parse(&format!("http://fixture{uri}")).unwrap();
                let query = parsed.query_pairs().collect::<std::collections::BTreeMap<_, _>>();
                if query.contains_key("page") {
                    return Json(json!({"value":[{"id":"00000000-0000-0000-0000-000000000002","members":[]}]}));
                }
                assert_eq!(query.get("$expand").unwrap().as_ref(), "members($select=id)");
                assert_eq!(query.get("$filter").unwrap().as_ref(), "securityEnabled eq true");
                let next = if query.get("$top").unwrap().as_ref() == "25" {
                    "groups?page=2"
                } else {
                    "users?page=2"
                };
                Json(json!({
                    "value":[{"id":"00000000-0000-0000-0000-000000000001","members":[{"id":"00000000-0000-0000-0000-000000000003"}]}],
                    "@odata.nextLink":format!("{fixture_base}{next}")
                }))
            }
        }));
        let server = tokio::spawn(async move { axum::serve(listener, router).await.unwrap() });
        let mut graph = Graph::fixture(base).unwrap();
        graph.token = "fixture".into();
        graph.expires = Instant::now() + Duration::from_secs(900);
        let configured = |page_size| {
            json!({"graph_relationships":[{
                "key":"directMembers", "navigation":"members",
                "page_size":page_size, "parent_filter":{"securityEnabled":true}
            }]})
        };
        graph.bind_calls("groups", &configured(25)).unwrap();
        let recipe = graph.graph_relationships.as_ref().unwrap()[0].clone();
        let result = graph
            .relationship_presence("groups", &recipe)
            .await
            .unwrap();
        assert_eq!(
            result
                .values()
                .map(|value| matches!(
                    value,
                    crate::collection_enrichment::relationships::Evidence::Legacy(true)
                ))
                .collect::<Vec<_>>(),
            vec![true, false]
        );
        graph.bind_calls("groups", &configured(30)).unwrap();
        let recipe = graph.graph_relationships.as_ref().unwrap()[0].clone();
        let error = graph
            .relationship_presence("groups", &recipe)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("changed origin or route"));
        server.abort();
    }
    fn ok() -> Reply {
        Reply {
            status: 200,
            delay: 0,
            body: r#"{"results":[{"Connections":7}]}"#,
        }
    }

    #[tokio::test]
    async fn hunting_classifies_only_documented_size_limit_and_redacts_errors() {
        let body = serde_json::json!({"error":{"code":"BadRequest","message":"Query execution has exceeded the allowed result size. Optimize your query by limiting the number of results and try again."}});
        let error = hunting_error(400, &body, None);
        assert!(error.is::<HuntingResultLimit>());
        assert_eq!(error.downcast_ref::<GraphStatus>().unwrap().0, 400);
        assert!(!hunting_error(403, &body, None).is::<HuntingResultLimit>());
        for body in [
            r#"{"error":{"code":"BadRequest","message":"Invalid query containing private source data"}}"#,
            r#"{"error":{"code":"private source data","message":"Unknown error"}}"#,
            "invalid JSON",
        ] {
            let (mut graph, requests, task) = fixture(vec![Reply {
                status: 400,
                body,
                ..ok()
            }])
            .await;
            let error = graph.hunt("query", "window").await.unwrap_err();
            assert_eq!(error.downcast_ref::<GraphStatus>().unwrap().0, 400);
            assert!(!error.is::<HuntingResultLimit>());
            assert!(!format!("{error:#}").contains("private source data"));
            assert_eq!(requests.lock().unwrap().len(), 1);
            task.abort();
        }
    }

    #[tokio::test]
    async fn hunting_timeout_retries_identical_query_and_window() {
        let (mut graph, requests, task) = fixture(vec![Reply { delay: 100, ..ok() }, ok()]).await;
        let result = graph
            .hunt_with_timeout("query", "window", Duration::from_millis(30))
            .await
            .unwrap();
        assert_eq!(result["results"][0]["Connections"], 7);
        assert_eq!(
            *requests.lock().unwrap(),
            vec![serde_json::json!({"Query":"query","Timespan":"window"}); 2]
        );
        task.abort();
    }
    #[tokio::test]
    async fn hunting_overrides_short_client_timeout() {
        let (mut graph, requests, task) = fixture(vec![Reply { delay: 50, ..ok() }]).await;
        graph.hunt("query", "window").await.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 1);
        task.abort();
    }
    #[tokio::test]
    async fn hunting_retries_transient_status_and_refreshes_auth_once() {
        let replies = [503, 401, 408, 429, 200]
            .map(|status| Reply { status, ..ok() })
            .to_vec();
        let (mut graph, requests, task) = fixture(replies).await;
        graph.hunt("query", "window").await.unwrap();
        assert_eq!(requests.lock().unwrap().len(), 5);
        assert!(graph.expires <= Instant::now());
        task.abort();
    }
    #[tokio::test]
    async fn hunting_fails_closed_on_permanent_or_partial_results() {
        for reply in [
            Reply {
                status: 403,
                ..ok()
            },
            Reply {
                body: r#"{"results":[],"error":{"code":"Partial"}}"#,
                ..ok()
            },
            Reply {
                body: "invalid JSON",
                ..ok()
            },
        ] {
            let (mut graph, requests, task) = fixture(vec![reply]).await;
            assert!(graph.hunt("query", "window").await.is_err());
            assert_eq!(requests.lock().unwrap().len(), 1);
            task.abort();
        }
    }
    #[tokio::test]
    async fn hunting_stops_after_six_failed_attempts() {
        let (mut graph, requests, task) = fixture(vec![
            Reply {
                status: 504,
                ..ok()
            };
            6
        ])
        .await;
        let error = graph.hunt("query", "window").await.unwrap_err();
        assert_eq!(error.downcast_ref::<GraphStatus>().unwrap().0, 504);
        assert_eq!(requests.lock().unwrap().len(), 6);
        task.abort();
    }
}

#[cfg(test)]
mod report_tests {
    use super::*;
    use axum::{
        extract::State,
        http::{HeaderMap, StatusCode},
        response::IntoResponse,
        Router,
    };
    use std::{
        collections::VecDeque,
        sync::{Arc, Mutex},
    };

    struct Fixture {
        responses: VecDeque<(u16, Option<String>)>,
        auth: Vec<Option<String>>,
    }
    async fn reply(
        State(state): State<Arc<Mutex<Fixture>>>,
        headers: HeaderMap,
    ) -> impl IntoResponse {
        let mut state = state.lock().unwrap();
        state.auth.push(
            headers
                .get("authorization")
                .map(|value| value.to_str().unwrap().to_owned()),
        );
        let (status, location) = state.responses.pop_front().expect("Unexpected retry");
        let mut response = (
            StatusCode::from_u16(status).unwrap(),
            "Name,Value\nExample,1\n",
        )
            .into_response();
        response
            .headers_mut()
            .insert("retry-after", "0".parse().unwrap());
        if let Some(location) = location {
            response
                .headers_mut()
                .insert("location", location.parse().unwrap());
        }
        response
    }
    async fn fixture(
        statuses: &[u16],
    ) -> (Graph, Arc<Mutex<Fixture>>, tokio::task::JoinHandle<()>) {
        let state = Arc::new(Mutex::new(Fixture {
            responses: statuses.iter().map(|status| (*status, None)).collect(),
            auth: Vec::new(),
        }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/", listener.local_addr().unwrap());
        let app = Router::new().fallback(reply).with_state(state.clone());
        let task = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        let graph = Graph {
            client: Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .build()
                .unwrap(),
            token: "synthetic-test-token".into(),
            expires: Instant::now() + Duration::from_secs(300),
            base,
            auth: Default::default(),
            calls: None,
            graph_relationships: None,
            registration_relationships: None,
            api_provider: "graph",
        };
        (graph, state, task)
    }
    #[tokio::test]
    async fn report_retries_transient_statuses_and_returns_csv() {
        let (mut graph, state, task) = fixture(&[504, 503, 429, 408, 200]).await;
        assert!(graph
            .report_csv("reports/test")
            .await
            .unwrap()
            .contains("Example,1"));
        assert_eq!(
            state.lock().unwrap().auth,
            vec![Some("Bearer synthetic-test-token".into()); 5]
        );
        task.abort();
    }
    #[tokio::test]
    async fn report_retry_exhaustion_preserves_status_and_redacts_urls() {
        let (mut graph, state, task) = fixture(&[504; 6]).await;
        let error = graph
            .report_csv("reports/test?secret=canary")
            .await
            .unwrap_err();
        assert_eq!(error.downcast_ref::<GraphStatus>().unwrap().0, 504);
        assert!(!format!("{error:#}").contains("canary"));
        assert_eq!(state.lock().unwrap().auth.len(), 6);
        task.abort();
    }
    #[tokio::test]
    async fn report_permission_errors_fail_without_retry() {
        let (mut graph, state, task) = fixture(&[403]).await;
        let error = graph.report_csv("reports/test").await.unwrap_err();
        assert_eq!(error.downcast_ref::<GraphStatus>().unwrap().0, 403);
        assert_eq!(state.lock().unwrap().auth.len(), 1);
        task.abort();
    }
    #[tokio::test]
    async fn report_refreshes_auth_once_even_after_transient_failure() {
        let (mut graph, state, task) = fixture(&[503, 401, 200]).await;
        graph.report_csv("reports/test").await.unwrap();
        assert!(graph.expires <= Instant::now());
        assert_eq!(state.lock().unwrap().auth.len(), 3);
        task.abort();
        let (mut graph, state, task) = fixture(&[401, 401]).await;
        assert_eq!(
            graph
                .report_csv("reports/test")
                .await
                .unwrap_err()
                .downcast_ref::<GraphStatus>()
                .unwrap()
                .0,
            401
        );
        assert_eq!(state.lock().unwrap().auth.len(), 2);
        task.abort();
    }
    #[tokio::test]
    async fn download_retries_without_forwarding_graph_token() {
        let (mut graph, state, task) = fixture(&[503, 429, 200]).await;
        let url = format!("{}download?signature=canary", graph.base);
        assert_eq!(
            graph.report_request(&url, false).await.unwrap().status(),
            StatusCode::OK
        );
        assert_eq!(state.lock().unwrap().auth, vec![None; 3]);
        task.abort();
        let (mut graph, state, task) = fixture(&[401]).await;
        let url = format!("{}download?signature=canary", graph.base);
        let error = graph.report_request(&url, false).await.unwrap_err();
        assert_eq!(error.downcast_ref::<GraphStatus>().unwrap().0, 401);
        assert!(!format!("{error:#}").contains("canary"));
        assert_eq!(state.lock().unwrap().auth, vec![None]);
        task.abort();
    }
    #[tokio::test]
    async fn report_rejects_insecure_download_redirect() {
        let (mut graph, state, task) = fixture(&[302]).await;
        state.lock().unwrap().responses[0].1 =
            Some(format!("{}download?signature=canary", graph.base));
        let error = graph.report_csv("reports/test").await.unwrap_err();
        assert!(format!("{error:#}").contains("not HTTPS"));
        assert!(!format!("{error:#}").contains("canary"));
        assert_eq!(state.lock().unwrap().auth.len(), 1);
        task.abort();
    }
    #[test]
    fn report_backoff_honors_retry_after_and_caps_delay() {
        assert_eq!(report_retry_delay(Some("12"), 0).as_secs(), 12);
        assert_eq!(report_retry_delay(Some("99999"), 0).as_secs(), 300);
        assert_eq!(report_retry_delay(None, 0).as_secs(), 2);
        assert_eq!(report_retry_delay(Some("invalid"), 4).as_secs(), 32);
        assert_eq!(
            report_retry_delay(Some("Wed, 21 Oct 2015 07:28:00 GMT"), 0).as_secs(),
            0
        );
        let future = (chrono::Utc::now() + chrono::Duration::seconds(90)).to_rfc2822();
        assert!((88..=90).contains(&report_retry_delay(Some(&future), 0).as_secs()));
    }
}
#[test]
fn registration_recipes_are_explicit_and_never_backfilled_into_old_jobs() -> Result<()> {
    let mut graph = Graph::fixture("http://127.0.0.1:9/".into())?;
    graph.bind_calls("enterprise", &serde_json::json!({}))?;
    assert!(graph.registration_relationships.is_none());
    let frozen = serde_json::to_value(crate::collector_scope::defaults("enterprise"))?;
    graph.bind_calls("enterprise", &frozen)?;
    assert_eq!(
        graph.registration_relationships.as_ref().unwrap()[0].key(),
        "registrationOwners"
    );
    graph.bind_calls(
        "enterprise",
        &serde_json::json!({"registration_relationships":[]}),
    )?;
    assert!(graph
        .registration_relationships
        .as_ref()
        .unwrap()
        .is_empty());
    assert!(graph.bind_calls("groups", &frozen).is_err());
    graph.bind_calls("enterprise", &serde_json::json!({}))?;
    assert!(graph.registration_relationships.is_none());
    Ok(())
}
