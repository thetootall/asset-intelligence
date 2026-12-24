//! Versioned, executable request recipes. Credentials and continuation tokens stay in transports.
use anyhow::{ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

pub type Calls = BTreeMap<String, Call>;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Call {
    pub provider: String,
    pub method: String,
    pub path: String,
    pub query: Vec<[String; 2]>,
    pub body: Option<Value>,
    pub pagination: String,
    #[serde(default)]
    pub additional_fields: Vec<String>,
}

#[derive(Deserialize)]
struct Entry {
    sources: Vec<String>,
    #[serde(flatten)]
    call: Call,
}

fn catalog() -> &'static BTreeMap<String, Entry> {
    static CATALOG: std::sync::OnceLock<BTreeMap<String, Entry>> = std::sync::OnceLock::new();
    CATALOG.get_or_init(|| {
        serde_json::from_str(include_str!("../config/connector-calls.json"))
            .expect("Embedded connector call catalog")
    })
}

pub fn defaults(source: &str) -> Calls {
    catalog()
        .iter()
        .filter(|(_, entry)| entry.sources.iter().any(|s| s == source))
        .map(|(id, entry)| (id.clone(), entry.call.clone()))
        .collect()
}

pub fn expand_configuration(source: &str, mut configuration: Value) -> Value {
    if configuration.is_object() && configuration["api_calls"].is_null() {
        configuration["api_calls"] = serde_json::json!(defaults(source));
    }
    configuration
}

const SERVICE_PRINCIPALS_ENUMERATE: &str = "service_principals.enumerate";

/// Supply only the previously implicit inventory request to pre-fix profiles.
pub fn restore_service_principal_inventory(source: &str, calls: &mut Value) {
    if !matches!(source, "assignments" | "provisioning") {
        return;
    }
    let Some(calls) = calls.as_object_mut() else {
        return;
    };
    let mut expected = defaults(source);
    let Some(operation) = expected.remove(SERVICE_PRINCIPALS_ENUMERATE) else {
        return;
    };
    if calls.len() == expected.len() && expected.keys().all(|id| calls.contains_key(id)) {
        calls.insert(
            SERVICE_PRINCIPALS_ENUMERATE.into(),
            serde_json::json!(operation),
        );
    }
}

