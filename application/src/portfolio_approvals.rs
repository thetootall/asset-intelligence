//! Review tasks for the matched Markdown reconciliation list, not the whole SVR catalog.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet};

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("")
}
fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn norm(s: &str) -> String {
    s.to_lowercase()
        .split(|c: char| !c.is_alphanumeric())
        .filter(|s| {
            !s.is_empty() && !["inc", "llc", "ltd", "limited", "corporation", "corp"].contains(s)
        })
        .collect::<Vec<_>>()
        .join(" ")
}
fn units(s: &str) -> BTreeSet<String> {
    s.split([';', ',', '/', '|'])
        .map(norm)
        .map(|s| {
            if s == "blueflame ai" {
                "blueflame".into()
            } else {
                s
            }
        })
        .filter(|s| !s.is_empty())
        .collect()
}
const UNITS: &[&str] = &[
    "datasite",
    "grata",
    "sherpany",
    "blueflame",
    "ansarada",
    "firmex",
    "mergerlinks",
    "sealk",
    "valu8",
];
fn app_unit(name: &str) -> String {
    let n = norm(name);
    UNITS
        .iter()
        .filter(|u| n.split_whitespace().any(|s| s == **u))
        .copied()
        .collect::<Vec<_>>()
        .join("; ")
}
fn scope(svr: &Value, record: &Value) -> &'static str {
    let a = units(text(svr, "BusinessUnit"));
    let b = units(text(record, "business_unit"));
    if a.is_empty() {
        "SVR business unit unspecified"
    } else if b.is_empty() {
        "Catalog business unit unspecified"
    } else if a.is_disjoint(&b) {
        "Business unit conflict"
    } else {
        "Business unit aligned"
    }
}
fn names(value: &str) -> BTreeSet<String> {
    let n = norm(value);
    let mut result = BTreeSet::from([n.clone()]);
    let mut parts: Vec<_> = n.split_whitespace().collect();
    while parts.first().is_some_and(|p| UNITS.contains(p)) {
        parts.remove(0);
    }
    while parts
        .last()
        .is_some_and(|p| ["sso", "saml", "oidc", "enterprise"].contains(p))
    {
        parts.pop();
    }
    result.insert(parts.join(" "));
    result.retain(|s| s.len() > 2);
    result
}
fn strings(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::String(s) => out.push(s.clone()),
        Value::Array(a) => {
            for v in a {
                strings(v, out)
            }
        }
        Value::Object(o) => {
            for v in o.values() {
                strings(v, out)
            }
        }
        _ => (),
    }
}
fn nested_text(v: &Value) -> String {
    let mut parts = vec![];
    strings(v, &mut parts);
    parts.join(" ")
}
fn refs(v: &Value) -> BTreeSet<String> {
    nested_text(v)
        .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
        .filter(|s| {
            s.starts_with("ITSEC-") && s[6..].chars().all(|c| c.is_ascii_digit()) && s.len() > 6
        })
        .map(str::to_owned)
        .collect()
}
fn hosts(v: &Value) -> BTreeSet<String> {
    nested_text(v)
        .split_whitespace()
        .filter_map(|s| reqwest::Url::parse(s.trim_matches(|c: char| "()[],;\"'".contains(c))).ok())
        .filter_map(|u| u.host_str().map(str::to_lowercase))
        .filter(|h| {
            ![
                "microsoft.com",
                "microsoftonline.com",
                "windows.net",
                "azure.com",
                "azurewebsites.net",
                "google.com",
                "googleapis.com",
                "amazonaws.com",
                "workos.com",
                "okta.com",
                "auth0.com",
                "atlassian.net",
                "github.com",
                "datasite.com",
                "dsitei.com",
                "localhost",
            ]
            .iter()
            .any(|s| h == s || h.ends_with(&format!(".{s}")))
        })
        .collect()
}
fn digest(v: &Value) -> String {
    format!(
        "{:x}",
        Sha256::digest(serde_json::to_vec(v).expect("JSON serializes"))
    )
}

