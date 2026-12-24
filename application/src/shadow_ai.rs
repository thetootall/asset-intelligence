//! Optional Defender collection and tenant-local correlation over accepted evidence.
use crate::{collection_contract::text, graph::Graph, ApiResult, App};
use anyhow::{ensure, Context, Result};
use axum::{
    body::Bytes,
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgConnection;
use std::{
    collections::{BTreeMap, BTreeSet},
    io::{Read, Write},
};
static USER_READ_BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(2);
static READ_BUDGET: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

pub const SOURCE: &str = "shadow_ai";
pub fn evidence_changed(before: Option<&Value>, after: Option<&Value>) -> bool {
    match (
        before.and_then(Value::as_object),
        after.and_then(Value::as_object),
    ) {
        (Some(before), Some(after)) => {
            let ignored = ["ObservedAt", "WindowStart", "WindowEnd"];
            before
                .keys()
                .chain(after.keys())
                .filter(|key| !ignored.contains(&key.as_str()))
                .any(|key| before.get(key) != after.get(key))
        }
        _ => before != after,
    }
}
const CATEGORIES: &[&str] = &[
    "generativeAi",
    "aiModelProvider",
    "mcpServer",
    "clientAiApp",
];

fn workspace() -> String {
    crate::tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into())
}
fn default_selection() -> Value {
    json!({"version":0,"app_ids":[],"categories":[]})
}
pub(crate) async fn selection(connection: &mut PgConnection) -> Result<Value, sqlx::Error> {
    Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'app_ids',app_ids,'categories',categories,'updated_at',updated_at,'updated_by',updated_by) FROM platform_defender_selections WHERE workspace=$1"))
        .bind(workspace()).fetch_optional(connection).await?.unwrap_or_else(default_selection))
}
pub(crate) async fn lock_selection(connection: &mut PgConnection) -> Result<(), sqlx::Error> {
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("defender-selection:{}", workspace()))
    .execute(connection)
    .await?;
    Ok(())
}
pub async fn freeze_selection(connection: &mut PgConnection, run: uuid::Uuid) -> Result<()> {
    lock_selection(connection).await?;
    let value = selection(connection).await?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO platform_defender_run_scopes(workspace,run_id,selection) VALUES($1,$2,$3)",
    ))
    .bind(workspace())
    .bind(run)
    .bind(value)
    .execute(connection)
    .await?;
    Ok(())
}
pub async fn run_selection(pool: &sqlx::PgPool, run: uuid::Uuid) -> Result<Value> {
    // A pre-upgrade run always retains its original automatic AI scope.
    Ok(sqlx::query_scalar(&crate::tenants::sql(
        "SELECT selection FROM platform_defender_run_scopes WHERE workspace=$1 AND run_id=$2",
    ))
    .bind(workspace())
    .bind(run)
    .fetch_optional(pool)
    .await?
    .unwrap_or_else(default_selection))
}
#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SelectionRequest {
    version: i64,
    app_ids: Vec<String>,
    categories: Option<Vec<String>>,
}
pub async fn save_selection(
    State(app): State<App>,
    headers: HeaderMap,
    Json(request): Json<SelectionRequest>,
) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::write(&app, &headers, "portfolio.write").await?;
    crate::permissions::require(&app, &headers, "evidence.read").await?;
    if request.app_ids.len() > 5000
        || request.version < 0
        || request.app_ids.iter().any(|id| path_id(id).is_err())
    {
        return Err(crate::invalid(
            "Select valid Defender application IDs from the discovered catalog (maximum 5,000).",
        ));
    }
    let ids: BTreeSet<_> = request.app_ids.into_iter().collect();
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("defender-selection:{}", workspace()))
    .execute(&mut *tx)
    .await?;
    let before = selection(&mut tx).await?;
    if before["version"] != request.version {
        return Err(crate::ApiError(
            StatusCode::CONFLICT,
            "The app selection changed. Refresh the catalog and try again.".into(),
        ));
    }
    let tenant: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT metadata->>'tenant_id' FROM source_documents WHERE id='users'",
    ))
    .fetch_optional(&mut *tx)
    .await?
    .flatten();
    let bundle =
        crate::defender::bundle(&mut tx, tenant.as_deref().unwrap_or_default(), None, false)
            .await?;
    let known: BTreeSet<_> = catalog_records(&bundle)
        .iter()
        .map(|a| text(a, "id"))
        .chain(array(&before, "app_ids").iter().filter_map(Value::as_str))
        .collect();
    if ids.iter().any(|id| !known.contains(id.as_str())) {
        return Err(crate::invalid(
            "An app is not in this workspace's accepted Defender catalog. Refresh discovery first.",
        ));
    }
    let categories: BTreeSet<String> = request
        .categories
        .unwrap_or_else(|| {
            array(&before, "categories")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect()
        })
        .into_iter()
        .collect();
    let known_categories: BTreeSet<_> = catalog_records(&bundle)
        .iter()
        .map(|a| text(a, "category"))
        .chain(
            array(&before, "categories")
                .iter()
                .filter_map(Value::as_str),
        )
        .chain(CATEGORIES.iter().copied())
        .collect();
    if categories.len() > 200
        || categories.iter().any(|category| {
            category.is_empty()
                || category.len() > 128
                || !known_categories.contains(category.as_str())
        })
    {
        return Err(crate::invalid(
            "Choose categories from this workspace's discovered Defender catalog.",
        ));
    }
    // Built-in AI categories remain automatic, independent of saved extras.
    let categories: BTreeSet<_> = categories
        .into_iter()
        .filter(|c| !CATEGORIES.contains(&c.as_str()))
        .collect();
    sqlx::query(&crate::tenants::sql("INSERT INTO platform_defender_selections(workspace,version,app_ids,updated_by,categories) VALUES($1,$2,$3,$4,$5) ON CONFLICT(workspace) DO UPDATE SET version=EXCLUDED.version,app_ids=EXCLUDED.app_ids,updated_by=EXCLUDED.updated_by,categories=EXCLUDED.categories,updated_at=now()"))
        .bind(workspace()).bind(request.version+1).bind(json!(ids)).bind(&actor.name).bind(json!(categories)).execute(&mut *tx).await?;
    let after = selection(&mut tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('defender_selection',$1,$2,'Updated additional Defender apps',$3,$4)"))
        .bind(workspace()).bind(&actor.name).bind(before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}
pub(crate) fn catalog_records(bundle: &Value) -> &[Value] {
    if bundle["Catalog"].is_array() {
        array(bundle, "Catalog")
    } else {
        array(bundle, "Apps")
    }
}
pub(crate) fn included(catalog: &[Value], selected: &Value) -> BTreeSet<String> {
    catalog
        .iter()
        .filter(|a| {
            CATEGORIES.contains(&text(a, "category"))
                || array(selected, "categories")
                    .iter()
                    .any(|c| c.as_str() == Some(text(a, "category")))
        })
        .map(|a| text(a, "id").to_owned())
        .chain(
            array(selected, "app_ids")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        )
        .collect()
}

fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or(&[])
}
pub(crate) fn report_phase(phase: &str) {
    if std::env::var("SAM_COLLECTION_READER_TIMING").as_deref() == Ok("1") {
        let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        let rss = status
            .lines()
            .find(|s| s.starts_with("VmRSS:"))
            .unwrap_or("RSS unavailable");
        eprintln!("shadow report phase={phase} {rss}");
    }
}
fn key(v: &Value, k: &str) -> String {
    text(v, k).trim().to_lowercase()
}
pub(crate) fn path_id(id: &str) -> Result<String> {
    ensure!(
        !id.is_empty()
            && id.len() < 256
            && id
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || "-_".contains(c)),
        "Invalid Defender resource identifier"
    );
    Ok(id.to_owned())
}
pub(crate) fn host(value: &str) -> Option<String> {
    let value = value.trim().trim_start_matches("*.");
    let url = reqwest::Url::parse(&if value.contains("://") {
        value.to_owned()
    } else {
        format!("https://{value}")
    })
    .ok()?;
    let host = url.host_str()?.trim_end_matches('.').to_lowercase();
    (host.contains('.') && !host.contains(':')).then_some(host)
}

pub fn validate(v: &Value) -> Result<()> {
    DateTime::parse_from_rfc3339(text(v, "ObservedAt"))?;
    ensure!(
        v["Id"] == SOURCE && matches!(v["SchemaVersion"].as_u64(), Some(1 | 2)),
        "Invalid Shadow AI schema"
    );
    let from = DateTime::parse_from_rfc3339(text(v, "WindowStart"))?;
    let to = DateTime::parse_from_rfc3339(text(v, "WindowEnd"))?;
    ensure!(from < to, "Invalid Shadow AI window");
    if v["SchemaVersion"] == 2 {
        let catalog = v["Catalog"]
            .as_array()
            .context("Defender catalog missing")?;
        let mut catalog_ids = BTreeSet::new();
        for app in catalog {
            path_id(text(app, "id"))?;
            path_id(text(app, "StreamId"))?;
            ensure!(
                catalog_ids.insert((text(app, "StreamId"), text(app, "id"))),
                "Duplicate catalog application"
            );
            ensure!(app["domains"].is_array(), "Catalog domains missing");
            ensure!(
                app["riskScore"].is_null()
                    || app["riskScore"]
                        .as_i64()
                        .is_some_and(|score| (0..=10).contains(&score)),
                "Invalid catalog risk score"
            );
            ensure!(
                app.get("Users").is_none(),
                "Catalog metadata must not contain user evidence"
            );
        }
        ensure!(
            v["Selection"].is_object() && v["Selection"]["app_ids"].is_array(),
            "Collection selection missing"
        );
        for id in array(&v["Selection"], "app_ids") {
            path_id(id.as_str().context("Invalid selected app ID")?)?;
        }
        let selected = included(catalog, &v["Selection"]);
        let expected: BTreeSet<_> = catalog_ids
            .iter()
            .filter(|(_, id)| selected.contains(*id))
            .copied()
            .collect();
        let detailed: BTreeSet<_> = array(v, "Apps")
            .iter()
            .map(|a| (text(a, "StreamId"), text(a, "id")))
            .collect();
        ensure!(
            expected == detailed,
            "Detailed evidence does not match the selected catalog scope"
        );
    }
    let mut ids = BTreeSet::new();
    for app in v["Apps"].as_array().context("Defender apps missing")? {
        path_id(text(app, "id"))?;
        path_id(text(app, "StreamId"))?;
        ensure!(
            ids.insert((text(app, "StreamId"), text(app, "id"))),
            "Duplicate Defender application in stream"
        );
        ensure!(
            app["domains"].is_array() && app["Users"].is_array(),
            "Incomplete Defender application"
        );
        ensure!(
            app["riskScore"].is_null()
                || app["riskScore"]
                    .as_i64()
                    .is_some_and(|n| (0..=10).contains(&n)),
            "Invalid Defender risk score"
        );
        for user in array(app, "Users") {
            ensure!(
                !text(user, "userIdentifier").trim().is_empty(),
                "Defender user identifier missing"
            );
        }
    }
    let selected_domains: BTreeSet<_> = array(v, "Apps")
        .iter()
        .flat_map(|a| array(a, "domains"))
        .filter_map(Value::as_str)
        .filter_map(host)
        .collect();
    for row in v["Endpoint"]
        .as_array()
        .context("Endpoint evidence missing")?
    {
        ensure!(
            !text(row, "DeviceId").is_empty() && host(text(row, "Domain")).is_some(),
            "Invalid Endpoint identity/domain"
        );
        if v["SchemaVersion"] == 2 {
            let domain = host(text(row, "Domain")).context("Invalid Endpoint domain")?;
            ensure!(
                selected_domains
                    .iter()
                    .any(|d| domain == *d || domain.ends_with(&format!(".{d}"))),
                "Endpoint evidence is outside selected application domains"
            );
        }
        ensure!(
            row["Connections"].as_u64().is_some(),
            "Invalid Endpoint count"
        );
        let first = DateTime::parse_from_rfc3339(text(row, "FirstSeen"))?;
        let last = DateTime::parse_from_rfc3339(text(row, "LastSeen"))?;
        ensure!(
            first >= from && last < to && first <= last,
            "Endpoint evidence outside collection window"
        );
    }
    Ok(())
}