pub fn validate(source: &str, calls: &Calls) -> Result<()> {
    let mut expected = defaults(source);
    // Frozen profiles predating this optional enrichment do not gain a read
    // when resumed. New default profiles include the versioned request.
    let directory_audit = format!("{source}.directory_audit");
    if matches!(source, "users" | "groups") && !calls.contains_key(&directory_audit) {
        expected.remove(&directory_audit);
    }
    ensure!(
        calls.keys().eq(expected.keys()),
        "Connector API calls must retain all operation IDs for {source}"
    );
    for (id, call) in calls {
        let original = &expected[id];
        let mut structural = call.clone();
        structural.additional_fields.clear();
        for (selected, required) in structural.query.iter_mut().zip(&original.query) {
            if selected[0] == "$select" && required[0] == "$select" {
                let fields = selected[1]
                    .split(',')
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                let baseline = required[1]
                    .split(',')
                    .map(str::to_owned)
                    .collect::<Vec<_>>();
                validate_fields(&fields, &baseline)?;
                selected[1] = required[1].clone();
            } else if original.provider == "jamf"
                && selected[0] == "page-size"
                && required[0] == "page-size"
            {
                let size = selected[1].parse::<u32>()?;
                ensure!(
                    (1..=required[1].parse::<u32>()?).contains(&size),
                    "Jamf page-size must stay within the adapter's maximum"
                );
                selected[1] = required[1].clone();
            }
        }
        if let Some(required) = original
            .body
            .as_ref()
            .and_then(|b| b.get("fields"))
            .and_then(Value::as_array)
        {
            if let Some(selected) = structural.body.as_mut().and_then(|b| b.get_mut("fields")) {
                let fields: Vec<String> = serde_json::from_value(selected.clone())?;
                let baseline: Vec<String> = serde_json::from_value(Value::Array(required.clone()))?;
                validate_fields(&fields, &baseline)?;
                if baseline.last().is_some_and(|s| s == "{{mapped_fields}}") {
                    ensure!(
                        fields.last() == baseline.last(),
                        "Mapped Jira fields must remain the final binding"
                    );
                }
                *selected = Value::Array(required.clone());
            }
        }
        // These routes feed existing typed adapters. Changing identity/time boundaries or a
        // query's meaning requires a new compatibility contract, not silently reusing coverage.
        ensure!(structural == *original, "API call {id}: retain method, route, required bindings and pagination; supported edits are field additions and bounded Jamf page-size");
        ensure!(
            call.additional_fields.len() <= 100,
            "Too many additional fields"
        );
        let supports_fields = call.query.iter().any(|p| p[0] == "$select")
            || call
                .body
                .as_ref()
                .is_some_and(|b| b.get("fields").is_some());
        ensure!(
            supports_fields || call.additional_fields.is_empty(),
            "API call {id} does not select fields"
        );
        let mut seen = std::collections::BTreeSet::new();
        for field in &call.additional_fields {
            ensure!(
                !field.is_empty()
                    && field.len() <= 128
                    && field
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                    && seen.insert(field),
                "Invalid or duplicate API field"
            );
            ensure!(
                crate::tenants::custom_attributes_enabled() || field != "customSecurityAttributes",
                "Custom security attributes are DSUS-only"
            );
        }
    }
    Ok(())
}

fn validate_fields(fields: &[String], required: &[String]) -> Result<()> {
    ensure!(
        fields.len() <= required.len() + 100 && required.iter().all(|f| fields.contains(f)),
        "Required API fields and bindings cannot be removed"
    );
    let mut seen = std::collections::BTreeSet::new();
    for field in fields {
        ensure!(seen.insert(field), "Duplicate API field");
        if required.contains(field) {
            continue;
        }
        ensure!(
            !field.is_empty()
                && field.len() <= 128
                && field
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "Invalid API field name"
        );
        ensure!(
            crate::tenants::custom_attributes_enabled() || field != "customSecurityAttributes",
            "Custom security attributes are DSUS-only"
        );
    }
    Ok(())
}

fn capture(pattern: &str, actual: &str, values: &mut BTreeMap<String, Value>) -> bool {
    let Some((prefix, rest)) = pattern.split_once("{{") else {
        return pattern == actual;
    };
    let Some((name, tail)) = rest.split_once("}}") else {
        return false;
    };
    let Some(actual) = actual.strip_prefix(prefix) else {
        return false;
    };
    let delimiter = tail.split("{{").next().unwrap_or("");
    let end = if delimiter.is_empty() {
        actual.len()
    } else {
        match actual.find(delimiter) {
            Some(n) => n,
            None => return false,
        }
    };
    let value = Value::String(actual[..end].into());
    if values.get(name).is_some_and(|old| old != &value) {
        return false;
    }
    values.insert(name.into(), value);
    capture(tail, &actual[end..], values)
}