struct Inputs {
    tickets: Vec<Value>,
    assets: Vec<Value>,
    apps: Vec<Value>,
    decisions: Vec<Value>,
    seeds: Vec<Value>,
    paths: Vec<Value>,
    sources: Vec<Value>,
    generation: String,
    candidate_more: bool,
}
async fn load(
    c: &mut PgConnection,
    key: &str,
    actor: &crate::User,
    extra_assets: &[String],
    extra_apps: &[String],
) -> ApiResult<Inputs> {
    let workspace = crate::tenants::workspace_key("DSUS");
    // Authorize the task before reading its evidence or looking up candidates.
    let seeds:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(s) FROM platform_portfolio_approval_seeds s WHERE workspace=$1 AND svr_key=$2"))
        .bind(&workspace).bind(key).fetch_all(&mut *c).await?;
    if !seeds.iter().any(|s| visible(s, actor)) {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "This approval is not assigned to you.".into(),
        ));
    }
    let sources:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source',id,'sha256',sha256,'collected_at',source_completed_at,'status',metadata->'collection_status') FROM source_documents WHERE id IN ('svr','enterprise') AND sha256<>'' AND metadata->>'collection_status'='Complete' ORDER BY id")).fetch_all(&mut *c).await?;
    let mut tickets:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('SvrRequestKey',r.data->'SvrRequestKey','OfficialApplicationName',r.data->'OfficialApplicationName','VendorName',r.data->'VendorName','Summary',r.data->'Summary','BusinessUnit',r.data->'BusinessUnit','AssessmentType',r.data->'AssessmentType','Status',r.data->'Status','Resolution',r.data->'Resolution','Description',r.data->'Description','ApplicationCandidates',r.data->'ApplicationCandidates','UpdatedDate',r.data->'UpdatedDate','JiraIssueUrl',r.data->'JiraIssueUrl','Reporter',r.data->'Reporter','ReporterEmail',r.data->'SourceFields'->'reporter'->'emailAddress','Creator',r.data->'Creator','CreatorEmail',r.data->'SourceFields'->'creator'->'emailAddress','Assignee',r.data->'Assignee','AssigneeEmail',r.data->'SourceFields'->'assignee'->'emailAddress','ApplicationOwner',r.data->'ApplicationOwner','Owner',r.data->'Owner','OwnerSource',r.data->'OwnerSource','OwnerRule',r.data->'OwnerRule','OwnerCandidates',r.data->'OwnerCandidates','CreatedDate',r.data->'CreatedDate','ResolvedDate',r.data->'ResolvedDate','DueDate',r.data->'DueDate','Priority',r.data->'Priority','IssueType',r.data->'IssueType','ScopeStatus',r.data->'ScopeStatus','InFilter',r.data->'InFilter') FROM source_entity_profiles r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='svr' AND r.collection='Records' AND d.sha256<>'' AND d.metadata->>'collection_status'='Complete' AND r.retired_at IS NULL AND r.data->>'SvrRequestKey'=$1 ORDER BY r.object_id LIMIT 2")).bind(key).fetch_all(&mut *c).await?;
    if tickets.len() > 1 {
        return Err(invalid(
            "SVR evidence contains duplicate keys. Resolve source quality before reviewing.",
        ));
    }
    let decisions: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(a) FROM platform_portfolio_approvals a WHERE workspace=$1 AND svr_key=$2",
    ))
    .bind(&workspace)
    .bind(key)
    .fetch_all(&mut *c)
    .await?;
    let paths:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('svr_keys',s.svr_keys,'asset_ids',r.asset_ids,'service_principal_ids',r.service_principal_ids,'app_name',r.app_name) FROM platform_shadow_relationships r JOIN platform_shadow_svr_links s ON s.workspace=r.workspace AND s.app_id=r.app_id WHERE r.workspace=$1 AND r.mode='Reviewed' AND s.mode='Reviewed' AND s.svr_keys ? $2 ORDER BY r.app_id")).bind(&workspace).bind(key).fetch_all(&mut *c).await?;
    let mut asset_ids: BTreeSet<String> = extra_assets.iter().cloned().collect();
    let mut app_ids: BTreeSet<String> = extra_apps.iter().cloned().collect();
    for seed in &seeds {
        for (field, ids) in [
            ("asset_candidates", &mut asset_ids),
            ("entra_candidates", &mut app_ids),
        ] {
            ids.extend(
                array(&seed["proposal"], field)
                    .iter()
                    .filter_map(|v| v["id"].as_str())
                    .map(str::to_owned),
            );
        }
    }
    for row in decisions.iter().chain(paths.iter()) {
        asset_ids.extend(
            array(row, "asset_ids")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
        if let Some(id) = row["asset_id"].as_str() {
            asset_ids.insert(id.into());
        }
        app_ids.extend(
            array(row, "service_principal_ids")
                .iter()
                .filter_map(Value::as_str)
                .map(str::to_owned),
        );
    }
    if let Some(ticket) = tickets.first() {
        app_ids.extend(
            array(ticket, "ApplicationCandidates")
                .iter()
                .filter_map(|v| v["ServicePrincipalId"].as_str())
                .map(str::to_owned),
        );
    }
    let matches: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(include_str!(
        "approval_candidates.sql"
    )))
    .bind(key)
    .fetch_all(&mut *c)
    .await?;
    let candidate_more = matches
        .iter()
        .any(|r| r["total"].as_i64().unwrap_or(0) > 200);
    for row in matches {
        let ids = if row["kind"] == "asset" {
            &mut asset_ids
        } else {
            &mut app_ids
        };
        ids.insert(text(&row, "id").into());
    }
    let apps:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',r.object_id,'name',r.data->'DisplayName','app_id',r.data->'AppId','tenant',r.tenant_id,'sso_type',r.data->'SsoType','enabled',r.data->'AccountEnabled','notes',r.data->'Notes','endpoints',jsonb_build_array(r.data->'SamlEntityIds',r.data->'SamlReplyUrls',r.data->'SamlSignOnUrl',r.data->'OidcRedirectUris',r.data->'ReplyUrls',r.data->'Homepage',r.data->'LoginUrl')) FROM source_entity_profiles r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='enterprise' AND r.collection='Resources' AND d.sha256<>'' AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2' AND r.retired_at IS NULL AND r.object_id=ANY($1) ORDER BY r.object_id")).bind(app_ids.into_iter().collect::<Vec<_>>()).fetch_all(&mut *c).await?;
    let mut assets = asset_records(c, &asset_ids.into_iter().collect::<Vec<_>>()).await?;
    let directory_ids:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT lower(tenant_id) FROM catalog_choices WHERE kind='application' AND source_id='enterprise'")).fetch_all(&mut *c).await?;
    assets.retain(|a| {
        text(a, "tenant").eq_ignore_ascii_case(&workspace)
            || directory_ids.contains(&text(a, "tenant").to_lowercase())
    });
    // Traverse indexed adjacency only; unrelated SVR payloads never enter this read.
    let related: Vec<Value> =
        sqlx::query_scalar(&crate::tenants::sql(include_str!("approval_related.sql")))
            .bind(key)
            .fetch_all(&mut *c)
            .await?;
    tickets.extend(related);
    let revision: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT revision FROM portfolio_catalog_revision WHERE singleton",
    ))
    .fetch_one(&mut *c)
    .await?;
    // Selection-independent token: selecting a new catalog item must not invalidate the draft.
    let generation = digest(&json!([sources, revision, paths, seeds]));
    Ok(Inputs {
        tickets,
        assets,
        apps,
        decisions,
        seeds,
        paths,
        sources,
        generation,
        candidate_more,
    })
}
async fn asset_records(c: &mut PgConnection, ids: &[String]) -> ApiResult<Vec<Value>> {
    Ok(sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'version',version,'business_owner_id',management->'business_owner_id','business_owner_ids',management->'business_owner_ids','business_owner',CASE WHEN management ? 'business_owner_ids' THEN coalesce(management->>'business_owner','') WHEN management->>'business_owner_id'='' THEN '' ELSE coalesce(nullif(management->>'business_owner',''),source->>'business_owner') END,'name',coalesce(nullif(management->>'name',''),source->>'name'),'business_unit',coalesce(management->>'business_unit',source->>'business_unit'),'tenant',source->>'tenant','vendor',source->'source_fields'->'VendorName','mapping_status',management->'mapping_status','service_principal_ids',CASE WHEN management->>'mapping_status' IN ('Rejected','Not applicable') THEN '[]'::jsonb WHEN management->>'mapping_status'='Accepted' OR jsonb_array_length(coalesce(management->'service_principal_ids','[]'::jsonb))>0 THEN coalesce(management->'service_principal_ids','[]'::jsonb) ELSE coalesce(source->'service_principal_ids','[]'::jsonb) END) FROM assets WHERE id=ANY($1) ORDER BY id")).bind(ids).fetch_all(c).await?)
}
async fn choice_page(
    c: &mut PgConnection,
    mut q: crate::catalog_choices::Query,
    assignee: bool,
) -> ApiResult<Value> {
    if assignee {
        q.kind = Some("user".into());
        q.enabled = Some(true);
    }
    let mut result = crate::catalog_choices::read(c, &q).await?;
    if q.kind.as_deref() == Some("asset") {
        let ids: Vec<_> = array(&result, "records")
            .iter()
            .map(|r| text(r, "id").to_owned())
            .collect();
        let details = asset_records(c, &ids).await?;
        for row in result["records"].as_array_mut().into_iter().flatten() {
            if let Some(detail) = details.iter().find(|d| d["id"] == row["id"]) {
                row.as_object_mut()
                    .unwrap()
                    .extend(detail.as_object().unwrap().clone());
            }
        }
    }
    Ok(result)
}
async fn selected_people(
    c: &mut PgConnection,
    ids: Vec<String>,
    enabled: bool,
) -> ApiResult<Vec<Value>> {
    let mut rows = vec![];
    for chunk in ids.chunks(200) {
        let result = choice_page(
            c,
            crate::catalog_choices::Query {
                kind: Some("user".into()),
                ids: Some(json!(chunk).to_string()),
                limit: Some(200),
                ..Default::default()
            },
            enabled,
        )
        .await?;
        rows.extend(array(&result, "records").iter().cloned());
    }
    Ok(rows)
}