/// Only an explicitly selected collection calls these APIs. Missing consent,
/// truncated hunting responses and malformed reads fail before publication.
pub async fn collect(graph: &mut Graph, selected: &Value) -> Result<Value> {
    let end = Utc::now();
    let start = end - chrono::Duration::days(30);
    let mut discovery = graph.discovery_client();
    let root = "security/dataDiscovery/cloudAppDiscovery/uploadedStreams";
    let streams = discovery.pages(root).await?.0;
    let stream_count = streams.len();
    let mut catalog = Vec::new();
    for stream in streams {
        let id = path_id(text(&stream, "id"))?;
        let path = format!(
            "{root}/{id}/microsoft.graph.security.aggregatedAppsDetails(period=duration'P30D')"
        );
        for mut app in discovery.pages(&path).await?.0 {
            path_id(text(&app, "id"))?;
            app.as_object_mut()
                .context("Invalid discovered app")?
                .remove("Users");
            app["StreamId"] = json!(id);
            app["StreamName"] = stream["displayName"].clone();
            catalog.push(app);
        }
    }
    let selected_ids = included(&catalog, selected);
    let mut apps = Vec::new();
    for mut app in catalog
        .iter()
        .filter(|a| selected_ids.contains(text(a, "id")))
        .cloned()
    {
        let stream = path_id(text(&app, "StreamId"))?;
        let id = path_id(text(&app, "id"))?;
        let path = format!("{root}/{stream}/microsoft.graph.security.aggregatedAppsDetails(period=duration'P30D')/{id}/users");
        app["Users"] = json!(discovery.pages(&path).await?.0);
        apps.push(app);
    }
    let domains: BTreeSet<String> = apps
        .iter()
        .flat_map(|a| array(a, "domains"))
        .filter_map(Value::as_str)
        .filter_map(host)
        .collect();
    let mut endpoint = Vec::new();
    // Daily slices make the query bounded; never accept a possible 100k truncation.
    // Domain matching includes subdomains at a label boundary, never substring matches.
    let domain_json = serde_json::to_string(&domains)?;
    for day in 0..if domains.is_empty() { 0 } else { 30 } {
        let from = start + chrono::Duration::days(day);
        let to = from + chrono::Duration::days(1);
        let query = format!(
            r#"let domains=dynamic({domain_json});
let activity=DeviceNetworkEvents
| where Timestamp >= datetime({from}) and Timestamp < datetime({to})
| extend Domain=tolower(tostring(parse_url(iff(RemoteUrl contains '://',RemoteUrl,strcat('https://',RemoteUrl))).Host))
| mv-apply CatalogDomain=domains to typeof(string) on (where Domain == CatalogDomain or Domain endswith strcat('.',CatalogDomain))
| distinct Timestamp, DeviceId, DeviceName, ReportId, InitiatingProcessAccountObjectId, InitiatingProcessAccountUpn, Domain
| summarize Connections=count(), FirstSeen=min(Timestamp), LastSeen=max(Timestamp) by DeviceId, DeviceName, AccountObjectId=InitiatingProcessAccountObjectId, AccountUpn=InitiatingProcessAccountUpn, Domain;
activity
| join kind=leftouter (DeviceInfo | where Timestamp < datetime({to}) | summarize arg_max(Timestamp, AadDeviceId, OSPlatform, ExposureLevel, OnboardingStatus) by DeviceId | project DeviceId, AadDeviceId, OSPlatform, ExposureLevel, OnboardingStatus) on DeviceId
| project DeviceId, DeviceName, AccountObjectId, AccountUpn, Domain, Connections, FirstSeen, LastSeen, AadDeviceId, OSPlatform, ExposureLevel, OnboardingStatus"#,
            from = from.to_rfc3339(),
            to = to.to_rfc3339()
        );
        let result = graph
            .hunt(
                &query,
                &format!("{}/{}", start.to_rfc3339(), end.to_rfc3339()),
            )
            .await?;
        let rows = result["results"]
            .as_array()
            .context("Endpoint hunting results missing")?;
        ensure!(
            rows.len() < 100_000 && result.get("@odata.nextLink").is_none(),
            "Endpoint query may be truncated; accepted evidence retained"
        );
        endpoint.extend(rows.iter().cloned());
    }
    let value = json!({"Id":SOURCE,"SchemaVersion":2,"WindowStart":start.to_rfc3339(),"WindowEnd":end.to_rfc3339(),"ObservedAt":Utc::now().to_rfc3339(),"Streams":stream_count,"Catalog":catalog,"Selection":selected,"Apps":apps,"Endpoint":endpoint});
    validate(&value)?;
    Ok(value)
}
/// Exact directory IDs take precedence; a supplied unknown ID never falls back
/// to another person's UPN. Duplicate UPNs remain ambiguous.
struct UserIndex<'a> {
    ids: BTreeMap<String, Option<&'a Value>>,
    upns: BTreeMap<String, Option<&'a Value>>,
}
impl<'a> UserIndex<'a> {
    fn new(users: &'a [Value]) -> Self {
        let mut index = Self {
            ids: BTreeMap::new(),
            upns: BTreeMap::new(),
        };
        for user in users {
            for (map, field) in [
                (&mut index.ids, "Id"),
                (&mut index.upns, "UserPrincipalName"),
            ] {
                let value = key(user, field);
                if !value.is_empty() {
                    map.entry(value)
                        .and_modify(|v| *v = None)
                        .or_insert(Some(user));
                }
            }
        }
        index
    }
    fn resolve(&self, id: &str, upn: &str) -> (Option<&'a Value>, &'static str) {
        let (map, key, basis) = if id.is_empty() {
            (&self.upns, upn.trim().to_lowercase(), "Exact UPN")
        } else {
            (&self.ids, id.to_lowercase(), "Directory ID")
        };
        match map.get(&key) {
            Some(Some(user)) => (Some(*user), basis),
            Some(None) => (None, "Ambiguous"),
            None => (None, "Unmatched"),
        }
    }
}
#[cfg(test)]
fn resolve<'a>(users: &'a [Value], id: &str, upn: &str) -> (Option<&'a Value>, &'static str) {
    UserIndex::new(users).resolve(id, upn)
}
fn organization(user: Option<&Value>) -> Value {
    let null = Value::Null;
    let u = user.unwrap_or(&null);
    let mut chain: Vec<_> = u
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let level = k
                .strip_prefix("WorkdayManagementChain")?
                .parse::<u32>()
                .ok()?;
            let name = v.as_str()?.trim();
            (!name.is_empty() && name != "no-mgmt-chain").then_some((level, name))
        })
        .collect();
    chain.sort_by_key(|(level, _)| *level);
    json!({"user_id":u["Id"],"upn":u["UserPrincipalName"],"display_name":u["DisplayName"],"business_unit":u["WorkdayBusinessLineCodeName"],"cost_center":u["WorkdayCostCenterCodeName"],"department":u["Department"],"manager":u["Manager"],"management_chain":chain.iter().map(|(_,name)|name).collect::<Vec<_>>()})
}

pub fn project(bundle: &Value, users: &[Value], enterprise: &[Value], signins: &[Value]) -> Value {
    project_endpoints(
        bundle,
        array(bundle, "Endpoint").to_vec(),
        users,
        enterprise,
        signins,
        None,
    )
    .expect("in-memory projection has no fallible observation sink")
}