fn match_value(pattern: &Value, actual: &Value, values: &mut BTreeMap<String, Value>) -> bool {
    if let Some(s) = pattern.as_str() {
        if s.starts_with("{{") && s.ends_with("}}") && s.matches("{{").count() == 1 {
            let key = &s[2..s.len() - 2];
            if values.get(key).is_some_and(|old| old != actual) {
                return false;
            }
            values.insert(key.into(), actual.clone());
            return true;
        }
        return actual.as_str().is_some_and(|a| capture(s, a, values));
    }
    if let Some(object) = pattern.as_object() {
        return actual.as_object().is_some_and(|a| {
            a.len() == object.len()
                && object
                    .iter()
                    .all(|(k, v)| a.get(k).is_some_and(|value| match_value(v, value, values)))
        });
    }
    if let Some(pattern) = pattern.as_array() {
        let Some(actual) = actual.as_array() else {
            return false;
        };
        if let Some(key) = pattern
            .last()
            .and_then(Value::as_str)
            .and_then(|s| s.strip_prefix("{{"))
            .and_then(|s| s.strip_suffix("}}"))
        {
            let count = pattern.len() - 1;
            if actual.len() < count || pattern[..count] != actual[..count] {
                return false;
            }
            values.insert(key.into(), Value::Array(actual[count..].to_vec()));
            return true;
        }
    }
    pattern == actual
}

fn render(value: &Value, values: &BTreeMap<String, Value>) -> Result<Value> {
    match value {
        Value::String(s) => {
            if s.starts_with("{{") && s.ends_with("}}") && s.matches("{{").count() == 1 {
                return values
                    .get(&s[2..s.len() - 2])
                    .cloned()
                    .context("Missing request binding");
            }
            let mut result = String::new();
            let mut remaining = s.as_str();
            while let Some((prefix, rest)) = remaining.split_once("{{") {
                let (key, tail) = rest.split_once("}}").context("Invalid request template")?;
                result.push_str(prefix);
                result.push_str(
                    values
                        .get(key)
                        .and_then(Value::as_str)
                        .context("Missing text request binding")?,
                );
                remaining = tail;
            }
            result.push_str(remaining);
            Ok(Value::String(result))
        }
        Value::Object(object) => Ok(Value::Object(
            object
                .iter()
                .map(|(k, v)| Ok((k.clone(), render(v, values)?)))
                .collect::<Result<_>>()?,
        )),
        Value::Array(array) => {
            let mut rendered = Vec::new();
            for item in array {
                let value = render(item, values)?;
                if item
                    .as_str()
                    .is_some_and(|s| s.starts_with("{{") && s.ends_with("}}"))
                {
                    if let Value::Array(tail) = value {
                        rendered.extend(tail);
                        continue;
                    }
                }
                rendered.push(value);
            }
            Ok(Value::Array(rendered))
        }
        _ => Ok(value.clone()),
    }
}

pub struct Request {
    pub method: reqwest::Method,
    pub path: String,
    pub query: Vec<(String, String)>,
    pub body: Option<Value>,
}
impl Request {
    pub fn relative_url(&self) -> String {
        let mut url = reqwest::Url::parse("https://connector.invalid/").expect("Constant origin");
        url.set_path(&self.path);
        if !self.query.is_empty() {
            url.query_pairs_mut().extend_pairs(&self.query);
        }
        // Preserve already-encoded path IDs, including the upstream provisioning job ID.
        let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
        format!("{}{query}", self.path)
    }
}