fn match_score(ticket: &Value, record: &Value) -> Option<(i32, String)> {
    let mut a = names(text(ticket, "OfficialApplicationName"));
    a.extend(names(text(ticket, "VendorName")));
    if a.is_empty() {
        a.extend(names(text(ticket, "Summary")));
    }
    let mut b = names(text(record, "name"));
    b.extend(names(text(record, "vendor")));
    if !a.is_disjoint(&b) {
        return Some((88, "Normalized catalog name".into()));
    }
    if a.iter()
        .any(|a| b.iter().any(|b| a.replace(' ', "") == b.replace(' ', "")))
    {
        return Some((80, "Name agrees after spacing normalization".into()));
    }
    let family = |n: &str| -> BTreeSet<&'static str> {
        [
            "chatgpt",
            "claude",
            "cursor",
            "langchain",
            "langsmith",
            "perplexity",
        ]
        .into_iter()
        .filter(|p| n.split_whitespace().any(|s| s == *p))
        .collect()
    };
    if a.iter().any(|a| {
        b.iter().any(|b| {
            let x = family(a);
            let y = family(b);
            !x.is_disjoint(&y)
                || x.contains("langchain") && y.contains("langsmith")
                || x.contains("langsmith") && y.contains("langchain")
        })
    }) {
        return Some((
            65,
            "Product family; confirm edition and integration role".into(),
        ));
    }
    None
}
fn candidate(ticket: &Value, record: &Value, score: i32, basis: &str, app: bool) -> Value {
    let mut v = record.clone();
    v["score"] = json!(score);
    v["basis"] = json!(basis);
    if app {
        v["business_unit"] = json!(app_unit(text(record, "name")));
    }
    v["scope"] = json!(scope(ticket, &v));
    if app {
        let note = format!("{} {}", text(&v, "name"), text(&v, "notes")).to_lowercase();
        let inactive = [
            "not in use",
            "sso is off",
            "do not use",
            "donotuse",
            "deprecated",
            "decommission",
        ]
        .iter()
        .any(|s| note.contains(s));
        let name = norm(text(&v, "name"));
        let integration = name.split_whitespace().any(|s| {
            [
                "integration",
                "connector",
                "api",
                "agent",
                "fleet",
                "intune",
                "scim",
                "bot",
                "sync",
            ]
            .contains(&s)
        });
        let development = name
            .split_whitespace()
            .any(|s| ["dev", "development", "test", "staging", "sandbox", "poc"].contains(&s));
        let sso = text(&v, "sso_type").to_lowercase();
        v["deployment"] = json!(if inactive {
            "Inactive / SSO-off note"
        } else if v["enabled"] == false {
            "Disabled"
        } else if integration {
            "Integration / service identity"
        } else if v["enabled"] == true && (sso.contains("saml") || sso.contains("openid")) {
            "Enabled configured SSO"
        } else {
            "SSO deployment unresolved"
        });
        v["development"] = json!(development);
    }
    v
}
fn candidates(ticket: &Value, records: &[Value], inputs: &Inputs, app: bool) -> Vec<Value> {
    let key = text(ticket, "SvrRequestKey");
    let description = nested_text(&ticket["Description"]);
    let domains = hosts(&ticket["Description"]);
    let mut result = vec![];
    for record in records {
        let id = text(record, "id");
        let mut score = match_score(ticket, record);
        let mut raise = |n, b: &str| {
            if score.as_ref().is_none_or(|(old, _)| *old < n) {
                score = Some((n, b.into()))
            }
        };
        if description.contains(id) {
            raise(95, "Exact object ID in SVR narrative; confirm context");
        }
        if app
            && array(ticket, "ApplicationCandidates")
                .iter()
                .any(|c| text(c, "ServicePrincipalId") == id)
        {
            raise(90, "Collected SVR application candidate");
        }
        if inputs.paths.iter().any(|p| {
            array(p, "svr_keys").iter().any(|v| v == key)
                && array(
                    p,
                    if app {
                        "service_principal_ids"
                    } else {
                        "asset_ids"
                    },
                )
                .iter()
                .any(|v| v == id)
        }) {
            raise(
                96,
                "Existing reviewed Shadow AI path; confirm per-business-unit scope",
            );
        }
        if app && !domains.is_empty() {
            let endpoints = hosts(&record["endpoints"]);
            if domains.iter().any(|d| {
                endpoints.iter().any(|e| {
                    d == e || d.ends_with(&format!(".{e}")) || e.ends_with(&format!(".{d}"))
                })
            }) {
                raise(
                    72,
                    "SVR narrative URL overlaps application endpoint; confirm context",
                );
            }
        }
        if let Some((score, basis)) = score {
            result.push(candidate(ticket, record, score, &basis, app));
        }
    }
    result.sort_by(|a, b| {
        (text(a, "scope") == "Business unit conflict")
            .cmp(&(text(b, "scope") == "Business unit conflict"))
            .then(b["score"].as_i64().cmp(&a["score"].as_i64()))
            .then(text(a, "name").cmp(text(b, "name")))
            .then(text(a, "id").cmp(text(b, "id")))
    });
    result
}
fn related(key: &str, graph: &BTreeMap<String, BTreeSet<String>>) -> BTreeSet<String> {
    let mut seen = BTreeSet::new();
    let mut todo = graph.get(key).cloned().unwrap_or_default();
    while let Some(next) = todo.pop_first() {
        if next != key && seen.insert(next.clone()) {
            todo.extend(graph.get(&next).cloned().unwrap_or_default());
        }
    }
    seen
}
fn apply_seed(row: &mut Value, seed: &Value, inputs: &Inputs) {
    let proposal = &seed["proposal"];
    let fallback =
        json!({"SvrRequestKey":seed["svr_key"],"BusinessUnit":proposal["business_unit"]});
    let ticket = inputs
        .tickets
        .iter()
        .find(|t| t["SvrRequestKey"] == seed["svr_key"])
        .unwrap_or(&fallback);
    let original_asset = row["asset_id"].clone();
    let original_apps = row["service_principal_ids"].clone();
    let mut proposed_asset = Value::Null;
    let mut proposed_apps = json!([]);
    let mut missing = false;
    for (field, catalog, app) in [
        ("asset_candidates", &inputs.assets, false),
        ("entra_candidates", &inputs.apps, true),
    ] {
        let automatic = array(row, field).to_vec();
        let mut merged = vec![];
        for historical in array(proposal, field) {
            let current = catalog.iter().find(|c| c["id"] == historical["id"]);
            let basis = array(historical, "basis")
                .iter()
                .filter_map(Value::as_str)
                .collect::<Vec<_>>()
                .join("; ");
            let mut c = if let Some(current) = current {
                candidate(
                    ticket,
                    current,
                    historical["score"].as_i64().unwrap_or(0) as i32,
                    &format!("Reconciliation report: {basis}"),
                    app,
                )
            } else {
                missing = true;
                json!({"id":historical["id"],"name":historical["name"],"business_unit":historical["business_unit"],"score":0,"scope":"Missing from current catalog","basis":format!("Historical report candidate: {basis}"),"missing":true,"deployment":"Unavailable in current catalog"})
            };
            c["report_scope"] = historical["scope"].clone();
            c["report_score"] = historical["score"].clone();
            c["report_basis"] = historical["basis"].clone();
            merged.push(c);
        }
        let selectable: Vec<_> = merged
            .iter()
            .filter(|c| {
                c["missing"] != true
                    && c["score"].as_i64().unwrap_or(0) >= 85
                    && c["scope"] != "Business unit conflict"
            })
            .collect();
        if selectable.len() == 1 {
            if app {
                proposed_apps = json!([selectable[0]["id"]]);
            } else {
                proposed_asset = selectable[0]["id"].clone();
            }
        }
        for c in automatic {
            if !merged.iter().any(|old| old["id"] == c["id"]) {
                merged.push(c);
            }
        }
        row[field] = json!(merged);
    }
    if !row["decision"].is_object() {
        row["asset_id"] = proposed_asset;
        row["service_principal_ids"] = proposed_apps;
    }
    let mut warnings = array(row, "warnings").to_vec();
    for note in array(proposal, "flags") {
        if !warnings.contains(note) {
            warnings.push(note.clone());
        }
    }
    if missing {
        warnings.push(json!(
            "Some report candidates are no longer in the catalog; choose current records"
        ));
    }
    row["warnings"] = json!(warnings);
    row["ready"] = json!(
        row["ready"] == true
            && proposal["outcome"] == "Both — stronger candidate"
            && original_asset == row["asset_id"]
            && original_apps == row["service_principal_ids"]
            && !missing
            && array(row, "warnings").is_empty()
    );
    let mut related = array(row, "related_svrs").to_vec();
    for key in array(proposal, "related_svrs")
        .iter()
        .chain(array(proposal, "related_offboarding_svrs"))
    {
        if !related.contains(key) {
            related.push(key.clone());
        }
    }
    row["related_svrs"] = json!(related);
    row["report"] = json!({"source_name":seed["source_name"],"source_sha256":seed["source_sha256"],"prepared_date":seed["prepared_date"],"outcome":proposal["outcome"],"business_unit":proposal["business_unit"],"svr_status":proposal["svr_status"],"assessment_type":proposal["assessment_type"],"flags":proposal["flags"]});
}
fn project(inputs: &Inputs) -> Vec<Value> {
    let seeded_keys: BTreeSet<_> = inputs.seeds.iter().map(|s| text(s, "svr_key")).collect();
    let graph: BTreeMap<_, _> = inputs
        .tickets
        .iter()
        .map(|t| (text(t, "SvrRequestKey").to_owned(), refs(&t["Description"])))
        .collect();
    let mut rows = vec![];
    for ticket in inputs
        .tickets
        .iter()
        .filter(|t| seeded_keys.contains(text(t, "SvrRequestKey")))
    {
        let key = text(ticket, "SvrRequestKey");
        let assets = candidates(ticket, &inputs.assets, inputs, false);
        let apps = candidates(ticket, &inputs.apps, inputs, true);
        let high_a: Vec<_> = assets
            .iter()
            .filter(|a| {
                a["score"].as_i64().unwrap_or(0) >= 85 && a["scope"] == "Business unit aligned"
            })
            .collect();
        let high_e: Vec<_> = apps
            .iter()
            .filter(|a| {
                a["score"].as_i64().unwrap_or(0) >= 85 && a["scope"] != "Business unit conflict"
            })
            .collect();
        let mut warnings = vec![];
        if inputs.candidate_more {
            warnings.push("Additional catalog matches are available. Use catalog search to review the intended records.".to_owned());
        }
        if text(ticket, "BusinessUnit").is_empty() {
            warnings.push("SVR business unit is unspecified".to_owned());
        }
        if text(ticket, "Status") != "Done" || text(ticket, "Resolution") == "Canceled" {
            warnings.push(format!(
                "SVR status: {} {}",
                text(ticket, "Status"),
                text(ticket, "Resolution")
            ));
        }
        if !["New Review", "Annual Reassessment"].contains(&text(ticket, "AssessmentType")) {
            warnings.push(format!(
                "Retain assessment scope: {}",
                text(ticket, "AssessmentType")
            ));
        }
        let own_names = names(text(ticket, "OfficialApplicationName"));
        if inputs.tickets.iter().any(|t| {
            text(t, "AssessmentType").contains("Offboarding")
                && !own_names.is_disjoint(&names(text(t, "OfficialApplicationName")))
        }) {
            warnings.push("Related offboarding record: reconcile lifecycle".into());
        }
        if high_a.len() != 1 {
            warnings.push("Select the correct asset from the catalog".into());
        }
        if high_e.len() != 1 {
            warnings.push("Select the applicable Entra app or record no applicable SSO app".into());
        }
        if high_e.iter().any(|a| {
            a["scope"] != "Business unit aligned"
                || a["deployment"] != "Enabled configured SSO"
                || a["development"] == true
        }) {
            warnings.push("Confirm Entra business unit, deployment and environment".into());
        }
        let decision = inputs.decisions.iter().find(|d| d["svr_key"] == key);
        let proposed_asset = if high_a.len() == 1 {
            high_a[0]["id"].clone()
        } else {
            Value::Null
        };
        let proposed_apps = if high_e.len() == 1 {
            json!([high_e[0]["id"]])
        } else {
            json!([])
        };
        let status = decision.map(|d| text(d, "status")).unwrap_or("Pending");
        rows.push(json!({"svr_key":key,"name":if text(ticket,"OfficialApplicationName").is_empty(){text(ticket,"Summary")}else{text(ticket,"OfficialApplicationName")},"business_unit":ticket["BusinessUnit"],"svr_status":ticket["Status"],"assessment_type":ticket["AssessmentType"],"status":status,"version":decision.and_then(|d|d["version"].as_i64()).unwrap_or(0),"asset_id":decision.map(|d|&d["asset_id"]).unwrap_or(&proposed_asset),"service_principal_ids":decision.map(|d|&d["service_principal_ids"]).unwrap_or(&proposed_apps),"entra_not_applicable":decision.is_some_and(|d|d["entra_not_applicable"]==true),"warnings":warnings,"ready":warnings.is_empty(),"asset_candidates":assets,"entra_candidates":apps,"related_svrs":related(key,&graph),"decision":decision,"evidence_changed":decision.is_some_and(|d|d["evidence_version"]!=inputs.generation)}));
    }
    // Keep removed source records visible instead of silently losing durable reviews.
    for d in inputs
        .decisions
        .iter()
        .filter(|d| seeded_keys.contains(text(d, "svr_key")))
    {
        if !rows.iter().any(|r| r["svr_key"] == d["svr_key"]) {
            rows.push(json!({"svr_key":d["svr_key"],"name":d["reviewed_evidence"]["ticket"]["OfficialApplicationName"],"status":d["status"],"version":d["version"],"asset_id":d["asset_id"],"service_principal_ids":d["service_principal_ids"],"entra_not_applicable":d["entra_not_applicable"],"decision":d,"ready":false,"source_missing":true,"warnings":["SVR is no longer in accepted source evidence"],"asset_candidates":[],"entra_candidates":[],"related_svrs":[],"evidence_changed":true}));
        }
    }
    for seed in &inputs.seeds {
        if !rows.iter().any(|r| r["svr_key"] == seed["svr_key"]) {
            let p = &seed["proposal"];
            rows.push(json!({"svr_key":seed["svr_key"],"name":p["name"],"business_unit":p["business_unit"],"svr_status":p["svr_status"],"assessment_type":p["assessment_type"],"status":"Pending","version":0,"asset_id":null,"service_principal_ids":[],"entra_not_applicable":false,"decision":null,"source_missing":true,"ready":false,"evidence_changed":true,"warnings":["Seeded SVR is not in current accepted evidence; review its source before saving"],"asset_candidates":[],"entra_candidates":[],"related_svrs":[]}));
        }
        let row = rows
            .iter_mut()
            .find(|r| r["svr_key"] == seed["svr_key"])
            .expect("seed task exists");
        apply_seed(row, seed, inputs);
        row["asset_ids"] = if row["decision"]["asset_ids"].is_array() {
            row["decision"]["asset_ids"].clone()
        } else if row["asset_id"].is_string() {
            json!([row["asset_id"]])
        } else {
            json!([])
        };
        row["assignment"] = json!({"assignee_id":seed["assignee_id"],"assignee_upn":seed["assignee_upn"],"version":seed["assignment_version"].as_i64().unwrap_or(0),"assigned_by":seed["assigned_by"],"assigned_at":seed["assigned_at"]});
        let awaiting = needs_response(seed, row["decision"].as_object().map(|_| &row["decision"]));
        row["needs_response"] = json!(awaiting);
        if awaiting {
            row["status"] = json!("Pending");
        }
    }
    rows.sort_by(|a, b| text(a, "svr_key").cmp(text(b, "svr_key")));
    rows
}
fn visible(seed: &Value, actor: &crate::User) -> bool {
    actor.role == "admin"
        || (!actor.name.trim().is_empty()
            && text(seed, "assignee_upn").eq_ignore_ascii_case(actor.name.trim()))
}
fn needs_response(seed: &Value, decision: Option<&Value>) -> bool {
    if text(seed, "assignee_upn").is_empty() {
        return false;
    }
    let Some(decision) = decision else {
        return true;
    };
    // PostgreSQL emits ISO timestamps; parse offsets rather than comparing strings.
    let assigned = chrono::DateTime::parse_from_rfc3339(text(seed, "assigned_at")).ok();
    let reviewed = chrono::DateTime::parse_from_rfc3339(text(decision, "updated_at")).ok();
    match (assigned, reviewed) {
        (Some(a), Some(r)) => a > r,
        _ => true,
    }
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Read {
    kind: Option<String>,
    q: Option<String>,
    ids: Option<String>,
    names: Option<String>,
    svr_key: Option<String>,
    asset_id: Option<String>,
    service_principal_id: Option<String>,
    status: Option<String>,
    #[serde(default)]
    offset: usize,
    limit: Option<usize>,
    #[serde(default)]
    choices: bool,
    search: Option<String>,
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
}
// The inbox has no matching/enrichment work. It pages durable task identities and
// current review metadata; opening a task resolves its candidates separately.
async fn inbox(app: &App, h: &HeaderMap, actor: &crate::User, q: &Read) -> ApiResult<Value> {
    let limit = q.limit.unwrap_or(20).min(200);
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "svr",
            "business_unit",
            "assignee",
            "asset",
            "entra",
            "status",
            "reconciliation",
            "warnings",
        ],
    )?;
    let search = q.search.as_deref().unwrap_or("").trim();
    if search.len() > 200 {
        return Err(invalid("Approval search must be at most 200 characters."));
    }
    let workspace = crate::tenants::workspace_key("DSUS");
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let base = r#"WITH tasks AS (
     SELECT s.svr_key,s.proposal,s.assignee_upn,s.assignee_id,s.assignment_version,s.assigned_by,s.assigned_at,
      CASE WHEN a.svr_key IS NOT NULL THEN jsonb_build_object('svr_key',a.svr_key,'status',a.status,'version',a.version,'asset_id',a.asset_id,'asset_ids',a.asset_ids,'service_principal_ids',a.service_principal_ids,'entra_not_applicable',a.entra_not_applicable,'updated_by',a.updated_by,'updated_at',a.updated_at,'reason',a.reason) END AS decision,
      CASE WHEN coalesce(s.assignee_upn,'')<>'' AND (a.svr_key IS NULL OR s.assigned_at IS NULL OR s.assigned_at>a.updated_at) THEN 'Pending'
       ELSE coalesce(a.status,'Pending') END AS status
     FROM platform_portfolio_approval_seeds s LEFT JOIN platform_portfolio_approvals a ON a.workspace=s.workspace AND a.svr_key=s.svr_key
     WHERE s.workspace=$1 AND ($2 OR lower(s.assignee_upn)=lower($3))
    ), rows AS (
     SELECT *,jsonb_build_object('svr',svr_key||' '||coalesce(proposal->>'name',''),'business_unit',proposal->'business_unit',
      'assignee',coalesce(assignee_upn,'Unassigned'),'asset',coalesce(decision->'asset_ids',proposal->'asset_candidates'),
      'entra',coalesce(decision->'service_principal_ids',proposal->'entra_candidates'),'status',status,
      'reconciliation',proposal->'outcome','warnings',proposal->'flags') AS fields FROM tasks
    )"#;
    let counts:Value=sqlx::query_scalar(&crate::tenants::sql(&format!("{base} SELECT coalesce(jsonb_object_agg(status,n),'{{}}'::jsonb) FROM (SELECT status,count(*) n FROM tasks GROUP BY status) c")))
        .bind(&workspace).bind(actor.role=="admin").bind(actor.name.trim()).fetch_one(&mut *tx).await?;
    let predicate = crate::table_query::predicate("fields", "$8");
    let order = crate::table_query::order("fields", "$9", q.direction.as_deref());
    let filtered=format!("($4='' OR status=$4 OR ($4='Active' AND status IN ('Pending','Deferred')) OR ($4='Completed' AND status IN ('Approved','Not applicable'))) AND ($5='' OR (status='Approved' AND (coalesce(decision->'asset_ids','[]'::jsonb) ? $5 OR decision->>'asset_id'=$5))) AND ($6='' OR (status='Approved' AND coalesce(decision->'service_principal_ids','[]'::jsonb) ? $6)) AND ($7='' OR strpos(lower(fields::text),lower($7))>0) AND {predicate}");
    let data:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql(&format!(r#"{base}, matching AS MATERIALIZED (
      SELECT *,count(*) OVER() total FROM rows WHERE {filtered}
     ), page AS MATERIALIZED (SELECT * FROM matching ORDER BY {order},svr_key LIMIT $10 OFFSET $11)
     SELECT jsonb_build_object('svr_key',svr_key,'name',proposal->'name','business_unit',proposal->'business_unit',
      'svr_status',proposal->'svr_status','assessment_type',proposal->'assessment_type','status',status,'version',coalesce(decision->'version','0'::jsonb),
      'asset_id',decision->'asset_id','asset_ids',coalesce(decision->'asset_ids',CASE WHEN decision->>'asset_id' IS NOT NULL THEN jsonb_build_array(decision->'asset_id') ELSE '[]'::jsonb END),
      'service_principal_ids',coalesce(decision->'service_principal_ids','[]'::jsonb),'entra_not_applicable',coalesce(decision->'entra_not_applicable','false'::jsonb),
      'decision',decision,'ready',false,'asset_candidates',coalesce(proposal->'asset_candidates','[]'::jsonb),
      'entra_candidates',coalesce(proposal->'entra_candidates','[]'::jsonb),'warnings',coalesce(proposal->'flags','[]'::jsonb),'report',proposal,
      'assignment',jsonb_build_object('assignee_id',assignee_id,'assignee_upn',assignee_upn,'version',assignment_version,'assigned_by',assigned_by,'assigned_at',assigned_at),
      '_total',total) FROM page ORDER BY {order},svr_key"#)))
        .bind(&workspace).bind(actor.role=="admin").bind(actor.name.trim()).bind(q.status.as_deref().unwrap_or(""))
        .bind(q.asset_id.as_deref().unwrap_or("")).bind(q.service_principal_id.as_deref().unwrap_or(""))
        .bind(search).bind(filters).bind(q.sort.as_deref().unwrap_or("svr")).bind(limit as i64).bind(q.offset as i64)
        .fetch_all(&mut *tx).await?;
    let mut total = data.first().and_then(|r| r["_total"].as_u64()).unwrap_or(0) as usize;
    if data.is_empty() && q.offset > 0 {
        total = sqlx::query_scalar::<_, i64>(&crate::tenants::sql(&format!(
            "{base} SELECT count(*) FROM rows WHERE {filtered} AND $9::text IS NOT NULL"
        )))
        .bind(&workspace)
        .bind(actor.role == "admin")
        .bind(actor.name.trim())
        .bind(q.status.as_deref().unwrap_or(""))
        .bind(q.asset_id.as_deref().unwrap_or(""))
        .bind(q.service_principal_id.as_deref().unwrap_or(""))
        .bind(search)
        .bind(crate::table_query::parse(q.filters.as_deref())?)
        .bind(q.sort.as_deref().unwrap_or("svr"))
        .fetch_one(&mut *tx)
        .await? as usize;
    }
    let generation:String=sqlx::query_scalar(&crate::tenants::sql(&format!("{base} SELECT md5(coalesce(jsonb_agg(jsonb_build_array(svr_key,proposal,decision,assignee_id,assignee_upn,assignment_version) ORDER BY svr_key)::text,'')) FROM tasks")))
        .bind(&workspace).bind(actor.role=="admin").bind(actor.name.trim()).fetch_one(&mut *tx).await?;
    let rows: Vec<Value> = data
        .into_iter()
        .map(|mut v| {
            v.as_object_mut().unwrap().remove("_total");
            v
        })
        .collect();
    tx.commit().await?;
    let permissions = crate::permissions::effective(app, h).await?;
    Ok(
        json!({"records":rows,"total":total,"counts":counts,"next_offset":if q.offset+limit<total{Some(q.offset+limit)}else{None},
      "summary":true,"generation":generation,"evidence_version":null,"sources":[],"can_write":!app.read_only&&array(&permissions,"permissions").iter().any(|p|p=="approvals.respond"),
      "can_assign":!app.read_only&&actor.role=="admin"&&array(&permissions,"permissions").iter().any(|p|p=="permissions.manage"),
      "scope":if actor.role=="admin"{"All approvals"}else{"Assigned to you"},"choices":null,"ticket":null,"history":[]}),
    )
}
async fn read(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Read>,
) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::identity(&app, &h)?;
    for p in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, p).await?;
    }
    if let Some(kind) = q.kind.as_deref() {
        if !["asset", "application", "user", "assignee"].contains(&kind) {
            return Err(invalid("Unknown approval catalog kind."));
        }
        if kind == "assignee" && actor.role != "admin" {
            return Err(ApiError(
                StatusCode::FORBIDDEN,
                "Only administrators can assign approvals.".into(),
            ));
        }
        let mut c = app.pool.acquire().await?;
        return Ok(Json(
            choice_page(
                &mut c,
                crate::catalog_choices::Query {
                    kind: Some(kind.into()),
                    q: q.q,
                    ids: q.ids,
                    names: q.names,
                    offset: Some(q.offset as i64),
                    limit: Some(q.limit.unwrap_or(20) as i64),
                    ..Default::default()
                },
                kind == "assignee",
            )
            .await?,
        ));
    }
    let limit = q.limit.unwrap_or(100);
    if !(1..=200).contains(&limit) || q.offset > 1_000_000 {
        return Err(invalid("Invalid approvals page."));
    }
    if q.svr_key.is_none() {
        return Ok(Json(inbox(&app, &h, &actor, &q).await?));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql(
        "SET LOCAL statement_timeout='10000ms'",
    ))
    .execute(&mut *tx)
    .await?;
    let permitted:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM platform_portfolio_approval_seeds WHERE workspace=$1 AND svr_key=$2 AND ($3 OR lower(assignee_upn)=lower($4)))"))
        .bind(crate::tenants::workspace_key("DSUS")).bind(q.svr_key.as_deref().unwrap()).bind(actor.role=="admin").bind(actor.name.trim()).fetch_one(&mut *tx).await?;
    if !permitted {
        tx.commit().await?;
        return Ok(Json(
            json!({"records":[],"total":0,"counts":{},"next_offset":null,"evidence_version":null,"sources":[],"choices":if q.choices{json!({"remote":true,"assets":[],"applications":[],"assignees":[],"owners":[]})}else{Value::Null},"ticket":null,"history":[],"can_write":false,"can_assign":false,"can_edit_owner":false}),
        ));
    }
    let inputs = load(&mut tx, q.svr_key.as_deref().unwrap(), &actor, &[], &[]).await?;
    let mut rows = project(&inputs);
    rows.retain(|r| {
        inputs
            .seeds
            .iter()
            .any(|s| s["svr_key"] == r["svr_key"] && visible(s, &actor))
    });
    let permitted_key = q
        .svr_key
        .as_ref()
        .filter(|key| rows.iter().any(|r| r["svr_key"] == **key));
    let mut counts = BTreeMap::<String, usize>::new();
    for row in &rows {
        *counts.entry(text(row, "status").into()).or_default() += 1;
    }
    rows.retain(|r| {
        q.svr_key.as_ref().is_none_or(|v| r["svr_key"] == *v)
            && q.status.as_ref().is_none_or(|v| match v.as_str() {
                "Active" => ["Pending", "Deferred"].contains(&text(r, "status")),
                "Completed" => ["Approved", "Not applicable"].contains(&text(r, "status")),
                _ => r["status"] == *v,
            })
            && q.asset_id.as_ref().is_none_or(|v| {
                r["status"] == "Approved" && array(r, "asset_ids").iter().any(|id| id == v)
            })
            && q.service_principal_id.as_ref().is_none_or(|v| {
                r["status"] == "Approved"
                    && array(r, "service_principal_ids").iter().any(|id| id == v)
            })
    });
    let total = rows.len();
    let next = (q.offset.saturating_add(limit) < total).then_some(q.offset + limit);
    let selected: Vec<_> = rows.into_iter().skip(q.offset).take(limit).collect();
    let history: Vec<Value> = if let Some(key) = permitted_key {
        sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(a) FROM audit a WHERE entity_type='portfolio_approval' AND entity_id=$1 ORDER BY at DESC,id DESC LIMIT 200")).bind(key).fetch_all(&mut *tx).await?
    } else {
        vec![]
    };
    let assignees = if q.choices && actor.role == "admin" {
        selected_people(
            &mut tx,
            inputs
                .seeds
                .iter()
                .filter_map(|s| s["assignee_id"].as_str().map(str::to_owned))
                .collect(),
            true,
        )
        .await?
    } else {
        vec![]
    };
    let owners = if q.choices {
        let mut ids = BTreeSet::new();
        for asset in &inputs.assets {
            ids.extend(
                array(asset, "business_owner_ids")
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
            if let Some(id) = asset["business_owner_id"]
                .as_str()
                .filter(|id| !id.is_empty())
            {
                ids.insert(id.to_owned());
            }
        }
        selected_people(&mut tx, ids.into_iter().collect(), false).await?
    } else {
        vec![]
    };
    tx.commit().await?;
    let permissions = crate::permissions::effective(&app, &h).await?;
    let can_write = !app.read_only
        && array(&permissions, "permissions")
            .iter()
            .any(|p| p == "approvals.respond");
    let can_assign = !app.read_only
        && actor.role == "admin"
        && array(&permissions, "permissions")
            .iter()
            .any(|p| p == "permissions.manage");
    let can_edit_owner = !app.read_only
        && array(&permissions, "permissions")
            .iter()
            .any(|p| p == "portfolio.write");
    let detail =
        permitted_key.and_then(|key| inputs.tickets.iter().find(|t| t["SvrRequestKey"] == *key));
    Ok(Json(
        json!({"records":selected,"total":total,"counts":counts,"next_offset":next,"evidence_version":inputs.generation,"sources":inputs.sources,"can_write":can_write,"can_assign":can_assign,"can_edit_owner":can_edit_owner,"scope":if actor.role=="admin"{"All approvals"}else{"Assigned to you"},"choices":if q.choices{json!({"remote":true,"assets":inputs.assets,"applications":inputs.apps,"assignees":assignees,"owners":owners})}else{Value::Null},"ticket":detail,"history":history}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    svr_key: String,
    version: i64,
    evidence_version: String,
    status: String,
    asset_id: Option<String>,
    asset_ids: Option<Vec<String>>,
    service_principal_ids: Vec<String>,
    entra_not_applicable: bool,
    reason: String,
    evidence: String,
    #[serde(default)]
    owner_updates: Vec<OwnerUpdate>,
}
#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct OwnerUpdate {
    asset_id: String,
    version: i64,
    owner_id: Option<String>,
    owner_ids: Option<Vec<String>>,
}
impl OwnerUpdate {
    fn owners(&self) -> &[String] {
        self.owner_ids
            .as_deref()
            .unwrap_or(self.owner_id.as_slice())
    }
}
impl Save {
    fn assets(&self) -> &[String] {
        self.asset_ids
            .as_deref()
            .unwrap_or(self.asset_id.as_slice())
    }
}
fn validate(q: &Save) -> ApiResult<()> {
    if q.owner_updates.iter().any(|u| {
        u.owners().len() > 100
            || u.owners().iter().collect::<BTreeSet<_>>().len() != u.owners().len()
            || u.owners()
                .iter()
                .any(|id| uuid::Uuid::parse_str(id).is_err())
            || (u.owner_ids.is_some()
                && u.owner_id
                    .as_ref()
                    .is_some_and(|id| u.owners().first() != Some(id)))
    }) {
        return Err(invalid("Select distinct directory owner IDs."));
    }
    if q.owner_updates.len() > 100
        || q.owner_updates
            .iter()
            .map(|u| &u.asset_id)
            .collect::<BTreeSet<_>>()
            .len()
            != q.owner_updates.len()
        || q.owner_updates.iter().any(|u| {
            !q.assets().contains(&u.asset_id)
                || u.version < 1
                || u.version == i64::MAX
                || u.owner_id
                    .as_ref()
                    .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
        })
    {
        return Err(invalid("Owner updates require distinct selected assets, their current versions and a directory owner ID."));
    }
    if q.svr_key.is_empty()
        || q.svr_key.len() > 256
        || q.version < 0
        || q.version == i64::MAX
        || q.evidence_version.len() != 64
        || !["Approved", "Deferred", "Not applicable"].contains(&q.status.as_str())
        || q.reason.trim().is_empty()
        || q.evidence.trim().is_empty()
        || q.reason.len() > 4000
        || q.evidence.len() > 4000
    {
        return Err(invalid(
            "Supply the current review/evidence versions, disposition, reason and evidence.",
        ));
    }
    if q.assets().len() > 100
        || q.assets().iter().collect::<BTreeSet<_>>().len() != q.assets().len()
        || (q.asset_ids.is_some()
            && q.asset_id
                .as_ref()
                .is_some_and(|id| q.assets().first() != Some(id)))
        || q.service_principal_ids.len() > 100
        || q.service_principal_ids
            .iter()
            .collect::<BTreeSet<_>>()
            .len()
            != q.service_principal_ids.len()
        || q.service_principal_ids
            .iter()
            .chain(q.assets().iter())
            .any(|id| uuid::Uuid::parse_str(id).is_err() || *id != id.to_lowercase())
    {
        return Err(invalid("Select distinct catalog UUIDs."));
    }
    if q.status == "Approved"
        && (q.assets().is_empty() || (q.service_principal_ids.is_empty() != q.entra_not_applicable))
    {
        return Err(invalid(
            "Approval requires at least one asset and either Entra apps or an explicit no-app disposition.",
        ));
    }
    if q.status == "Not applicable"
        && (!q.assets().is_empty() || !q.service_principal_ids.is_empty() || q.entra_not_applicable)
    {
        return Err(invalid("Not applicable records no links."));
    }
    Ok(())
}
async fn save(State(app): State<App>, h: HeaderMap, Json(q): Json<Save>) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::write(&app, &h, "approvals.respond").await?;
    for p in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, p).await?;
    }
    validate(&q)?;
    if !q.owner_updates.is_empty() {
        crate::permissions::write(&app, &h, "portfolio.write").await?;
    }
    let workspace = crate::tenants::workspace_key("DSUS");
    let mut tx = app.pool.begin().await?;
    // Lock evidence and inventory against concurrent replacement for the entire decision.
    sqlx::query(&crate::tenants::sql("LOCK TABLE source_documents,source_entity_current,platform_shadow_relationships,platform_shadow_svr_links IN SHARE MODE")).execute(&mut *tx).await?;
    // Acquire the write-compatible lock up front when editing owners. Upgrading
    // two concurrent SHARE locks during UPDATE would otherwise deadlock.
    if q.owner_updates.is_empty() {
        sqlx::query(&crate::tenants::sql("LOCK TABLE assets IN SHARE MODE"))
            .execute(&mut *tx)
            .await?;
    } else {
        sqlx::query(&crate::tenants::sql(
            "LOCK TABLE assets IN SHARE ROW EXCLUSIVE MODE",
        ))
        .execute(&mut *tx)
        .await?;
    }
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("portfolio-approval:{workspace}:{}", q.svr_key))
    .execute(&mut *tx)
    .await?;
    let inputs = load(
        &mut tx,
        &q.svr_key,
        &actor,
        q.assets(),
        &q.service_principal_ids,
    )
    .await?;
    if !inputs
        .seeds
        .iter()
        .any(|s| s["svr_key"] == q.svr_key && visible(s, &actor))
    {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "This approval is not assigned to you.".into(),
        ));
    }
    let before = inputs.decisions.iter().find(|d| d["svr_key"] == q.svr_key);
    if q.asset_ids.is_none() && before.is_some_and(|d| array(d, "asset_ids").len() > 1) {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "This review links multiple assets. Refresh and submit the complete asset_ids list."
                .into(),
        ));
    }
    if before.and_then(|d| d["version"].as_i64()).unwrap_or(0) != q.version
        || inputs.generation != q.evidence_version
    {
        return Err(ApiError(StatusCode::CONFLICT,"The review or its source evidence changed. Refresh and review again; your draft was not saved.".into()));
    }
    let ticket = inputs
        .tickets
        .iter()
        .find(|t| t["SvrRequestKey"] == q.svr_key)
        .ok_or_else(|| invalid("Select a retained SVR in this workspace."))?;
    let mut assets = vec![];
    for id in q.assets() {
        assets.push(
            inputs
                .assets
                .iter()
                .find(|a| a["id"] == *id)
                .ok_or_else(|| invalid("Select assets from this workspace's catalog."))?,
        );
    }
    let mut applications = vec![];
    for id in &q.service_principal_ids {
        applications.push(
            inputs.apps.iter().find(|a| a["id"] == *id).ok_or_else(|| {
                invalid("Select accepted Entra applications from this workspace.")
            })?,
        );
    }
    if assets.iter().any(|a| {
        applications.iter().any(|e| {
            !text(a, "tenant").eq_ignore_ascii_case(text(e, "tenant"))
                && !text(a, "tenant").eq_ignore_ascii_case(&workspace)
        })
    }) {
        return Err(invalid(
            "The asset and Entra application must belong to the same directory workspace.",
        ));
    }
    let seed = inputs
        .seeds
        .iter()
        .find(|s| s["svr_key"] == q.svr_key)
        .ok_or_else(|| invalid("This SVR is not in the reconciliation review list."))?;
    let mut owner_changes = vec![];
    if !q.owner_updates.is_empty() {
        for update in &q.owner_updates {
            let asset = sqlx::query(&crate::tenants::sql(
                "SELECT source,management,version FROM assets WHERE id=$1 FOR UPDATE",
            ))
            .bind(&update.asset_id)
            .fetch_one(&mut *tx)
            .await?;
            if asset.get::<i64, _>("version") != update.version {
                return Err(ApiError(
                    StatusCode::CONFLICT,
                    "A selected portfolio asset changed. Refresh before saving its owner.".into(),
                ));
            }
            let before: Value = asset.get("management");
            if update.owner_ids.is_none()
                && crate::collection_contract::array(&before, "business_owner_ids").len() > 1
            {
                return Err(invalid(
                    "This asset has multiple owners. Submit the full owner_ids list.",
                ));
            }
            let mut after = before.clone();
            after["business_owner_ids"] = json!(update.owners());
            if update.owner_ids.is_none() {
                after["business_owner_id"] = json!(update.owner_id.as_deref().unwrap_or(""));
                after["business_owner"] = json!("");
            }
            after["owner_attestation"] = json!("Unverified");
            after["decision_reason"] = json!(q.reason.trim());
            after["evidence_ref"] = json!(q.evidence.trim());
            crate::portfolio::Catalog::references(
                &mut tx,
                &asset.get::<Value, _>("source"),
                &after,
            )
            .await?
            .validate(&asset.get::<Value, _>("source"), &before, &mut after)?;
            crate::validate_management(&before, &after, &q.reason, &q.evidence)?;
            sqlx::query(&crate::tenants::sql(
                "UPDATE assets SET management=$1,version=version+1,updated_at=now() WHERE id=$2",
            ))
            .bind(&after)
            .bind(&update.asset_id)
            .execute(&mut *tx)
            .await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('asset',$1,$2,'Application owner from ITSEC approval',$3,$4)")).bind(&update.asset_id).bind(&actor.name).bind(&before).bind(&after).execute(&mut *tx).await?;
            owner_changes.push(json!({"asset_id":update.asset_id,"before":before,"after":after,"version":update.version+1}));
        }
    }
    let updated_inputs = if q.owner_updates.is_empty() {
        None
    } else {
        Some(
            load(
                &mut tx,
                &q.svr_key,
                &actor,
                q.assets(),
                &q.service_principal_ids,
            )
            .await?,
        )
    };
    let reviewed_inputs = updated_inputs.as_ref().unwrap_or(&inputs);
    let reviewed_assets: Vec<_> = q
        .assets()
        .iter()
        .filter_map(|id| reviewed_inputs.assets.iter().find(|a| a["id"] == *id))
        .collect();
    let reviewed = json!({"ticket":ticket,"asset":reviewed_assets.first(),"assets":reviewed_assets,"applications":applications,"sources":inputs.sources,"reconciliation":seed,"owner_changes":owner_changes});
    let after:Value=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO platform_portfolio_approvals AS a(workspace,svr_key,version,status,asset_id,service_principal_ids,entra_not_applicable,reason,evidence,evidence_version,reviewed_evidence,updated_by,asset_ids) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10,$11,$12,$13) ON CONFLICT(workspace,svr_key) DO UPDATE SET version=EXCLUDED.version,status=EXCLUDED.status,asset_id=EXCLUDED.asset_id,asset_ids=EXCLUDED.asset_ids,service_principal_ids=EXCLUDED.service_principal_ids,entra_not_applicable=EXCLUDED.entra_not_applicable,reason=EXCLUDED.reason,evidence=EXCLUDED.evidence,evidence_version=EXCLUDED.evidence_version,reviewed_evidence=EXCLUDED.reviewed_evidence,updated_by=EXCLUDED.updated_by,updated_at=clock_timestamp() RETURNING to_jsonb(a)"))
        .bind(&workspace).bind(&q.svr_key).bind(q.version+1).bind(&q.status).bind(q.assets().first()).bind(json!(q.service_principal_ids)).bind(q.entra_not_applicable).bind(q.reason.trim()).bind(q.evidence.trim()).bind(&reviewed_inputs.generation).bind(&reviewed).bind(&actor.name).bind(json!(q.assets())).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('portfolio_approval',$1,$2,'Reviewed SVR alignment',$3,$4)")).bind(&q.svr_key).bind(&actor.name).bind(before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Assignment {
    svr_key: String,
    version: i64,
    assignee_id: Option<String>,
    reason: String,
}
async fn assign(
    State(app): State<App>,
    h: HeaderMap,
    Json(q): Json<Assignment>,
) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::write(&app, &h, "permissions.manage").await?;
    if actor.role != "admin" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Only administrators can assign approvals.".into(),
        ));
    }
    for p in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, p).await?;
    }
    if q.svr_key.is_empty()
        || q.svr_key.len() > 256
        || q.version < 0
        || q.version == i64::MAX
        || q.reason.trim().is_empty()
        || q.reason.len() > 4000
    {
        return Err(invalid(
            "Supply an approval key, current assignment version and assignment reason.",
        ));
    }
    let workspace = crate::tenants::workspace_key("DSUS");
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "LOCK TABLE source_documents,source_entity_current IN SHARE MODE",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("portfolio-approval:{workspace}:{}", q.svr_key))
    .execute(&mut *tx)
    .await?;
    let before: Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('svr_key',svr_key,'assignee_id',assignee_id,'assignee_upn',assignee_upn,'assignment_version',assignment_version) FROM platform_portfolio_approval_seeds WHERE workspace=$1 AND svr_key=$2 FOR UPDATE")).bind(&workspace).bind(&q.svr_key).fetch_optional(&mut *tx).await?.ok_or_else(|| invalid("Select an approval from this workspace's reconciliation list."))?;
    if before["assignment_version"] != q.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Assignment changed. Refresh before reassigning.".into(),
        ));
    }
    let users = selected_people(&mut tx, q.assignee_id.iter().cloned().collect(), true).await?;
    let upn = if let Some(id) = &q.assignee_id {
        let user = users.iter().find(|u| u["id"] == *id).ok_or_else(|| {
            invalid("Select an enabled user from this workspace's accepted directory.")
        })?;
        let upn = text(user, "upn").trim().to_lowercase();
        let matches = choice_page(
            &mut tx,
            crate::catalog_choices::Query {
                kind: Some("user".into()),
                names: Some(json!([upn]).to_string()),
                limit: Some(2),
                ..Default::default()
            },
            true,
        )
        .await?;
        if upn.is_empty() || array(&matches, "records").len() != 1 || matches["has_more"] == true {
            return Err(invalid("The directory user identity is ambiguous."));
        }
        Some(upn)
    } else {
        None
    };
    let after:Value=sqlx::query_scalar(&crate::tenants::sql("UPDATE platform_portfolio_approval_seeds SET assignee_id=$3,assignee_upn=$4,assignment_version=assignment_version+1,assigned_by=$5,assigned_at=clock_timestamp() WHERE workspace=$1 AND svr_key=$2 RETURNING jsonb_build_object('svr_key',svr_key,'assignee_id',assignee_id,'assignee_upn',assignee_upn,'assignment_version',assignment_version,'assigned_by',assigned_by,'assigned_at',assigned_at)")).bind(&workspace).bind(&q.svr_key).bind(&q.assignee_id).bind(upn).bind(&actor.name).fetch_one(&mut *tx).await?;
    let audit_after = json!({"assignment":after,"reason":q.reason.trim()});
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('portfolio_approval',$1,$2,'Assigned SVR alignment',$3,$4)")).bind(&q.svr_key).bind(&actor.name).bind(before).bind(audit_after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}
async fn notifications(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::require(&app, &h, "portfolio.read").await?;
    crate::permissions::require(&app, &h, "evidence.read").await?;
    let workspace = crate::tenants::workspace_key("DSUS");
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('svr_key',s.svr_key,'name',s.proposal->>'name','assignment_version',s.assignment_version,'assigned_at',s.assigned_at,'_total',count(*) OVER()) FROM platform_portfolio_approval_seeds s LEFT JOIN platform_portfolio_approvals a ON a.workspace=s.workspace AND a.svr_key=s.svr_key WHERE s.workspace=$1 AND lower(s.assignee_upn)=lower($2) AND (a.svr_key IS NULL OR s.assigned_at>a.updated_at) ORDER BY s.assigned_at DESC,s.svr_key LIMIT 20")).bind(&workspace).bind(actor.name.trim()).fetch_all(&app.pool).await?;
    Ok(Json(
        json!({"total":rows.first().and_then(|r|r["_total"].as_u64()).unwrap_or(0),"records":rows,"workspace":workspace}),
    ))
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/portfolio/approvals", get(read).put(save))
        .route(
            "/api/portfolio/approvals/assignment",
            axum::routing::put(assign),
        )
        .route("/api/portfolio/approvals/notifications", get(notifications))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn report_list_limits_queue_preserves_review_and_keeps_missing_proposals() {
        let seed = json!({"svr_key":"ITSEC-1","source_name":"report.md","source_sha256":"sourcehash","prepared_date":"2026-11-10","proposal":{"name":"Product","business_unit":"Datasite","outcome":"Both — review required","flags":["Confirm product edition"],"asset_candidates":[{"id":"old-asset","name":"Historical asset","score":88,"scope":"BU aligned","basis":["Report evidence"]}],"entra_candidates":[]}});
        let mut inputs = Inputs {
            tickets: vec![
                json!({"SvrRequestKey":"ITSEC-1","OfficialApplicationName":"Product","BusinessUnit":"Datasite"}),
                json!({"SvrRequestKey":"ITSEC-2","OfficialApplicationName":"Unmatched catalog record"}),
            ],
            assets: vec![],
            apps: vec![],
            decisions: vec![],
            seeds: vec![seed],
            paths: vec![],
            sources: vec![],
            candidate_more: false,
            generation: "current".into(),
        };
        let rows = project(&inputs);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "Pending");
        assert_eq!(rows[0]["version"], 0);
        assert_eq!(rows[0]["asset_candidates"][0]["missing"], true);
        assert_eq!(rows[0]["report"]["source_sha256"], "sourcehash");
        assert!(nested_text(&rows[0]["warnings"]).contains("Confirm product edition"));
        inputs.decisions = vec![
            json!({"svr_key":"ITSEC-1","status":"Approved","version":5,"asset_id":"reviewed-asset","service_principal_ids":["reviewed-app"]}),
        ];
        let rows = project(&inputs);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["status"], "Approved");
        assert_eq!(rows[0]["version"], 5);
        assert_eq!(rows[0]["asset_id"], "reviewed-asset");
        assert_eq!(rows[0]["service_principal_ids"], json!(["reviewed-app"]));
        inputs.tickets.clear();
        inputs.decisions.clear();
        let rows = project(&inputs);
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["source_missing"], true);
        assert_eq!(rows[0]["ready"], false);
    }
    #[test]
    fn matching_keeps_scope_and_lifecycle() {
        let ticket = json!({"SvrRequestKey":"ITSEC-1","OfficialApplicationName":"Labelbox","BusinessUnit":"Datasite","Status":"Done","AssessmentType":"Annual Reassessment"});
        let i = Inputs {
            tickets: vec![
                ticket.clone(),
                json!({"SvrRequestKey":"ITSEC-2","OfficialApplicationName":"Labelbox","AssessmentType":"Offboarding / Switching Supplier"}),
            ],
            assets: vec![
                json!({"id":"a","name":"Labelbox","business_unit":"Datasite"}),
                json!({"id":"b","name":"Labelbox","business_unit":"Grata"}),
            ],
            apps: vec![
                json!({"id":"e","name":"Datasite-Labelbox","enabled":true,"sso_type":"SAML","notes":"NOT IN USE; SSO is OFF"}),
            ],
            decisions: vec![],
            seeds: vec![
                json!({"svr_key":"ITSEC-1","proposal":{"asset_candidates":[{"id":"a","score":88}],"entra_candidates":[{"id":"e","score":88}]}}),
                json!({"svr_key":"ITSEC-2","proposal":{}}),
            ],
            paths: vec![],
            sources: vec![],
            candidate_more: false,
            generation: "generation".into(),
        };
        let r = project(&i);
        assert_eq!(r.len(), 2);
        assert_eq!(r[0]["ready"], false);
        assert_eq!(r[0]["asset_id"], "a");
        assert_eq!(
            r[0]["asset_candidates"][1]["scope"],
            "Business unit conflict"
        );
        assert_eq!(
            r[0]["entra_candidates"][0]["deployment"],
            "Inactive / SSO-off note"
        );
        assert!(nested_text(&r[0]["warnings"]).contains("offboarding"));
    }
    #[test]
    fn recursive_refs_and_ambiguous_unknown_scope() {
        let graph = BTreeMap::from([
            ("ITSEC-1".into(), BTreeSet::from(["ITSEC-2".into()])),
            (
                "ITSEC-2".into(),
                BTreeSet::from(["ITSEC-1".into(), "ITSEC-3".into()]),
            ),
        ]);
        assert_eq!(
            related("ITSEC-1", &graph),
            BTreeSet::from(["ITSEC-2".into(), "ITSEC-3".into()])
        );
        assert_eq!(
            scope(&json!({}), &json!({"business_unit":"Datasite"})),
            "SVR business unit unspecified"
        );
        assert_eq!(
            match_score(
                &json!({"OfficialApplicationName":"Launch Darkly"}),
                &json!({"name":"LaunchDarkly"})
            )
            .unwrap()
            .0,
            80
        );
        assert!(match_score(
            &json!({"OfficialApplicationName":"Sana"}),
            &json!({"name":"Asana"})
        )
        .is_none());
    }
    #[test]
    fn no_app_must_be_explicit_and_unknown_fields_fail() {
        let mut q:Save=serde_json::from_value(json!({"svr_key":"ITSEC-1","version":0,"evidence_version":"a".repeat(64),"status":"Approved","asset_id":"00000000-0000-0000-0000-000000000001","service_principal_ids":[],"entra_not_applicable":false,"reason":"Reviewed identity","evidence":"ITSEC-1"})).unwrap();
        assert!(validate(&q).is_err());
        q.entra_not_applicable = true;
        assert!(validate(&q).is_ok());
        q.status = "Not applicable".into();
        assert!(validate(&q).is_err());
    }
    #[test]
    fn multiple_assets_are_distinct_and_owner_updates_are_scoped() {
        let a = "00000000-0000-4000-8000-000000000001";
        let b = "00000000-0000-4000-8000-000000000002";
        let mut q:Save=serde_json::from_value(json!({"svr_key":"ITSEC-1","version":0,"evidence_version":"a".repeat(64),"status":"Approved","asset_ids":[a,b],"service_principal_ids":[],"entra_not_applicable":true,"reason":"Reviewed scope","evidence":"ITSEC-1"})).unwrap();
        assert!(validate(&q).is_ok());
        q.asset_ids = Some(vec![a.into(), a.into()]);
        assert!(validate(&q).is_err());
        q.asset_ids = Some(vec![a.into(), b.into()]);
        q.asset_id = Some(b.into());
        assert!(
            validate(&q).is_err(),
            "Conflicting legacy and plural inputs must fail"
        );
        q.asset_id = None;
        q.owner_updates = vec![OwnerUpdate {
            asset_id: "unselected".into(),
            version: 1,
            owner_id: None,
            owner_ids: None,
        }];
        assert!(validate(&q).is_err());
        q.owner_updates[0].asset_id = a.into();
        assert!(validate(&q).is_ok());
    }
}