type ObservationSink<'a> = Option<&'a mut (dyn FnMut(Value) -> Result<(), std::io::Error> + Send)>;
fn project_endpoints(
    bundle: &Value,
    endpoint: Vec<Value>,
    users: &[Value],
    enterprise: &[Value],
    signins: &[Value],
    mut sink: ObservationSink<'_>,
) -> Result<Value, sqlx::Error> {
    let user_index = UserIndex::new(users);
    let mut endpoint_domains: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    for (index, row) in endpoint.iter().enumerate() {
        if let Some(domain) = host(text(row, "Domain")) {
            let mut suffix = domain.as_str();
            loop {
                endpoint_domains
                    .entry(suffix.into())
                    .or_default()
                    .push(index);
                match suffix.split_once('.') {
                    Some((_, rest)) => suffix = rest,
                    None => break,
                }
            }
        }
    }
    let mut apps = Vec::new();
    let mut observations = Vec::new();
    let mut grouped: BTreeMap<String, Vec<&Value>> = BTreeMap::new();
    let auth: BTreeMap<_, _> = signins
        .iter()
        .map(|s| ((key(s, "UserId"), key(s, "AppId")), s))
        .collect();
    // Normalize the enterprise catalog once: all-category discovery can contain
    // thousands of apps, so do not reparse every Entra URL for every app.
    let mut lookup: BTreeMap<(u8, String), Vec<usize>> = BTreeMap::new();
    for (index, app) in enterprise.iter().enumerate() {
        for (kind, value) in [(0, key(app, "AppId")), (2, key(app, "DisplayName"))] {
            if !value.is_empty() {
                lookup.entry((kind, value)).or_default().push(index);
            }
        }
        for domain in ["Homepage", "SamlSignOnUrl"]
            .iter()
            .filter_map(|k| host(text(app, k)))
            .collect::<BTreeSet<_>>()
        {
            lookup.entry((1, domain)).or_default().push(index);
        }
    }
    for a in array(bundle, "Apps") {
        grouped.entry(text(a, "id").into()).or_default().push(a);
    }
    let mut uses = vec![0usize; endpoint.len()];
    let mut app_endpoints = BTreeMap::new();
    for (id, sources) in &grouped {
        let indices: BTreeSet<_> = sources
            .iter()
            .flat_map(|a| array(a, "domains"))
            .filter_map(Value::as_str)
            .filter_map(host)
            .flat_map(|d| endpoint_domains.get(&d).into_iter().flatten().copied())
            .collect();
        for &index in &indices {
            uses[index] += 1;
        }
        app_endpoints.insert(id.clone(), indices);
    }
    drop(endpoint_domains);
    // Keep a summary once while building the report. Move it into its final
    // application observation; only genuine multi-app matches need a copy.
    let mut endpoint: Vec<Option<Value>> = endpoint
        .into_iter()
        .enumerate()
        .map(|(index, row)| (uses[index] > 0).then_some(row))
        .collect();
    for (id, sources) in grouped {
        let first = sources[0];
        let domains: BTreeSet<_> = sources
            .iter()
            .flat_map(|a| array(a, "domains"))
            .filter_map(Value::as_str)
            .filter_map(host)
            .collect();
        // Domain matches are candidates, never silently approved mappings. A
        // unique explicit application client ID, when present, is authoritative.
        let explicit: BTreeSet<_> = sources
            .iter()
            .map(|a| key(a, "EntraAppId"))
            .filter(|s| !s.is_empty())
            .collect();
        let indices: BTreeSet<usize> = explicit
            .iter()
            .flat_map(|id| lookup.get(&(0, id.clone())).into_iter().flatten().copied())
            .chain(domains.iter().flat_map(|domain| {
                lookup
                    .get(&(1, domain.clone()))
                    .into_iter()
                    .flatten()
                    .copied()
            }))
            .collect();
        let links: Vec<_> = indices.iter().map(|i| &enterprise[*i]).collect();
        let app_ids: BTreeSet<_> = links
            .iter()
            .map(|a| key(a, "AppId"))
            .filter(|s| !s.is_empty())
            .collect();
        let basis = if links.is_empty() {
            "Unmatched"
        } else if app_ids.len() > 1 {
            "Ambiguous"
        } else if explicit.len() == 1 && app_ids == explicit {
            "Application ID"
        } else {
            "Domain candidate"
        };
        let mut people: BTreeMap<String, Value> = BTreeMap::new();
        for source in &sources {
            for u in array(source, "Users") {
                let identifier = text(u, "userIdentifier").trim();
                let uid = uuid::Uuid::parse_str(identifier)
                    .ok()
                    .map(|v| v.to_string());
                let (user, status) = user_index.resolve(
                    uid.as_deref().unwrap_or(""),
                    if uid.is_none() { identifier } else { "" },
                );
                let pkey = user
                    .map(|v| key(v, "Id"))
                    .unwrap_or_else(|| format!("unmatched:{}", identifier.to_lowercase()));
                let p = people.entry(pkey).or_insert_with(||json!({"app_id":id,"application":first["displayName"],"reported_identity":identifier,"identity_match":status,"organization":organization(user),"cloud_apps":false,"endpoint":[],"authentication":null}));
                p["cloud_apps"] = json!(true);
            }
        }
        let endpoint_indices = app_endpoints.remove(&id).unwrap_or_default();
        for index in endpoint_indices {
            let e = endpoint[index]
                .as_ref()
                .expect("unconsumed endpoint association");
            let associated = !text(e, "AssociatedUserId").is_empty();
            let (user, direct_status) = user_index.resolve(
                if associated {
                    text(e, "AssociatedUserId")
                } else {
                    text(e, "AccountObjectId")
                },
                text(e, "AccountUpn"),
            );
            let status = if associated && user.is_some() {
                "Device registration association"
            } else {
                direct_status
            };
            let pkey = user.map(|v| key(v, "Id")).unwrap_or_else(|| {
                format!("endpoint:{}:{}", text(e, "DeviceId"), key(e, "AccountUpn"))
            });
            let p=people.entry(pkey).or_insert_with(||json!({"app_id":id,"application":first["displayName"],"reported_identity":e["AccountUpn"],"identity_match":status,"organization":organization(user),"cloud_apps":false,"endpoint":[],"authentication":null}));
            uses[index] -= 1;
            let evidence = if uses[index] == 0 {
                endpoint[index].take().unwrap()
            } else {
                e.clone()
            };
            p["endpoint"].as_array_mut().unwrap().push(evidence);
            if associated {
                p["device_association"] = json!(true);
            } else if user.is_some() {
                p["direct_endpoint_user"] = json!(true);
                p["identity_match"] = json!(status);
            }
        }
        for person in people.values_mut() {
            let uid = key(&person["organization"], "user_id");
            if !uid.is_empty()
                && app_ids.len() == 1
                && bundle["AuthenticationAvailable"] == true
                && (person["device_association"] != true
                    || person["cloud_apps"] == true
                    || person["direct_endpoint_user"] == true)
            {
                let matching = auth.get(&(uid, app_ids.first().unwrap().clone()));
                person["authentication"] = json!({"basis":basis,"candidate":basis!="Application ID","events":matching.map_or(0,|s|s["Count"].as_u64().unwrap_or(0)),"successful":matching.map_or(0,|s|s["SuccessfulCount"].as_u64().unwrap_or(0)),"last_seen":matching.and_then(|s|s["LastSeen"].as_str())});
            }
        }
        let scores: BTreeSet<_> = sources
            .iter()
            .filter_map(|a| a["riskScore"].as_i64())
            .collect();
        let tags: BTreeSet<_> = sources
            .iter()
            .flat_map(|a| array(a, "tags"))
            .filter_map(Value::as_str)
            .collect();
        // Identities are represented once in observations. Returning the raw
        // stream Users arrays duplicates them in memory and in every response.
        let streams: Vec<Value> = sources
            .iter()
            .map(|source| {
                Value::Object(
                    source
                        .as_object()
                        .into_iter()
                        .flatten()
                        .filter(|(key, _)| key.as_str() != "Users")
                        .map(|(key, value)| (key.clone(), value.clone()))
                        .collect(),
                )
            })
            .collect();
        let catalog_candidates: Vec<_> = lookup.get(&(2,key(first,"displayName"))).into_iter().flatten()
            .filter(|i|!indices.contains(i)).map(|i| { let a=&enterprise[*i];json!({"id":a["ServicePrincipalId"],"name":a["DisplayName"],"basis":"Exact name candidate"}) }).collect();
        apps.push(json!({"id":id,"name":first["displayName"],"category":first["category"],"domains":domains,"risk_score":if scores.len()==1{scores.first().copied()}else{None},"risk_conflict":scores.len()>1,"tags":tags,"entra_match":basis,"entra_applications":links.iter().map(|a|json!({"id":a["ServicePrincipalId"],"app_id":a["AppId"],"name":a["DisplayName"]})).collect::<Vec<_>>(),"users":people.values().filter(|p|!p["organization"]["user_id"].is_null()).count(),"unresolved":people.values().filter(|p|p["organization"]["user_id"].is_null()).count(),"streams":streams}));
        apps.last_mut().unwrap()["catalog_candidates"] = json!(catalog_candidates);
        apps.last_mut().unwrap()["categories"] = json!(sources
            .iter()
            .map(|a| text(a, "category"))
            .filter(|c| !c.is_empty())
            .collect::<BTreeSet<_>>());
        if let Some(write) = sink.as_mut() {
            for person in people.into_values() {
                write(person).map_err(|_| {
                    sqlx::Error::Protocol("Security evidence could not be encoded".into())
                })?;
            }
        } else {
            observations.extend(people.into_values());
        }
    }
    let mut result = json!({"directory":users.iter().map(|u|organization(Some(u))).collect::<Vec<_>>(),"window_start":bundle["WindowStart"],"window_end":bundle["WindowEnd"],"observed_at":bundle["ObservedAt"],"authentication_window":bundle["AuthenticationWindow"],"coverage":"Cloud Apps discovery streams and Defender-managed endpoints. Network observations do not prove authentication or upload. Domain links are candidates; no observed Entra sign-in does not establish unsanctioned use. Cloud Apps uses a rolling 30-day upstream window; authentication is limited to the intersection with accepted Entra evidence."});
    result["apps"] = Value::Array(apps);
    result["observations"] = Value::Array(observations);
    Ok(result)
}

#[derive(Clone, Default, serde::Deserialize)]
pub struct ReportQuery {
    view: Option<String>,
    evidence_key: Option<String>,
    page: Option<usize>,
    revision: Option<String>,
    summary_ids: Option<String>,
}
impl ReportQuery {
    fn view(&self) -> &str {
        self.view.as_deref().unwrap_or("full")
    }
    fn validate(&self) -> bool {
        match self.view() {
            "full" | "summary" => {
                self.evidence_key.is_none()
                    && self.page.is_none()
                    && self.revision.is_none()
                    && self.summary_ids.is_none()
            }
            "endpoint" => {
                self.summary_ids.as_ref().is_none_or(|ids| {
                    let ids: Vec<_> = ids.split(',').collect();
                    !ids.is_empty()
                        && ids.len() <= 25
                        && ids
                            .iter()
                            .all(|id| id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit()))
                        && ids.iter().collect::<BTreeSet<_>>().len() == ids.len()
                }) && self.page.is_some_and(|p| (1..=100_000).contains(&p))
                    && self
                        .evidence_key
                        .as_deref()
                        .is_some_and(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
                    && self
                        .revision
                        .as_deref()
                        .is_some_and(|s| s.len() == 32 && s.bytes().all(|b| b.is_ascii_hexdigit()))
            }
            _ => false,
        }
    }
}

pub(crate) async fn generation(connection: &mut PgConnection) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT md5(coalesce(jsonb_agg(jsonb_build_array(d.id,d.imported_at,d.sha256,d.metadata,d.source_completed_at,c.last_error) ORDER BY d.id)::text,'')) FROM source_documents d LEFT JOIN source_connections c ON c.id=d.id WHERE d.id IN ('users','enterprise','access','shadow_ai','defender_cloud_apps','defender_endpoint','entra_devices')"))
        .fetch_one(connection).await
}

pub async fn report(
    State(app): State<App>,
    headers: HeaderMap,
    Query(query): Query<ReportQuery>,
) -> ApiResult<Response> {
    crate::permissions::require(&app, &headers, "evidence.read").await?;
    if !query.validate() {
        return Err(crate::ApiError(
            StatusCode::BAD_REQUEST,
            "Invalid security evidence view or page.".into(),
        ));
    }
    let permissions = crate::permissions::effective(&app, &headers).await?;
    let portfolio_access = permissions["permissions"]
        .as_array()
        .is_some_and(|p| p.iter().any(|v| v == "portfolio.read"));
    let can_select = !app.read_only
        && permissions["permissions"]
            .as_array()
            .is_some_and(|p| p.iter().any(|v| v == "portfolio.write"));
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='30s'"))
        .execute(&mut *tx)
        .await?;
    // One bounded serialized response, keyed by workspace, effective read/write
    // capabilities and the exact accepted generations. No TTL can hide a new
    // collection, selection, portfolio edit or source failure. Concurrent same-
    // generation requests reuse bytes instead of building duplicate inventories.
    type Cached = (Value, Option<DateTime<Utc>>, Bytes);
    static CACHE: tokio::sync::Mutex<Option<Cached>> = tokio::sync::Mutex::const_new(None);
    let generation = generation(&mut tx).await?;
    let assets: String = if portfolio_access {
        sqlx::query_scalar(&crate::tenants::sql("SELECT md5(coalesce(jsonb_agg(jsonb_build_array(id,version,updated_at) ORDER BY id)::text,'')) FROM assets"))
            .fetch_one(&mut *tx).await?
    } else {
        String::new()
    };
    if query
        .revision
        .as_ref()
        .is_some_and(|revision| revision != &generation)
    {
        return Err(crate::ApiError(
            StatusCode::CONFLICT,
            "Evidence changed. Refresh the report before opening details.".into(),
        ));
    }
    if query.view() == "endpoint" && query.summary_ids.is_none() {
        if let Some((total, ids)) = crate::shadow_detail_refs::lookup(
            &mut tx,
            &generation,
            query.evidence_key.as_deref().unwrap_or_default(),
            query.page.unwrap_or(1),
        )
        .await?
        {
            let rows = crate::endpoint_projection::page(&mut tx, &ids).await?;
            if rows.len() != ids.len() {
                return Err(crate::ApiError(
                    StatusCode::CONFLICT,
                    "Evidence changed. Refresh the report before opening details.".into(),
                ));
            }
            tx.commit().await?;
            return Ok(Json(json!({"rows":rows,"total":total,"page":query.page,"page_size":25,"evidence_revision":generation})).into_response());
        }
    }
    if let Some(ids) = &query.summary_ids {
        let ids: Vec<String> = ids.split(',').map(str::to_owned).collect();
        let rows = crate::endpoint_projection::page(&mut tx, &ids).await?;
        if rows.len() != ids.len() {
            return Err(crate::ApiError(
                StatusCode::CONFLICT,
                "Evidence changed. Refresh the report before opening details.".into(),
            ));
        }
        tx.commit().await?;
        return Ok(Json(
            json!({"rows":rows,"page":query.page,"page_size":25,"evidence_revision":generation}),
        )
        .into_response());
    }
    let key = json!([
        crate::tenants::workspace_key("DSUS"),
        portfolio_access,
        can_select,
        generation,
        assets,
        if portfolio_access {
            crate::shadow_relationships::generation(&mut tx).await?
        } else {
            String::new()
        },
        selection(&mut tx).await?,
        query.view(),
        query.evidence_key,
        query.page
    ]);
    let mut cache = CACHE.lock().await;
    if let Some((accepted, expires, bytes)) = &*cache {
        if *accepted == key && cache_is_current(*expires, Utc::now()) {
            let bytes = bytes.clone();
            tx.commit().await?;
            return Ok(report_response(bytes, &headers));
        }
    }
    let _permit = READ_BUDGET
        .acquire()
        .await
        .map_err(|_| sqlx::Error::PoolClosed)?;
    let encode_error = |_| {
        crate::ApiError(
            StatusCode::INTERNAL_SERVER_ERROR,
            "Security evidence could not be encoded.".into(),
        )
    };
    let mut encoder = ReportEncoder::for_query(query.clone()).map_err(encode_error)?;
    let mut result = load_inner(
        &mut tx,
        None,
        None,
        portfolio_access,
        Some(&mut |row| encoder.observe(row)),
        true,
    )
    .await?;
    report_phase("loaded");
    result["can_select"] = json!(can_select);
    if query.view() != "full" {
        result["evidence_revision"] = json!(generation);
    }
    if query.view() == "endpoint" && !encoder.detail_found {
        return Err(crate::ApiError(
            StatusCode::NOT_FOUND,
            "Evidence row is no longer available. Refresh the report.".into(),
        ));
    }
    let expires = cache_expiration(&result);
    let references = std::mem::take(&mut encoder.references);
    let bytes = Bytes::from(encoder.finish(result).map_err(encode_error)?);
    report_phase("encoded");
    tx.commit().await?;
    if !crate::shadow_detail_refs::publish(&app.pool, &generation, &references).await? {
        return Err(crate::ApiError(
            StatusCode::CONFLICT,
            "Evidence changed while the report was built. Refresh the report.".into(),
        ));
    }
    // Keep the cache bounded even if a future projection returns a huge report.
    *cache = (bytes.len() <= 64 * 1024 * 1024).then(|| (key, expires, bytes.clone()));
    Ok(report_response(bytes, &headers))
}