/// Match the adapter's operation and bind its validated IDs/window/token. The frozen JSON
/// recipe then constructs the request. No unknown operation silently bypasses a saved profile.
pub fn resolve(
    calls: &Calls,
    provider: &str,
    method: &str,
    path: &str,
    query: &[(String, String)],
    body: Option<&Value>,
) -> Result<Request> {
    for (id, configured) in calls {
        let original = &catalog()
            .get(id)
            .context("Unknown connector operation")?
            .call;
        if original.provider != provider
            || original.method != method
            || original.query.len() != query.len()
        {
            continue;
        }
        let mut values = BTreeMap::new();
        if !capture(&original.path, path, &mut values) {
            continue;
        }
        if values
            .values()
            .any(|v| v.as_str().is_some_and(|s| s.contains(['/', '?', '#'])))
        {
            continue;
        }
        let mut actual = query.to_vec();
        actual.sort_by(|a, b| a.0.cmp(&b.0));
        let mut expected = original.query.clone();
        expected.sort_by(|a, b| a[0].cmp(&b[0]));
        if !expected
            .iter()
            .zip(&actual)
            .all(|(p, a)| p[0] == a.0 && capture(&p[1], &a.1, &mut values))
        {
            continue;
        }
        if !match_value(
            original.body.as_ref().unwrap_or(&Value::Null),
            body.unwrap_or(&Value::Null),
            &mut values,
        ) {
            continue;
        }
        let path = render(&Value::String(configured.path.clone()), &values)?
            .as_str()
            .context("Invalid request path")?
            .to_owned();
        let mut query = configured
            .query
            .iter()
            .map(|[k, v]| {
                Ok((
                    k.clone(),
                    render(&Value::String(v.clone()), &values)?
                        .as_str()
                        .context("Invalid query binding")?
                        .to_owned(),
                ))
            })
            .collect::<Result<Vec<_>>>()?;
        let mut body = configured
            .body
            .as_ref()
            .map(|b| render(b, &values))
            .transpose()?;
        if !configured.additional_fields.is_empty() {
            if let Some((_, selected)) = query.iter_mut().find(|(k, _)| k == "$select") {
                for field in &configured.additional_fields {
                    if !selected.split(',').any(|s| s == field) {
                        selected.push(',');
                        selected.push_str(field);
                    }
                }
            } else if let Some(fields) = body
                .as_mut()
                .and_then(|b| b.get_mut("fields"))
                .and_then(Value::as_array_mut)
            {
                for field in &configured.additional_fields {
                    let field = Value::String(field.clone());
                    if !fields.contains(&field) {
                        fields.push(field);
                    }
                }
            }
        }
        return Ok(Request {
            method: configured.method.parse()?,
            path,
            query,
            body,
        });
    }
    anyhow::bail!("Request has no matching executable JSON operation ({provider} {method}); accepted evidence retained")
}