// Accepted generations and permission/decision keys invalidate data changes. The
// only time-driven change is Collected becoming Stale after 24 hours. Rebuilding
// unchanged, already-stale evidence every minute repeats the entire daily fold.
pub(crate) fn cache_expiration(report: &Value) -> Option<DateTime<Utc>> {
    (report["status"] == "Collected")
        .then(|| DateTime::parse_from_rfc3339(text(report, "observed_at")).ok())
        .flatten()
        .map(|at| at.with_timezone(&Utc) + chrono::Duration::hours(24))
}

pub(crate) fn cache_is_current(expires: Option<DateTime<Utc>>, now: DateTime<Utc>) -> bool {
    expires.is_none_or(|expires| now < expires)
}

// Consume each completed subtree while encoding, so the JSON response does not
// coexist with a second full in-memory evidence tree. Scalar escaping and number
// formatting remain serde_json's; object/array order and all fields are retained.
fn write_json_owned(value: Value, bytes: &mut impl Write) -> Result<(), std::io::Error> {
    match value {
        Value::Array(rows) => {
            bytes.write_all(b"[")?;
            for (index, row) in rows.into_iter().enumerate() {
                if index > 0 {
                    bytes.write_all(b",")?;
                }
                write_json_owned(row, bytes)?;
            }
            bytes.write_all(b"]")?;
        }
        Value::Object(fields) => {
            bytes.write_all(b"{")?;
            for (index, (key, value)) in fields.into_iter().enumerate() {
                if index > 0 {
                    bytes.write_all(b",")?;
                }
                serde_json::to_writer(&mut *bytes, &key)?;
                bytes.write_all(b":")?;
                write_json_owned(value, bytes)?;
            }
            bytes.write_all(b"}")?;
        }
        scalar => serde_json::to_writer(bytes, &scalar)?,
    }
    Ok(())
}
#[cfg(test)]
fn encode_report(value: Value) -> Result<Vec<u8>, std::io::Error> {
    let gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    let mut bytes = std::io::BufWriter::with_capacity(64 * 1024, gzip);
    write_json_owned(value, &mut bytes)?;
    bytes.into_inner().map_err(|e| e.into_error())?.finish()
}

// A row key is scoped to the accepted generation, not a directory identity.
// Unresolved endpoint actors may share a UPN but belong to different devices.
fn observation_key(row: &Value) -> String {
    let identity = json!([
        row["app_id"],
        row["organization"]["user_id"],
        row["reported_identity"],
        row["identity_match"],
        if row["organization"]["user_id"].is_null() {
            row["endpoint"][0]["DeviceId"].clone()
        } else {
            Value::Null
        }
    ]);
    format!("{:x}", Sha256::digest(identity.to_string().as_bytes()))
}

fn compact_observation(mut row: Value) -> std::io::Result<Value> {
    row["evidence_key"] = json!(observation_key(&row));
    row["organization_id"] = row["organization"]["user_id"].clone();
    if let Some(fields) = row.as_object_mut() {
        fields.remove("organization");
        fields.remove("application");
    }
    let endpoints = row
        .as_object_mut()
        .and_then(|r| r.remove("endpoint"))
        .and_then(|v| {
            if let Value::Array(rows) = v {
                Some(rows)
            } else {
                None
            }
        })
        .unwrap_or_default();
    row["endpoint_summary_count"] = json!(endpoints.len());
    let mut devices: BTreeMap<String, Value> = BTreeMap::new();
    for endpoint in endpoints {
        let key = json!([endpoint["DeviceId"], endpoint["ExposureLevel"]]).to_string();
        let entry=devices.entry(key).or_insert_with(||json!({"DeviceId":endpoint["DeviceId"],"ExposureLevel":endpoint["ExposureLevel"],"ObservationCount":0}));
        let count = entry["ObservationCount"]
            .as_u64()
            .unwrap_or(0)
            .checked_add(endpoint["ObservationCount"].as_u64().unwrap_or(1))
            .ok_or_else(|| std::io::Error::other("Endpoint observation count overflow"))?;
        entry["ObservationCount"] = json!(count);
    }
    row["endpoint"] = Value::Array(devices.into_values().collect());
    Ok(row)
}

const SUMMARY_COLUMNS: &[&str] = &[
    "app_id",
    "organization_id",
    "reported_identity",
    "identity_match",
    "cloud_apps",
    "device_association",
    "direct_endpoint_user",
    "authentication",
    "evidence_key",
    "endpoint_summary_count",
    "endpoint",
];

fn compact_values(row: Value) -> std::io::Result<Value> {
    let mut row = compact_observation(row)?;
    if let Some(endpoints) = row["endpoint"].as_array_mut() {
        for endpoint in endpoints {
            *endpoint = json!([
                endpoint["DeviceId"],
                endpoint["ExposureLevel"],
                endpoint["ObservationCount"]
            ]);
        }
    }
    let fields = row
        .as_object_mut()
        .ok_or_else(|| std::io::Error::other("Expected observation object"))?;
    Ok(Value::Array(
        SUMMARY_COLUMNS
            .iter()
            .map(|key| fields.remove(*key).unwrap_or(Value::Null))
            .collect(),
    ))
}

struct ReportEncoder {
    writer: std::io::BufWriter<flate2::write::GzEncoder<Vec<u8>>>,
    has_observations: bool,
    query: ReportQuery,
    detail_count: usize,
    detail_found: bool,
    references: Vec<crate::shadow_detail_refs::Reference>,
}
impl ReportEncoder {
    #[cfg(test)]
    fn new() -> std::io::Result<Self> {
        Self::for_query(ReportQuery::default())
    }
    fn for_query(query: ReportQuery) -> std::io::Result<Self> {
        let mut writer = std::io::BufWriter::with_capacity(
            64 * 1024,
            flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast()),
        );
        writer.write_all(if query.view() == "endpoint" {
            b"{\"rows\":["
        } else {
            b"{\"observations\":["
        })?;
        Ok(Self {
            writer,
            has_observations: false,
            query,
            detail_count: 0,
            detail_found: false,
            references: Vec::new(),
        })
    }
    fn observe(&mut self, mut row: Value) -> std::io::Result<()> {
        if let Some(ids) = array(&row, "endpoint")
            .iter()
            .map(|e| e["SummaryId"].as_str().map(str::to_owned))
            .collect::<Option<Vec<_>>>()
        {
            self.references.push(crate::shadow_detail_refs::Reference {
                evidence_key: observation_key(&row),
                summary_ids: ids,
            });
        }
        match self.query.view() {
            "summary" => row = compact_values(row)?,
            "endpoint" => {
                if self.query.evidence_key.as_deref() != Some(&observation_key(&row)) {
                    return Ok(());
                }
                self.detail_found = true;
                let rows = row
                    .as_object_mut()
                    .and_then(|r| r.remove("endpoint"))
                    .and_then(|v| {
                        if let Value::Array(rows) = v {
                            Some(rows)
                        } else {
                            None
                        }
                    })
                    .unwrap_or_default();
                self.detail_count = rows.len();
                let offset = (self.query.page.unwrap_or(1) - 1) * 25;
                for row in rows.into_iter().skip(offset).take(25) {
                    self.write_row(row)?;
                }
                return Ok(());
            }
            _ => {}
        }
        self.write_row(row)
    }
    fn write_row(&mut self, row: Value) -> std::io::Result<()> {
        if self.has_observations {
            self.writer.write_all(b",")?;
        }
        self.has_observations = true;
        write_json_owned(row, &mut self.writer)
    }
    fn finish(mut self, mut metadata: Value) -> std::io::Result<Vec<u8>> {
        self.writer.write_all(b"]")?;
        if self.query.view() == "endpoint" {
            metadata = json!({"total":self.detail_count,"page":self.query.page,"page_size":25,"evidence_revision":metadata["evidence_revision"]});
        } else if self.query.view() == "summary" {
            metadata["endpoint_detail_mode"] = json!("paged");
            metadata["summary_schema_version"] = json!(1);
            metadata["observation_columns"] = json!(SUMMARY_COLUMNS);
            metadata["unknown_organization"] = organization(None);
        }
        let Value::Object(fields) = metadata else {
            return Err(std::io::Error::other("Report metadata must be an object"));
        };
        for (key, value) in fields {
            if key == "observations" {
                continue;
            }
            self.writer.write_all(b",")?;
            serde_json::to_writer(&mut self.writer, &key)?;
            self.writer.write_all(b":")?;
            write_json_owned(value, &mut self.writer)?;
        }
        self.writer.write_all(b"}")?;
        self.writer
            .into_inner()
            .map_err(|e| e.into_error())?
            .finish()
    }
}

fn accepts_gzip(headers: &HeaderMap) -> bool {
    headers
        .get_all(axum::http::header::ACCEPT_ENCODING)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .any(|entry| {
            let mut parts = entry.trim().split(';');
            parts
                .next()
                .is_some_and(|s| s.trim().eq_ignore_ascii_case("gzip"))
                && parts.all(|p| {
                    p.trim().split_once('=').is_none_or(|(k, v)| {
                        !k.trim().eq_ignore_ascii_case("q")
                            || v.trim().parse::<f32>().is_ok_and(|q| q > 0.0 && q <= 1.0)
                    })
                })
        })
}
fn report_response(bytes: Bytes, headers: &HeaderMap) -> Response {
    let gzip = accepts_gzip(headers);
    let body = if gzip {
        axum::body::Body::from(bytes)
    } else {
        // Identity-only clients receive the same JSON in bounded chunks; never
        // allocate the entire uncompressed response alongside the report cache.
        let decoder = flate2::read::GzDecoder::new(std::io::Cursor::new(bytes));
        axum::body::Body::from_stream(futures_util::stream::try_unfold(
            decoder,
            |mut decoder| async move {
                let mut chunk = vec![0u8; 64 * 1024];
                let n = decoder.read(&mut chunk)?;
                chunk.truncate(n);
                Ok::<_, std::io::Error>((n > 0).then_some((Bytes::from(chunk), decoder)))
            },
        ))
    };
    let mut response = body.into_response();
    let h = response.headers_mut();
    h.insert(
        axum::http::header::CONTENT_TYPE,
        "application/json".parse().unwrap(),
    );
    h.insert(
        axum::http::header::CACHE_CONTROL,
        "no-store".parse().unwrap(),
    );
    h.insert(axum::http::header::VARY, "Accept-Encoding".parse().unwrap());
    if gzip {
        h.insert(
            axum::http::header::CONTENT_ENCODING,
            "gzip".parse().unwrap(),
        );
    }
    response
}

// Reuse the same tenant-local projection for the report and user Applications.
pub async fn load(
    connection: &mut sqlx::PgConnection,
    tenant: Option<&str>,
    user: Option<&str>,
    portfolio_access: bool,
) -> Result<Value, sqlx::Error> {
    // User projections exclude the full app catalog and use scoped observations.
    // They must not queue behind a cold full-dashboard build.
    let budget = if user.is_some() {
        &USER_READ_BUDGET
    } else {
        &READ_BUDGET
    };
    let _permit = budget
        .acquire()
        .await
        .map_err(|_| sqlx::Error::PoolClosed)?;
    load_inner(connection, tenant, user, portfolio_access, None, true).await
}
// Dashboard counts consume each observation once. Never retain endpoint payloads
// or sign-in history just to count people; share the report's memory budget.
pub(crate) async fn dashboard_evidence(
    connection: &mut PgConnection,
) -> Result<(Value, BTreeMap<String, BTreeSet<String>>), sqlx::Error> {
    let _permit = READ_BUDGET
        .acquire()
        .await
        .map_err(|_| sqlx::Error::PoolClosed)?;
    let mut people: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    let report = load_inner(
        connection,
        None,
        None,
        false,
        Some(&mut |row| {
            if let (Some(app), Some(user)) = (
                row["app_id"].as_str(),
                row["organization"]["user_id"].as_str(),
            ) {
                people
                    .entry(app.to_owned())
                    .or_default()
                    .insert(user.to_ascii_lowercase());
            }
            Ok(())
        }),
        false,
    )
    .await?;
    Ok((report, people))
}
// Only explicit client-ID and exact domain candidates participate in sign-in
// correlation. Name-only catalog suggestions do not establish authentication.
fn authentication_app_ids(bundle: &Value, enterprise: &[Value]) -> Vec<String> {
    let explicit: BTreeSet<_> = array(bundle, "Apps")
        .iter()
        .map(|app| key(app, "EntraAppId"))
        .filter(|id| !id.is_empty())
        .collect();
    let domains: BTreeSet<_> = array(bundle, "Apps")
        .iter()
        .flat_map(|app| array(app, "domains"))
        .filter_map(Value::as_str)
        .filter_map(host)
        .collect();
    enterprise
        .iter()
        .filter(|app| {
            explicit.contains(&key(app, "AppId"))
                || ["Homepage", "SamlSignOnUrl"]
                    .iter()
                    .filter_map(|field| host(text(app, field)))
                    .any(|domain| domains.contains(&domain))
        })
        .map(|app| key(app, "AppId"))
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

async fn load_inner(
    connection: &mut PgConnection,
    tenant: Option<&str>,
    user: Option<&str>,
    portfolio_access: bool,
    sink: ObservationSink<'_>,
    include_authentication: bool,
) -> Result<Value, sqlx::Error> {
    let receipts:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',d.id,'collected_at',d.source_completed_at,'metadata',d.metadata,'last_error',c.last_error) FROM source_documents d LEFT JOIN source_connections c ON c.id=d.id WHERE d.id IN ('users','enterprise','access','shadow_ai','defender_cloud_apps','defender_endpoint','entra_devices')")).fetch_all(&mut *connection).await?;
    let tenant = tenant.unwrap_or_else(|| {
        receipts
            .iter()
            .find(|r| r["id"] == "users")
            .and_then(|r| r["metadata"]["tenant_id"].as_str())
            .unwrap_or_default()
    });
    let bundle = crate::defender::bundle(connection, tenant, user, true).await?;
    report_phase("bundle");
    // Fetch only fields used by this report; enterprise and directory records
    // also carry large unrelated relationship and entitlement payloads.
    let enterprise:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('ServicePrincipalId',data->'ServicePrincipalId','AppId',data->'AppId','DisplayName',data->'DisplayName','Homepage',data->'Homepage','SamlSignOnUrl',data->'SamlSignOnUrl') FROM source_entity_current WHERE tenant_id=$1 AND source_id='enterprise' AND collection='Resources'"))
        .bind(tenant).fetch_all(&mut *connection).await?;
    let mut bundle = bundle;
    let device_ids: Vec<String> = array(&bundle, "Endpoint")
        .iter()
        .map(|e| key(e, "AadDeviceId"))
        .filter(|id| !id.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let devices:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT r.data FROM source_device_profiles r JOIN source_documents d ON d.id=r.source_id WHERE r.retired_at IS NULL AND r.source_id='entra_devices' AND r.collection='Resources' AND r.tenant_id=$1 AND lower(r.data->>'DeviceId')=ANY($2) AND d.metadata->>'collection_status'='Complete'"))
        .bind(tenant).bind(&device_ids).fetch_all(&mut *connection).await?;
    let device_index = crate::entra_devices::DeviceIndex::new(&devices);
    report_phase("directory");
    if let Some(endpoint) = bundle["Endpoint"].as_array_mut() {
        for row in endpoint {
            device_index.link_in_place(row);
        }
    }
    let identities: Vec<String> = array(&bundle, "Apps")
        .iter()
        .flat_map(|a| array(a, "Users"))
        .map(|u| key(u, "userIdentifier"))
        .chain(array(&bundle, "Endpoint").iter().flat_map(|e| {
            [
                key(e, "AccountObjectId"),
                key(e, "AccountUpn"),
                key(e, "AssociatedUserId"),
            ]
        }))
        .filter(|v| !v.is_empty())
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let users:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce((SELECT jsonb_object_agg(key,value) FROM jsonb_each(data) WHERE key IN ('Id','UserPrincipalName','DisplayName','WorkdayBusinessLineCodeName','WorkdayCostCenterCodeName','Department','Manager') OR key LIKE 'WorkdayManagementChain%'),'{}') FROM source_entity_current WHERE tenant_id=$1 AND source_id='users' AND collection='Users' AND (object_id=ANY($2) OR upn_key=ANY($2))"))
        .bind(tenant).bind(&identities).fetch_all(&mut *connection).await?;
    report_phase("device-associations");
    let access = receipts
        .iter()
        .find(|r| r["id"] == "access")
        .map(|r| &r["metadata"]);
    let parsed = |s: &str| DateTime::parse_from_rfc3339(s).ok();
    let overlap = access
        .filter(|m| {
            include_authentication
                && m["collection_status"] == "Complete"
                && m["UserActivityAvailable"] == true
                && text(m, "tenant_id") == tenant
        })
        .and_then(|m| {
            let from = parsed(text(m, "ThirtyDayWindowStartUtc"))?
                .max(parsed(text(&bundle, "WindowStart"))?);
            let to =
                parsed(text(m, "ThirtyDayWindowEndUtc"))?.min(parsed(text(&bundle, "WindowEnd"))?);
            (from < to).then_some((from, to))
        });
    let signins: Vec<Value> = if let Some((from, to)) = overlap {
        bundle["AuthenticationAvailable"] = json!(true);
        bundle["AuthenticationWindow"] = json!({"start":from,"end":to});
        let app_ids = authentication_app_ids(&bundle, &enterprise);
        // Whole days use maintained counters; only the two partial boundary days
        // read the narrow indexed event identities. Raw payloads are never replayed.
        sqlx::query_scalar(&crate::tenants::sql("WITH observations AS (SELECT user_id,app_id,event_count AS attempts,auth_successful_count AS successes,last_seen FROM source_signin_days WHERE tenant_id=$1 AND app_id=ANY($5) AND activity_date>left($2,10) AND activity_date<left($3,10) AND ($4::text IS NULL OR lower(user_id)=lower($4)) UNION ALL SELECT user_id,app_id,1,CASE WHEN error_code #>> '{}'='0' THEN 1 ELSE 0 END,occurred_at FROM source_signin_events WHERE tenant_id=$1 AND app_id=ANY($5) AND activity_date IN (left($2,10),left($3,10)) AND occurred_at::timestamptz>=$2::timestamptz AND occurred_at::timestamptz<$3::timestamptz AND ($4::text IS NULL OR lower(user_id)=lower($4))) SELECT jsonb_build_object('UserId',lower(user_id),'AppId',lower(app_id),'Count',sum(attempts),'SuccessfulCount',sum(successes),'LastSeen',max(last_seen)) FROM observations GROUP BY lower(user_id),lower(app_id)"))
            .bind(tenant).bind(from.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Micros,true)).bind(to.with_timezone(&Utc).to_rfc3339_opts(chrono::SecondsFormat::Micros,true)).bind(user).bind(&app_ids).fetch_all(&mut *connection).await?
    } else {
        vec![]
    };
    let endpoint = bundle
        .as_object_mut()
        .and_then(|object| object.remove("Endpoint"))
        .and_then(|v| match v {
            Value::Array(rows) => Some(rows),
            _ => None,
        })
        .unwrap_or_default();
    report_phase("devices-linked");
    let mut result = project_endpoints(&bundle, endpoint, &users, &enterprise, &signins, sink)?;
    report_phase("projected");
    let assets: Vec<Value> = if portfolio_access {
        sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'source',source,'management',management) FROM assets WHERE lower(source->>'tenant') IN (lower($1),lower($2))"))
            .bind(tenant).bind(crate::tenants::workspace_key(tenant)).fetch_all(&mut *connection).await?
    } else {
        vec![]
    };
    let catalog_complete = receipts.iter().any(|r| {
        r["id"] == "enterprise"
            && r["metadata"]["collection_status"] == "Complete"
            && r["metadata"]["collection_contract_version"].as_i64() == Some(2)
            && text(&r["metadata"], "tenant_id").eq_ignore_ascii_case(tenant)
    });
    classify(&mut result, &assets, catalog_complete, portfolio_access);
    let relationships = if portfolio_access {
        crate::shadow_relationships::load(connection).await?
    } else {
        vec![]
    };
    crate::shadow_relationships::apply(&mut result, &relationships, &enterprise, &assets);
    if user.is_none() {
        let selected = selection(connection).await?;
        let mut catalog = project(
            &json!({"Apps":catalog_records(&bundle)}),
            &[],
            &enterprise,
            &[],
        );
        classify(&mut catalog, &assets, catalog_complete, portfolio_access);
        crate::shadow_relationships::apply(&mut catalog, &relationships, &enterprise, &assets);
        let chosen = included(catalog_records(&bundle), &selected);
        let automatic = included(catalog_records(&bundle), &default_selection());
        let details: BTreeMap<&str, &Value> = array(&result, "apps")
            .iter()
            .rev()
            .map(|app| (text(app, "id"), app))
            .collect();
        for row in catalog["apps"].as_array_mut().into_iter().flatten() {
            let id = text(row, "id");
            let detail = details.get(id).copied();
            row["automatic"] = json!(automatic.contains(id));
            row["selected"] = json!(chosen.contains(text(row, "id")));
            row["category_selected"] =
                json!(array(row, "categories")
                    .iter()
                    .any(|c| array(&selected, "categories").contains(c)));
            row["evidence_status"] = json!(match (detail.is_some(), row["selected"] == true) {
                (true, true) => "Collected",
                (false, true) => "Pending collection",
                (true, false) => "Retained; removal pending",
                (false, false) => "Not selected",
            });
            row["users"] = detail.map(|a| a["users"].clone()).unwrap_or(Value::Null);
            row["stream_count"] = json!(array(row, "streams").len());
            row.as_object_mut().unwrap().remove("streams");
        }
        result["catalog"] = catalog["apps"].clone();
        result["catalog_complete"] = json!(bundle["SchemaVersion"] == 2);
        result["selection"] = selected;
        result["default_categories"] = json!(CATEGORIES);
        result["collected_selection"] = bundle["Selection"].clone();
    }
    result["endpoint_available"] = bundle["EndpointAvailable"].clone();
    result["endpoint_scope_current"] = bundle["EndpointScopeCurrent"].clone();
    result["endpoint_window_start"] = bundle["EndpointWindowStart"].clone();
    result["endpoint_window_end"] = bundle["EndpointWindowEnd"].clone();
    result["tenant_id"] = json!(tenant);
    result["sources"] = json!(receipts);
    result["status"] = json!(if bundle.is_null() {
        "Not collected"
    } else if receipts.iter().any(|r| ((r["id"] == SOURCE
        && bundle["EndpointAvailable"].is_null())
        || crate::defender::is_source(text(r, "id"))
        || r["id"] == crate::entra_devices::SOURCE)
        && !r["last_error"].is_null())
    {
        "Failed refresh — retained evidence"
    } else if bundle["EndpointAvailable"] == false {
        "Cloud Apps collected; Endpoint not collected"
    } else if bundle["EndpointScopeCurrent"] == false {
        "Cloud Apps collected; Endpoint refresh pending"
    } else if parsed(text(&bundle, "ObservedAt"))
        .is_some_and(|at| Utc::now().signed_duration_since(at).num_hours() >= 24)
    {
        "Stale"
    } else {
        "Collected"
    });
    if let Some(user) = user {
        result = for_user(&result, user);
    }
    Ok(result)
}