pub fn resolve_url(
    calls: &Calls,
    provider: &str,
    method: &str,
    path: &str,
    body: Option<&Value>,
) -> Result<Request> {
    let url = reqwest::Url::parse(&format!(
        "https://connector.invalid/{}",
        path.trim_start_matches('/')
    ))?;
    resolve(
        calls,
        provider,
        method,
        url.path().trim_start_matches('/'),
        &url.query_pairs()
            .map(|(k, v)| (k.into_owned(), v.into_owned()))
            .collect::<Vec<_>>(),
        body,
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn recipe_defaults_preserve_every_request_shape() -> Result<()> {
        let values = BTreeMap::from([
            ("id".into(), json!("object-123")),
            ("job_id".into(), json!("job%2B123")),
            ("kind".into(), json!("user")),
            ("stream".into(), json!("stream-123")),
            ("app".into(), json!("app-123")),
            ("period".into(), json!("D30")),
            ("date".into(), json!("2026-12-01")),
            ("from".into(), json!("2026-12-01T00:00:00Z")),
            ("to".into(), json!("2026-12-02T00:00:00Z")),
            ("timespan".into(), json!("P1D")),
            ("domain_json".into(), json!("[\"example.com\"]")),
            ("bucket".into(), json!("3")),
            ("offset".into(), json!("1000")),
            ("jql".into(), json!("project = SVR")),
            ("max_results".into(), json!(100)),
            ("mapped_fields".into(), json!(["customfield_123"])),
            ("next_page_token".into(), json!("opaque+token")),
            ("key".into(), json!("SDHC-1")),
            ("form".into(), json!("form-123")),
            ("page".into(), json!("2")),
        ]);
        for (id, entry) in catalog() {
            let call = &entry.call;
            let path = render(&json!(call.path), &values)?
                .as_str()
                .unwrap()
                .to_owned();
            let query = call
                .query
                .iter()
                .map(|[k, v]| {
                    Ok((
                        k.clone(),
                        render(&json!(v), &values)?.as_str().unwrap().to_owned(),
                    ))
                })
                .collect::<Result<Vec<_>>>()?;
            let body = call.body.as_ref().map(|v| render(v, &values)).transpose()?;
            for source in &entry.sources {
                let calls = defaults(source);
                validate(source, &calls)?;
                let request = resolve(
                    &calls,
                    &call.provider,
                    &call.method,
                    &path,
                    &query,
                    body.as_ref(),
                )
                .with_context(|| format!("Recipe {id}"))?;
                assert_eq!(request.path, path, "{id}");
                assert_eq!(request.query, query, "{id}");
                assert_eq!(request.body, body, "{id}");
            }
        }
        Ok(())
    }

    #[test]
    fn service_principal_inventory_runs_with_new_and_frozen_profiles() -> Result<()> {
        let path = "servicePrincipals?$select=id";
        for source in ["assignments", "provisioning"] {
            let defaults = defaults(source);
            assert!(resolve_url(&defaults, "graph", "GET", path, None).is_ok());

            let mut prior = defaults.clone();
            prior.remove(SERVICE_PRINCIPALS_ENUMERATE).unwrap();
            if source == "assignments" {
                prior
                    .get_mut("delta.1")
                    .unwrap()
                    .additional_fields
                    .push("accountEnabled".into());
            }
            assert!(resolve_url(&prior, "graph", "GET", path, None).is_err());
            let mut scope = crate::collector_scope::defaults(source);
            scope.api_calls = Some(prior.clone());
            assert!(scope.validate(source).is_ok());
            let mut frozen = json!(prior);
            restore_service_principal_inventory(source, &mut frozen);
            let restored: Calls = serde_json::from_value(frozen)?;
            validate(source, &restored)?;
            let request = resolve_url(&restored, "graph", "GET", path, None)?;
            assert_eq!(request.path, "servicePrincipals");
            assert_eq!(request.query, vec![("$select".to_owned(), "id".to_owned())]);
            let mut existing = restored.clone();
            existing.remove(SERVICE_PRINCIPALS_ENUMERATE);
            assert_eq!(existing, prior);

            let another = prior.keys().next().unwrap().clone();
            prior.remove(&another);
            let mut incomplete = json!(prior);
            restore_service_principal_inventory(source, &mut incomplete);
            assert!(validate(source, &serde_json::from_value(incomplete)?).is_err());
        }
        Ok(())
    }

    #[test]
    fn unsupported_routes_and_contract_mutations_fail_closed() {
        let mut calls = defaults("users");
        assert!(resolve_url(&calls, "graph", "GET", "users/id/unexpected", None).is_err());
        assert!(resolve_url(&calls, "graph", "POST", "users/id", None).is_err());
        let key = calls.keys().next().unwrap().clone();
        calls.get_mut(&key).unwrap().path = "https://outside.invalid/".into();
        assert!(validate("users", &calls).is_err());
        assert!(validate("users", &Calls::new()).is_err());
    }

    #[test]
    fn direct_json_field_and_page_edits_change_the_outbound_request() -> Result<()> {
        let mut calls = defaults("jamf_devices");
        calls
            .get_mut("jamf.inventory")
            .unwrap()
            .query
            .iter_mut()
            .find(|q| q[0] == "page-size")
            .unwrap()[1] = "25".into();
        validate("jamf_devices", &calls)?;
        let query = vec![
            ("section".into(), "GENERAL".into()),
            ("page".into(), "2".into()),
            ("page-size".into(), "100".into()),
            ("sort".into(), "id:asc".into()),
        ];
        let request = resolve(
            &calls,
            "jamf",
            "GET",
            "v4/computers-inventory",
            &query,
            None,
        )?;
        assert!(request.query.contains(&("page-size".into(), "25".into())));
        assert!(request.query.contains(&("page".into(), "2".into())));
        let mut calls = defaults("jira");
        let fields = calls.get_mut("jira.search").unwrap().body.as_mut().unwrap()["fields"]
            .as_array_mut()
            .unwrap();
        fields.insert(0, json!("customfield_999"));
        validate("jira", &calls)?;
        fields_for_test(&mut calls).remove(1);
        assert!(validate("jira", &calls).is_err());
        Ok(())
    }

    fn fields_for_test(calls: &mut Calls) -> &mut Vec<Value> {
        calls.get_mut("jira.search").unwrap().body.as_mut().unwrap()["fields"]
            .as_array_mut()
            .unwrap()
    }

    #[test]
    fn jira_body_fields_and_tokens_are_executed_from_json() -> Result<()> {
        let mut calls = defaults("jira");
        calls
            .get_mut("jira.identities.next")
            .unwrap()
            .additional_fields = vec!["customfield_123".into()];
        validate("jira", &calls)?;
        let body = json!({"jql":"project=SVR AND updated >= '2026-12-01'","maxResults":50,"fields":["updated"],"nextPageToken":"opaque/+="});
        let request = resolve_url(&calls, "jira", "POST", "search/jql", Some(&body))?;
        let emitted = request.body.unwrap();
        assert_eq!(emitted["jql"], body["jql"]);
        assert_eq!(emitted["nextPageToken"], body["nextPageToken"]);
        assert_eq!(emitted["fields"], json!(["updated", "customfield_123"]));
        assert_eq!(request.method, reqwest::Method::POST);
        Ok(())
    }

    #[tokio::test]
    async fn graph_transport_uses_frozen_json_fields_and_retains_pagination() -> Result<()> {
        use axum::{extract::OriginalUri, routing::get, Json, Router};
        use std::sync::Arc;
        let seen = Arc::new(tokio::sync::Mutex::new(Vec::new()));
        let record = seen.clone();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let base = format!("http://{}/", listener.local_addr()?);
        let next = format!("{base}users/id?$skiptoken=opaque%2Btoken");
        let app = Router::new().route(
            "/users/id",
            get(move |OriginalUri(uri): OriginalUri| {
                let record = record.clone();
                let next = next.clone();
                async move {
                    record.lock().await.push(uri.to_string());
                    Json(if uri.query().unwrap_or("").contains("skiptoken") {
                        json!({"value":[]})
                    } else {
                        json!({"value":[],"@odata.nextLink":next})
                    })
                }
            }),
        );
        let task = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let result: Result<()> = async {
            let mut profile = crate::collector_scope::defaults("users");
            let calls = profile.api_calls.as_mut().unwrap();
            let (key, call) = calls
                .iter_mut()
                .find(|(_, c)| {
                    c.path == "users/{{id}}"
                        && c.query
                            .iter()
                            .any(|[k, v]| k == "$select" && !v.contains("customSecurityAttributes"))
                })
                .unwrap();
            let key = key.clone();
            call.additional_fields = vec!["employeeType".into()];
            let original = call.clone();
            let mut graph = crate::graph::Graph::fixture(base)?;
            graph.bind_calls("users", &json!(profile))?;
            profile
                .api_calls
                .as_mut()
                .unwrap()
                .get_mut(&key)
                .unwrap()
                .additional_fields = vec!["employeeHireDate".into()];
            let path = original.path.replace("{{id}}", "id");
            let query = original
                .query
                .iter()
                .map(|[k, v]| (k.clone(), v.clone()))
                .collect::<Vec<_>>();
            let initial = Request {
                method: reqwest::Method::GET,
                path,
                query,
                body: None,
            }
            .relative_url();
            graph.pages(&initial).await?;
            let requests = seen.lock().await;
            assert_eq!(requests.len(), 2);
            assert!(requests[0].contains("employeeType"));
            assert!(!requests[0].contains("employeeHireDate"));
            assert_eq!(requests[1], "/users/id?$skiptoken=opaque%2Btoken");
            Ok(())
        }
        .await;
        task.abort();
        result
    }
}