fn classify(report: &mut Value, assets: &[Value], catalog_complete: bool, portfolio_access: bool) {
    let mut names: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut principals: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut effective_names = Vec::with_capacity(assets.len());
    for (index, asset) in assets.iter().enumerate() {
        let source = &asset["source"];
        let management = &asset["management"];
        let name = crate::portfolio::effective(source, management, "name");
        if !name.trim().is_empty() {
            names
                .entry(name.trim().to_ascii_lowercase())
                .or_default()
                .push(index);
        }
        effective_names.push(name);
        if matches!(
            text(management, "mapping_status"),
            "Rejected" | "Not applicable"
        ) {
            continue;
        }
        let mapped = if management["mapping_status"] == "Accepted"
            || !array(management, "service_principal_ids").is_empty()
        {
            management
        } else {
            source
        };
        for id in array(mapped, "service_principal_ids")
            .iter()
            .filter_map(Value::as_str)
        {
            principals.entry(id.to_lowercase()).or_default().push(index);
        }
    }
    for app in report["apps"].as_array_mut().into_iter().flatten() {
        let ids: BTreeSet<_> = array(app, "entra_applications")
            .iter()
            .map(|a| key(a, "id"))
            .collect();
        let id_matches: BTreeSet<usize> = ids
            .iter()
            .filter_map(|id| principals.get(id))
            .flatten()
            .copied()
            .collect();
        let mut candidates = id_matches.clone();
        candidates.extend(
            names
                .get(&text(app, "name").trim().to_ascii_lowercase())
                .into_iter()
                .flatten()
                .copied(),
        );
        // Original portfolio ordering and ID-over-name match precedence are preserved.
        let links: Vec<Value> = candidates.into_iter().map(|index| {
            json!({"id":assets[index]["id"],"name":effective_names[index],
                "basis":if id_matches.contains(&index) {"Service principal mapping"} else {"Exact name candidate"}})
        }).collect();
        let category = if !links.is_empty() {
            "Portfolio"
        } else if !ids.is_empty() || !array(app, "catalog_candidates").is_empty() {
            "Catalog"
        } else if catalog_complete && portfolio_access {
            "Unsanctioned"
        } else {
            "Unknown"
        };
        app["inventory_category"] = json!(category);
        app["inventory_basis"] = json!(match category {
            "Portfolio" => "Portfolio association; review the match basis before treating a candidate as confirmed.",
            "Catalog" => "Associated with an Entra catalog application; domain and exact name matches remain candidates.",
            "Unsanctioned" => "No matching portfolio entry or accepted Entra catalog application. Inventory policy classification; not a Defender sanction decision.",
            _ => "Catalog coverage or portfolio access is unavailable; absence is unknown."
        });
        app["portfolio_applications"] = json!(links);
        app["defender_statuses"] = json!(array(app, "tags")
            .iter()
            .filter_map(Value::as_str)
            .filter_map(|tag| match tag.trim().to_lowercase().as_str() {
                "sanctioned" => Some("Sanctioned"),
                "monitored" => Some("Monitored"),
                "unsanctioned" => Some("Unsanctioned"),
                _ => None,
            })
            .collect::<BTreeSet<_>>());
    }
}

fn for_user(report: &Value, user: &str) -> Value {
    let observations: Vec<_> = array(report, "observations")
        .iter()
        .filter(|o| text(&o["organization"], "user_id").eq_ignore_ascii_case(user))
        .collect();
    let apps: Vec<_> = array(report, "apps")
        .iter()
        .filter_map(|app| {
            let observation = observations.iter().find(|o| o["app_id"] == app["id"])?;
            let mut row = app.clone();
            // User details must not include other people's discovery-stream identities.
            row.as_object_mut()?.remove("streams");
            row["observation"] = (*observation).clone();
            Some(row)
        })
        .collect();
    json!({"apps":apps,"status":report["status"],"window_start":report["window_start"],"window_end":report["window_end"],"observed_at":report["observed_at"],"authentication_window":report["authentication_window"]})
}

#[cfg(test)]
mod tests {
    use super::*;
    fn reference_classify(
        report: &mut Value,
        assets: &[Value],
        catalog_complete: bool,
        portfolio_access: bool,
    ) {
        for app in report["apps"].as_array_mut().into_iter().flatten() {
            let ids: BTreeSet<_> = array(app, "entra_applications")
                .iter()
                .map(|a| key(a, "id"))
                .collect();
            let mut links = Vec::new();
            for asset in assets {
                let source = &asset["source"];
                let management = &asset["management"];
                let name = crate::portfolio::effective(source, management, "name");
                let rejected = matches!(
                    text(management, "mapping_status"),
                    "Rejected" | "Not applicable"
                );
                let mapped = if management["mapping_status"] == "Accepted"
                    || !array(management, "service_principal_ids").is_empty()
                {
                    management
                } else {
                    source
                };
                let id_match = !rejected
                    && array(mapped, "service_principal_ids")
                        .iter()
                        .filter_map(Value::as_str)
                        .any(|id| ids.contains(&id.to_lowercase()));
                let name_match = !name.trim().is_empty()
                    && name.trim().eq_ignore_ascii_case(text(app, "name").trim());
                if id_match || name_match {
                    links.push(json!({"id":asset["id"],"name":name,"basis":if id_match {"Service principal mapping"} else {"Exact name candidate"}}));
                }
            }
            let category = if !links.is_empty() {
                "Portfolio"
            } else if !ids.is_empty() || !array(app, "catalog_candidates").is_empty() {
                "Catalog"
            } else if catalog_complete && portfolio_access {
                "Unsanctioned"
            } else {
                "Unknown"
            };
            app["inventory_category"] = json!(category);
            app["inventory_basis"] = json!(match category {
            "Portfolio" => "Portfolio association; review the match basis before treating a candidate as confirmed.",
            "Catalog" => "Associated with an Entra catalog application; domain and exact name matches remain candidates.",
            "Unsanctioned" => "No matching portfolio entry or accepted Entra catalog application. Inventory policy classification; not a Defender sanction decision.",
            _ => "Catalog coverage or portfolio access is unavailable; absence is unknown."
        });
            app["portfolio_applications"] = json!(links);
            app["defender_statuses"] = json!(array(app, "tags")
                .iter()
                .filter_map(Value::as_str)
                .filter_map(|tag| match tag.trim().to_lowercase().as_str() {
                    "sanctioned" => Some("Sanctioned"),
                    "monitored" => Some("Monitored"),
                    "unsanctioned" => Some("Unsanctioned"),
                    _ => None,
                })
                .collect::<BTreeSet<_>>());
        }
    }

    #[test]
    fn indexed_classification_preserves_links_and_order() {
        let assets = vec![
            json!({"id":"a","source":{"name":" Other ","service_principal_ids":["SP1"]},"management":{}}),
            json!({"id":"b","source":{"name":" TOOL ","service_principal_ids":["sp1"]},"management":{"mapping_status":"Rejected"}}),
            json!({"id":"c","source":{"name":"Tool"},"management":{"mapping_status":"Accepted","service_principal_ids":["sp1","SP1"]}}),
            json!({"id":"d","source":{"name":"Äpp"},"management":{}}),
            json!({"id":"e","source":{"name":"  "},"management":{}}),
        ];
        let input = json!({"apps":[{"name":"tool","entra_applications":[{"id":"sP1"}],"tags":["sanctioned"]},{"name":"ÄPP"},{"name":"äpp"},{"name":""},{"name":"missing"}]});
        for (catalog, portfolio) in [(true, true), (false, true), (true, false)] {
            let mut actual = input.clone();
            let mut expected = input.clone();
            classify(&mut actual, &assets, catalog, portfolio);
            reference_classify(&mut expected, &assets, catalog, portfolio);
            assert_eq!(actual, expected);
        }
    }
    #[test]
    fn indexed_classification_large_catalog() {
        let assets: Vec<_> = (0..700)
            .map(|n| json!({"id":n,"source":{"name":format!("App {n}")},"management":{}}))
            .collect();
        let input = json!({"apps":(0..13000).map(|n|json!({"name":format!("App {n}")})).collect::<Vec<_>>()});
        let mut expected = input.clone();
        let start = std::time::Instant::now();
        reference_classify(&mut expected, &assets, true, true);
        let before = start.elapsed();
        let mut actual = input;
        let start = std::time::Instant::now();
        classify(&mut actual, &assets, true, true);
        let after = start.elapsed();
        assert_eq!(actual, expected);
        eprintln!(
            "13,000 apps / 700 assets, identical output: before {before:?}, indexed {after:?}"
        );
    }

    #[test]
    fn sign_in_scope_matches_report_links_and_excludes_name_only_candidates() {
        let bundle = json!({"Apps":[
            {"id":"1","displayName":"Name only","EntraAppId":"EXPLICIT","domains":["https://AI.example.com/path"]},
            {"id":"2","domains":["signin.example.com"]}
        ]});
        let enterprise = vec![
            json!({"AppId":"explicit","ServicePrincipalId":"one"}),
            json!({"AppId":"DOMAIN","ServicePrincipalId":"two","Homepage":"https://ai.example.com/login"}),
            json!({"AppId":"saml","ServicePrincipalId":"three","SamlSignOnUrl":"https://signin.example.com/callback"}),
            json!({"AppId":"unrelated","DisplayName":"Name only","Homepage":"https://other.example.com"}),
            json!({"AppId":"subdomain","Homepage":"https://sub.ai.example.com"}),
        ];
        let ids = authentication_app_ids(&bundle, &enterprise);
        assert_eq!(ids, vec!["domain", "explicit", "saml"]);
        let projected = project(&bundle, &[], &enterprise, &[]);
        let linked: BTreeSet<_> = array(&projected, "apps")
            .iter()
            .flat_map(|app| array(app, "entra_applications"))
            .map(|app| key(app, "app_id"))
            .collect();
        assert_eq!(ids.into_iter().collect::<BTreeSet<_>>(), linked);
        assert!(authentication_app_ids(&json!({"Apps":[]}), &enterprise).is_empty());
    }

    #[test]
    fn cache_reuses_unchanged_evidence_until_the_actual_freshness_boundary() {
        let at = DateTime::parse_from_rfc3339("2026-11-12T12:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let report = json!({"status":"Collected", "observed_at":at.to_rfc3339()});
        let expires = cache_expiration(&report);
        assert!(cache_is_current(expires, at + chrono::Duration::minutes(2)));
        assert!(cache_is_current(expires, at + chrono::Duration::hours(23)));
        assert!(!cache_is_current(expires, at + chrono::Duration::hours(24)));
        assert!(!cache_is_current(expires, at + chrono::Duration::hours(25)));
        for status in [
            "Stale",
            "Not collected",
            "Failed refresh — retained evidence",
            "Cloud Apps collected; Endpoint refresh pending",
        ] {
            let report = json!({"status":status,"observed_at":at.to_rfc3339()});
            let expires = cache_expiration(&report);
            assert!(cache_is_current(expires, at + chrono::Duration::days(180)));
        }
    }

    #[test]
    fn compact_report_preserves_device_exposure_and_observation_counts() {
        let row = json!({"app_id":"app","organization":{"user_id":"user"},"reported_identity":"user@example.com","endpoint":[
            {"DeviceId":"a","ExposureLevel":"High","ObservationCount":30,"Domain":"one","Raw":"large"},
            {"DeviceId":"a","ExposureLevel":"High","ObservationCount":20,"Domain":"two"},
            {"DeviceId":"a","ExposureLevel":"Low","ObservationCount":5},
            {"DeviceId":"b","ExposureLevel":null}
        ]});
        let compact = compact_observation(row.clone()).unwrap();
        assert_eq!(compact["endpoint_summary_count"], 4);
        assert_eq!(array(&compact, "endpoint").len(), 3);
        assert_eq!(
            array(&compact, "endpoint")
                .iter()
                .map(|e| e["ObservationCount"].as_u64().unwrap())
                .sum::<u64>(),
            56
        );
        assert!(array(&compact, "endpoint")
            .iter()
            .any(|e| e["ExposureLevel"] == "High"));
        assert!(array(&compact, "endpoint")
            .iter()
            .all(|e| e.get("Raw").is_none() && e.get("Domain").is_none()));
        assert_eq!(compact["organization_id"], row["organization"]["user_id"]);
        assert!(compact.get("organization").is_none());
        assert_eq!(compact["evidence_key"], observation_key(&row));
        let mut unknown = row.clone();
        unknown["organization"]["user_id"] = Value::Null;
        let key = observation_key(&unknown);
        unknown["endpoint"][0]["DeviceId"] = json!("other");
        assert_ne!(key, observation_key(&unknown));
    }
    #[test]
    fn summary_payload_does_not_grow_with_detail_reference_lists() {
        let mut encoder = ReportEncoder::for_query(ReportQuery {
            view: Some("summary".into()),
            ..Default::default()
        })
        .unwrap();
        encoder.observe(json!({"app_id":"app","organization":{"user_id":"u"},"endpoint":(0..10000).map(|n|json!({"DeviceId":"device","SummaryId":format!("{n:032x}"),"ObservationCount":1})).collect::<Vec<_>>()})).unwrap();
        assert_eq!(encoder.references.len(), 1);
        assert_eq!(encoder.references[0].summary_ids.len(), 10000);
        let encoded = encoder.finish(json!({})).unwrap();
        let result: Value =
            serde_json::from_reader(flate2::read::GzDecoder::new(encoded.as_slice())).unwrap();
        assert!(
            result.to_string().len() < 4096,
            "Detailed reference arrays must stay out of the MCP response"
        );
        assert!(!result.to_string().contains("endpoint_keys"));
    }
    #[test]
    fn indexed_detail_references_are_bounded_and_validated() {
        let mut query = ReportQuery {
            view: Some("endpoint".into()),
            evidence_key: Some("a".repeat(64)),
            revision: Some("b".repeat(32)),
            page: Some(1),
            summary_ids: Some("c".repeat(32)),
        };
        assert!(query.validate());
        query.summary_ids = Some(format!("{},{}", "c".repeat(32), "c".repeat(32)));
        assert!(!query.validate());
        query.summary_ids = Some(
            (0..26)
                .map(|n| format!("{n:032x}"))
                .collect::<Vec<_>>()
                .join(","),
        );
        assert!(!query.validate());
        query.summary_ids = Some("invalid".into());
        assert!(!query.validate());
        let row=compact_observation(json!({"endpoint":[{"DeviceId":"a","SummaryId":"one"},{"DeviceId":"a","SummaryId":"two"}]})).unwrap();
        assert!(row.get("endpoint_keys").is_none());
        assert_eq!(row["endpoint_summary_count"], 2);
    }
    #[test]
    fn endpoint_page_is_bounded_complete_and_excludes_other_people() {
        let row = json!({"app_id":"app","organization":{"user_id":"u"},"endpoint":(0..61).map(|n|json!({"DeviceId":"d","Domain":format!("domain-{n}"),"ObservationCount":n+1})).collect::<Vec<_>>()});
        let key = observation_key(&row);
        let mut all = vec![];
        for page in 1..=3 {
            let query = ReportQuery {
                view: Some("endpoint".into()),
                evidence_key: Some(key.clone()),
                page: Some(page),
                revision: Some("a".repeat(32)),
                summary_ids: None,
            };
            assert!(query.validate());
            let mut encoder = ReportEncoder::for_query(query).unwrap();
            let mut other = row.clone();
            other["organization"]["user_id"] = json!("other");
            encoder.observe(other).unwrap();
            encoder.observe(row.clone()).unwrap();
            assert!(encoder.detail_found);
            let encoded=encoder.finish(json!({"evidence_revision":"a".repeat(32),"directory":["must not leak"],"apps":["must not leak"]})).unwrap();
            let response: Value =
                serde_json::from_reader(flate2::read::GzDecoder::new(encoded.as_slice())).unwrap();
            assert_eq!(response["total"], 61);
            assert!(response.get("directory").is_none());
            assert!(array(&response, "rows").len() <= 25);
            all.extend(array(&response, "rows").iter().cloned());
        }
        assert_eq!(all, array(&row, "endpoint"));
        assert!(!ReportQuery {
            view: Some("endpoint".into()),
            page: Some(0),
            ..Default::default()
        }
        .validate());
        assert!(!ReportQuery {
            view: Some("unexpected".into()),
            ..Default::default()
        }
        .validate());
    }
    #[test]
    fn streamed_observations_preserve_full_report_and_failures() {
        for b in [bundle(), json!({"Apps":[],"Endpoint":[]})] {
            let expected = project(&b, &users(), &apps(), &[]);
            let mut encoder = ReportEncoder::new().unwrap();
            let metadata = project_endpoints(
                &b,
                array(&b, "Endpoint").to_vec(),
                &users(),
                &apps(),
                &[],
                Some(&mut |row| encoder.observe(row)),
            )
            .unwrap();
            assert!(array(&metadata, "observations").is_empty());
            let bytes = encoder.finish(metadata).unwrap();
            let actual: Value =
                serde_json::from_reader(flate2::read::GzDecoder::new(bytes.as_slice())).unwrap();
            assert_eq!(actual, expected);
        }
        let b = bundle();
        assert!(project_endpoints(
            &b,
            array(&b, "Endpoint").to_vec(),
            &users(),
            &apps(),
            &[],
            Some(&mut |_| Err(std::io::Error::other("synthetic writer failure")))
        )
        .is_err());
    }
    #[test]
    fn consuming_encoder_preserves_exact_json_bytes() {
        fn decoded(value: Value) -> Vec<u8> {
            let compressed = encode_report(value).unwrap();
            let mut decoded = Vec::new();
            flate2::read::GzDecoder::new(compressed.as_slice())
                .read_to_end(&mut decoded)
                .unwrap();
            decoded
        }
        let value: Value = serde_json::from_str(r#"{"empty":[],"object":{},"nested":[null,true,false,{"quote\"":"line\n\t\\é","numbers":[-1,1.25,18446744073709551615,1e100]}]}"#).unwrap();
        assert_eq!(decoded(value.clone()), serde_json::to_vec(&value).unwrap());
        for value in [Value::Null, json!("escaped\"\n"), json!([]), json!({})] {
            assert_eq!(decoded(value.clone()), serde_json::to_vec(&value).unwrap());
        }
    }
    #[tokio::test]
    async fn report_encoding_negotiation_retains_plain_clients() {
        use http_body_util::BodyExt;
        let value = json!({"evidence":[{"Domain":"é.example","Count":3}],"unknown":null});
        let compressed = Bytes::from(encode_report(value.clone()).unwrap());
        for (accept, gzip) in [
            ("gzip, deflate, br", true),
            ("GZIP;q=0.5", true),
            ("gzip;q=0, identity", false),
            ("identity", false),
            ("", false),
            ("gzip;q=invalid", false),
        ] {
            let mut headers = HeaderMap::new();
            headers.insert(axum::http::header::ACCEPT_ENCODING, accept.parse().unwrap());
            let response = report_response(compressed.clone(), &headers);
            assert_eq!(
                response
                    .headers()
                    .contains_key(axum::http::header::CONTENT_ENCODING),
                gzip
            );
            assert_eq!(
                response.headers()[axum::http::header::VARY],
                "Accept-Encoding"
            );
            let body = response.into_body().collect().await.unwrap().to_bytes();
            let bytes = if gzip {
                let mut result = Vec::new();
                flate2::read::GzDecoder::new(body.as_ref())
                    .read_to_end(&mut result)
                    .unwrap();
                result
            } else {
                body.to_vec()
            };
            assert_eq!(bytes, serde_json::to_vec(&value).unwrap());
        }
    }
    #[test]
    fn endpoint_evidence_is_retained_for_each_overlapping_application() {
        let mut b = bundle();
        let mut second = b["Apps"][0].clone();
        second["id"] = json!("456");
        b["Apps"].as_array_mut().unwrap().push(second);
        let endpoint = b["Endpoint"][0].clone();
        let report = project(&b, &users(), &apps(), &[]);
        for id in ["123", "456"] {
            let rows: Vec<_> = array(&report, "observations")
                .iter()
                .filter(|r| r["app_id"] == id)
                .flat_map(|r| array(r, "endpoint"))
                .collect();
            assert_eq!(rows, vec![&endpoint]);
        }
    }
    fn catalog_bundle() -> Value {
        let mut value = bundle();
        value["SchemaVersion"] = json!(2);
        value["Selection"] = default_selection();
        value["Catalog"] = value["Apps"].clone();
        value["Catalog"][0].as_object_mut().unwrap().remove("Users");
        value["Catalog"].as_array_mut().unwrap().push(json!({"id":"storage","StreamId":"stream-1","displayName":"Storage app","category":"cloudStorage","domains":["files.example.com"],"riskScore":9}));
        value
    }
    #[test]
    fn broad_catalog_does_not_imply_user_evidence() {
        assert!(
            validate(&bundle()).is_ok(),
            "Legacy evidence remains readable"
        );
        let mut value = catalog_bundle();
        assert!(validate(&value).is_ok());
        value["Selection"]["app_ids"] = json!(["storage"]);
        assert!(
            validate(&value).is_err(),
            "Missing selected users must not become success"
        );
        let mut detailed = value["Catalog"][1].clone();
        detailed["Users"] = json!([]);
        value["Apps"].as_array_mut().unwrap().push(detailed);
        assert!(
            validate(&value).is_ok(),
            "An accepted empty user list is valid"
        );
        value["Selection"]["app_ids"] = json!([]);
        assert!(
            validate(&value).is_err(),
            "Unexpected app evidence is outside the run scope"
        );
    }
    #[test]
    fn catalog_metadata_and_endpoint_results_enforce_their_scope() {
        let mut value = catalog_bundle();
        value["Catalog"][1]["Users"] = json!([{ "userIdentifier":"not-selected@example.com" }]);
        assert!(validate(&value).is_err());
        let mut value = catalog_bundle();
        value["Endpoint"][0]["Domain"] = json!("files.example.com");
        assert!(
            validate(&value).is_err(),
            "Unselected domains cannot enter accepted endpoint evidence"
        );
        let mut value = catalog_bundle();
        value["Catalog"][1]["riskScore"] = json!(11);
        assert!(validate(&value).is_err());
    }
    #[test]
    fn selection_covers_every_discovery_stream_for_an_app() {
        let mut value = catalog_bundle();
        let mut duplicate = value["Catalog"][0].clone();
        duplicate["StreamId"] = json!("stream-2");
        duplicate["category"] = json!("other");
        value["Catalog"].as_array_mut().unwrap().push(duplicate);
        assert!(validate(&value).is_err());
        let mut detailed = value["Catalog"][2].clone();
        detailed["Users"] = json!([]);
        value["Apps"].as_array_mut().unwrap().push(detailed);
        assert!(validate(&value).is_ok());
    }
    #[test]
    fn selected_categories_include_new_apps_without_individual_ids() {
        let mut value = catalog_bundle();
        value["Selection"]["categories"] = json!(["cloudStorage"]);
        assert!(validate(&value).is_err());
        let mut detailed = value["Catalog"][1].clone();
        detailed["Users"] = json!([]);
        value["Apps"].as_array_mut().unwrap().push(detailed);
        assert!(validate(&value).is_ok());
        let mut future = value["Catalog"][1].clone();
        future["id"] = json!("new-storage-app");
        value["Catalog"].as_array_mut().unwrap().push(future);
        assert!(included(array(&value, "Catalog"), &value["Selection"]).contains("new-storage-app"));
        assert!(
            validate(&value).is_err(),
            "A newly discovered app in the saved category must also have its user evidence fetched"
        );
    }
    #[test]
    fn large_catalog_uses_exact_indexed_matches_without_duplicate_links() {
        let enterprise:Vec<_>=(0..1500).map(|i|json!({"ServicePrincipalId":format!("sp-{i}"),"AppId":format!("client-{i}"),"DisplayName":format!("App {i}"),"Homepage":format!("https://app{i}.example.com"),"SamlSignOnUrl":format!("https://app{i}.example.com/login")})).collect();
        let catalog:Vec<_>=(0..1500).map(|i|json!({"id":i.to_string(),"displayName":format!("App {i}"),"domains":[format!("app{i}.example.com")]})).collect();
        let report = project(&json!({"Apps":catalog}), &[], &enterprise, &[]);
        assert_eq!(array(&report, "apps").len(), 1500);
        assert!(array(&report, "apps")
            .iter()
            .all(|a| array(a, "entra_applications").len() == 1
                && a["entra_match"] == "Domain candidate"));
    }
    #[test]
    fn inventory_absence_and_defender_tags_are_independent() {
        let mut report = project(&bundle(), &users(), &[], &[]);
        report["apps"][0]["tags"] = json!(["sanctioned", "Monitored", "Custom label"]);
        classify(&mut report, &[], true, true);
        assert_eq!(report["apps"][0]["inventory_category"], "Unsanctioned");
        assert_eq!(
            report["apps"][0]["defender_statuses"],
            json!(["Monitored", "Sanctioned"])
        );
        classify(&mut report, &[], false, true);
        assert_eq!(report["apps"][0]["inventory_category"], "Unknown");
        classify(&mut report, &[], true, false);
        assert_eq!(report["apps"][0]["inventory_category"], "Unknown");
    }
    #[test]
    fn catalog_and_portfolio_presence_preserve_candidate_basis() {
        let mut report = project(&bundle(), &users(), &apps(), &[]);
        classify(&mut report, &[], true, true);
        assert_eq!(report["apps"][0]["inventory_category"], "Catalog");
        assert_eq!(report["apps"][0]["entra_match"], "Domain candidate");
        let mut asset = json!({"id":"portfolio-1","source":{"name":"Managed app","service_principal_ids":[APP]},"management":{}});
        classify(&mut report, &[asset.clone()], true, true);
        assert_eq!(report["apps"][0]["inventory_category"], "Portfolio");
        asset["management"]["mapping_status"] = json!("Rejected");
        classify(&mut report, &[asset.clone()], true, true);
        assert_eq!(report["apps"][0]["inventory_category"], "Catalog");
        asset["source"]["name"] = json!("AI app");
        classify(&mut report, &[asset], true, true);
        assert_eq!(
            report["apps"][0]["portfolio_applications"][0]["basis"],
            "Exact name candidate"
        );
    }
    #[test]
    fn user_applications_include_only_resolved_user_evidence() {
        let mut report = project(&bundle(), &users(), &apps(), &[]);
        classify(&mut report, &[], true, true);
        let user = for_user(&report, USER);
        assert_eq!(user["apps"].as_array().unwrap().len(), 1);
        assert_eq!(
            user["apps"][0]["observation"]["organization"]["user_id"],
            USER
        );
        assert!(user["apps"][0].get("streams").is_none());
        assert!(user.get("directory").is_none());
        assert!(for_user(&report, APP)["apps"]
            .as_array()
            .unwrap()
            .is_empty());
    }
    #[test]
    fn device_association_links_user_without_inventing_authentication() {
        let mut b = bundle();
        b["Apps"][0]["Users"] = json!([]);
        b["Endpoint"][0]["AccountObjectId"] = Value::Null;
        b["Endpoint"][0]["AccountUpn"] = Value::Null;
        b["Endpoint"][0]["AssociatedUserId"] = json!(USER);
        let report = project(
            &b,
            &users(),
            &apps(),
            &[json!({"UserId":USER,"AppId":APP,"Count":7})],
        );
        assert_eq!(report["observations"][0]["organization"]["user_id"], USER);
        assert_eq!(
            report["observations"][0]["identity_match"],
            "Device registration association"
        );
        assert!(report["observations"][0]["authentication"].is_null());
    }
    #[test]
    fn observation_window_refresh_is_not_an_evidence_change() {
        let original = bundle();
        let mut refreshed = original.clone();
        refreshed["ObservedAt"] = json!("2026-11-06T00:00:00Z");
        refreshed["WindowStart"] = json!("2026-10-07T00:00:00Z");
        refreshed["WindowEnd"] = json!("2026-11-06T00:00:00Z");
        assert!(!evidence_changed(Some(&original), Some(&refreshed)));
        refreshed["Apps"][0]["riskScore"] = json!(1);
        assert!(evidence_changed(Some(&original), Some(&refreshed)));
    }
    #[test]
    fn exact_catalog_names_prevent_false_absence_without_attributing_signins() {
        let mut enterprise = apps();
        enterprise[0]["DisplayName"] = json!("AI app");
        enterprise[0]["Homepage"] = Value::Null;
        let mut report = project(
            &bundle(),
            &users(),
            &enterprise,
            &[json!({"UserId":USER,"AppId":APP,"Count":7})],
        );
        classify(&mut report, &[], true, true);
        assert_eq!(report["apps"][0]["inventory_category"], "Catalog");
        assert_eq!(report["apps"][0]["entra_match"], "Unmatched");
        assert_eq!(
            report["apps"][0]["catalog_candidates"][0]["basis"],
            "Exact name candidate"
        );
        assert!(report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|o| o["authentication"].is_null()));
    }
    const USER: &str = "00000000-0000-0000-0000-000000000001";
    const APP: &str = "00000000-0000-0000-0000-000000000002";
    fn bundle() -> Value {
        json!({"Id":"shadow_ai","SchemaVersion":1,"ObservedAt":"2026-11-05T00:00:00Z","WindowStart":"2026-10-06T00:00:00Z","WindowEnd":"2026-11-05T00:00:00Z","AuthenticationAvailable":true,"Apps":[{"id":"123","StreamId":"stream-1","displayName":"AI app","category":"generativeAi","domains":["ai.example.com"],"riskScore":8,"tags":["Sanctioned"],"Users":[{"userIdentifier":"PERSON@example.com"},{"userIdentifier":"device-ref"}]}],"Endpoint":[{"DeviceId":"device-1","Domain":"chat.ai.example.com","AccountObjectId":USER,"AccountUpn":"person@example.com","Connections":3,"FirstSeen":"2026-11-01T00:00:00Z","LastSeen":"2026-11-01T01:00:00Z","ExposureLevel":"High"}]})
    }
    fn users() -> Vec<Value> {
        vec![
            json!({"Id":USER,"UserPrincipalName":"person@example.com","DisplayName":"Person","WorkdayBusinessLineCodeName":"Product","WorkdayCostCenterCodeName":"Engineering","WorkdayManagementChain1":"CEO","WorkdayManagementChain2":"VP","WorkdayManagementChain10":"Manager","Manager":"Manager"}),
        ]
    }
    fn apps() -> Vec<Value> {
        vec![
            json!({"ServicePrincipalId":APP,"AppId":APP,"DisplayName":"AI enterprise app","Homepage":"https://ai.example.com"}),
        ]
    }
    #[test]
    fn deduplicates_streams_and_links_authentication_without_promoting_candidates() {
        let mut b = bundle();
        let mut duplicate = b["Apps"][0].clone();
        duplicate["StreamId"] = json!("stream-2");
        b["Apps"].as_array_mut().unwrap().push(duplicate);
        let report = project(
            &b,
            &users(),
            &apps(),
            &[
                json!({"UserId":USER,"AppId":APP,"Count":4,"SuccessfulCount":3,"LastSeen":"2026-11-01T00:00:00Z"}),
            ],
        );
        assert_eq!(report["apps"][0]["users"], 1);
        assert_eq!(report["apps"][0]["unresolved"], 1);
        assert_eq!(report["apps"][0]["entra_match"], "Domain candidate");
        let person = report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .find(|p| p["organization"]["user_id"] == USER)
            .unwrap();
        assert_eq!(person["authentication"]["events"], 4);
        assert_eq!(person["authentication"]["candidate"], true);
        assert_eq!(person["endpoint"].as_array().unwrap().len(), 1);
        assert_eq!(
            person["organization"]["management_chain"],
            json!(["CEO", "VP", "Manager"])
        );
    }
    #[test]
    fn duplicate_upns_and_unknown_ids_are_not_person_matches() {
        let mut u = users();
        let mut other = u[0].clone();
        other["Id"] = json!(APP);
        u.push(other);
        assert_eq!(resolve(&u, "", "person@example.com").1, "Ambiguous");
        assert!(resolve(&u, "unknown-id", "person@example.com").0.is_none());
        assert!(resolve(&u, "", "Person").0.is_none());
        assert_eq!(resolve(&u, USER, "old-upn@example.com").1, "Directory ID");
    }
    #[test]
    fn parent_and_child_domain_matches_do_not_duplicate_observations() {
        let mut b = bundle();
        b["Apps"][0]["domains"] = json!(["example.com", "ai.example.com"]);
        b["Endpoint"][0]["Domain"] = json!("chat.ai.example.com");
        b["Endpoint"][0]["ObservationCount"] = json!(30);
        let report = project(&b, &users(), &apps(), &[]);
        let endpoints: Vec<_> = report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .flat_map(|person| person["endpoint"].as_array().unwrap())
            .collect();
        assert_eq!(endpoints.len(), 1);
        assert_eq!(endpoints[0]["ObservationCount"], 30);
        assert!(report["apps"][0]["streams"]
            .as_array()
            .unwrap()
            .iter()
            .all(|stream| stream.get("Users").is_none()));
    }
    #[test]
    fn ambiguous_apps_do_not_receive_authentication_counts() {
        let mut a = apps();
        a.push(json!({"ServicePrincipalId":USER,"AppId":USER,"Homepage":"https://ai.example.com"}));
        let report = project(&bundle(), &users(), &a, &[]);
        assert_eq!(report["apps"][0]["entra_match"], "Ambiguous");
        assert!(report["observations"][0]["authentication"].is_null());
    }
    #[test]
    fn unknown_authentication_and_risk_stay_unknown() {
        let mut b = bundle();
        b["AuthenticationAvailable"] = json!(false);
        b["Apps"][0]["riskScore"] = Value::Null;
        let report = project(&b, &users(), &apps(), &[]);
        assert!(report["apps"][0]["risk_score"].is_null());
        assert!(report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["authentication"].is_null()));
    }
    #[test]
    fn rejects_partial_invalid_and_out_of_window_evidence() {
        let b = bundle();
        validate(&b).unwrap();
        for field in ["Apps", "Endpoint"] {
            let mut bad = b.clone();
            bad[field] = Value::Null;
            assert!(validate(&bad).is_err());
        }
        let mut bad = b.clone();
        bad["Endpoint"][0]["LastSeen"] = json!("2026-11-05T00:00:00Z");
        assert!(validate(&bad).is_err());
        let mut bad = b.clone();
        bad["Apps"][0]["riskScore"] = json!(11);
        assert!(validate(&bad).is_err());
        assert!(path_id("../users").is_err());
    }
    #[test]
    fn domain_boundaries_and_conflicting_scores_remain_visible() {
        let mut b = bundle();
        b["Endpoint"][0]["Domain"] = json!("not-ai.example.com");
        let mut duplicate = b["Apps"][0].clone();
        duplicate["StreamId"] = json!("stream-2");
        duplicate["riskScore"] = json!(2);
        b["Apps"].as_array_mut().unwrap().push(duplicate);
        let report = project(&b, &users(), &apps(), &[]);
        assert!(report["apps"][0]["risk_score"].is_null());
        assert_eq!(report["apps"][0]["risk_conflict"], true);
        assert!(report["observations"]
            .as_array()
            .unwrap()
            .iter()
            .all(|p| p["endpoint"].as_array().unwrap().is_empty()));
    }
}
