//! Compact, tenant-local AI/SVR dashboard over accepted evidence only.
use crate::{collection_contract::text, ApiResult, App};
use axum::{extract::State, http::HeaderMap, Json};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub async fn dashboard(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    for permission in [
        "insights.read",
        "evidence.read",
        "portfolio.read",
        "collection.read",
    ] {
        crate::permissions::require(&app, &h, permission).await?;
    }
    let mut tx = app.pool.begin().await?;
    for setting in [
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
        "SET LOCAL statement_timeout='30s'",
    ] {
        sqlx::query(&crate::tenants::sql(setting))
            .execute(&mut *tx)
            .await?;
    }
    // Invalidate on every accepted source generation or refresh failure. Sharing
    // a compact result avoids rebuilding inventories for simultaneous viewers.
    let generation: String = sqlx::query_scalar(&crate::tenants::sql("SELECT md5(coalesce(jsonb_agg(jsonb_build_array(d.id,d.sha256,d.imported_at,d.metadata,d.source_completed_at,c.last_error) ORDER BY d.id)::text,'')) FROM source_documents d LEFT JOIN source_connections c ON c.id=d.id WHERE d.id IN ('users','enterprise','access','shadow_ai','defender_cloud_apps','defender_endpoint','entra_devices','svr')")).fetch_one(&mut *tx).await?;
    let workspace = crate::tenants::workspace_key("DSUS");
    let review_generation:String=sqlx::query_scalar(&crate::tenants::sql("SELECT md5(coalesce(jsonb_agg(jsonb_build_array(app_id,version) ORDER BY app_id)::text,'')) FROM platform_shadow_svr_links WHERE workspace=$1"))
        .bind(&workspace).fetch_one(&mut *tx).await?;
    let relationships = crate::shadow_relationships::generation(&mut tx).await?;
    let key = (
        workspace,
        format!(
            "{generation}:{review_generation}:{relationships}:{}",
            crate::shadow_ai::selection(&mut tx).await?
        ),
    );
    type Cached = (
        (String, String),
        Option<chrono::DateTime<chrono::Utc>>,
        Value,
    );
    static CACHE: tokio::sync::Mutex<Option<Cached>> = tokio::sync::Mutex::const_new(None);
    let mut cache = CACHE.lock().await;
    if let Some((previous, expires, result)) = &*cache {
        if previous == &key && crate::shadow_ai::cache_is_current(*expires, chrono::Utc::now()) {
            tx.commit().await?;
            return Ok(Json(result.clone()));
        }
    }
    let (report, people) = crate::shadow_ai::dashboard_evidence(&mut tx).await?;
    let tenant = text(&report, "tenant_id");
    let svr_source: Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',d.id,'collected_at',d.source_completed_at,'last_error',c.last_error) FROM source_documents d LEFT JOIN source_connections c ON c.id=d.id WHERE d.id='svr' AND d.sha256<>'' AND d.metadata->>'collection_status' IS DISTINCT FROM 'Pending'"))
        .fetch_optional(&mut *tx).await?;
    let tickets: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='svr' AND collection='Records' AND tenant_id IN ($1,$2,'')"))
        .bind(tenant).bind(crate::tenants::workspace_key("DSUS")).fetch_all(&mut *tx).await?;
    let links = crate::shadow_links::load(&mut tx).await?;
    let expires = crate::shadow_ai::cache_expiration(&report);
    let result = project_with_links(&report, &people, &tickets, svr_source.as_ref(), &links);
    tx.commit().await?;
    *cache = Some((key, expires, result.clone()));
    Ok(Json(result))
}

fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn normalized(value: &str) -> String {
    value
        .to_lowercase()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn ai(app: &Value) -> bool {
    [
        "generativeAi",
        "aiModelProvider",
        "mcpServer",
        "clientAiApp",
    ]
    .iter()
    .any(|c| app["category"] == *c || array(app, "categories").iter().any(|v| v == c))
}
fn project_with_links(
    report: &Value,
    people: &BTreeMap<String, BTreeSet<String>>,
    tickets: &[Value],
    svr_source: Option<&Value>,
    links: &[Value],
) -> Value {
    let mut apps: BTreeMap<String, Value> = array(report, "catalog")
        .iter()
        .chain(array(report, "apps"))
        .filter(|a| ai(a))
        .map(|a| (text(a, "id").to_owned(), a.clone()))
        .collect();
    let mut names: BTreeMap<String, usize> = BTreeMap::new();
    for app in apps.values() {
        *names.entry(normalized(text(app, "name"))).or_default() += 1;
    }
    let mut groups = json!({});
    let available = report["status"] != "Not collected" && !report["status"].is_null();
    let mut classified = Vec::new();
    for (id, app) in &mut apps {
        let name = normalized(text(app, "name"));
        let ids: BTreeSet<_> = array(app, "entra_applications")
            .iter()
            .flat_map(|e| {
                [
                    text(e, "id").to_ascii_lowercase(),
                    text(e, "app_id").to_ascii_lowercase(),
                ]
            })
            .filter(|s| !s.is_empty())
            .collect();
        let mut references = BTreeMap::new();
        for ticket in tickets {
            let key = text(ticket, "SvrRequestKey");
            if key.is_empty() {
                continue;
            }
            // A single stored Entra candidate is usable as a reference, never as
            // approval. Ambiguous candidate arrays cannot establish an ID link.
            let candidates = array(ticket, "ApplicationCandidates");
            let id_match = candidates.len() == 1
                && ["ServicePrincipalId", "AppId"]
                    .iter()
                    .any(|field| ids.contains(&text(&candidates[0], field).to_ascii_lowercase()));
            let ticket_name = normalized(text(ticket, "OfficialApplicationName"));
            let name_match =
                !name.is_empty() && names.get(&name) == Some(&1) && name == ticket_name;
            if id_match || name_match {
                references.insert(key.to_owned(), json!({"key":key,"business_unit":ticket["BusinessUnit"],"status":ticket["Status"],"basis":if id_match {"Stored Entra candidate"} else {"Exact application name"}}));
            }
        }
        let candidates = references.values().cloned().collect::<Vec<_>>();
        let review = links.iter().find(|r| r["app_id"] == *id);
        let mut missing_svr_keys = Vec::new();
        if let Some(review) = review.filter(|r| r["mode"] == "Reviewed") {
            references.clear();
            for key in array(review, "svr_keys").iter().filter_map(Value::as_str) {
                if let Some(ticket) = tickets.iter().find(|t| t["SvrRequestKey"] == key) {
                    references.insert(key.to_owned(),json!({"key":key,"business_unit":ticket["BusinessUnit"],"status":ticket["Status"],"basis":"Reviewed SVR link"}));
                } else {
                    missing_svr_keys.push(key.to_owned());
                }
            }
        }
        let bucket = if svr_source.is_none() {
            "unclassified"
        } else if references.is_empty() {
            "shadow"
        } else {
            "verified"
        };
        let risk = app["risk_score"]
            .as_i64()
            .filter(|s| (0..=10).contains(s) && app["risk_conflict"] != true);
        classified.push(
            json!({"id":id,"name":app["name"],"users":if app["users"].is_null() {None} else {Some(people.get(id).map_or(0,BTreeSet::len))},"risk_score":risk,
            "bucket":bucket,"high_risk":bucket=="shadow" && risk.is_some_and(|s| s<=6),
            "svr_records":references.into_values().collect::<Vec<_>>(),"svr_candidates":candidates,"svr_review":review,"missing_svr_keys":missing_svr_keys}),
        );
    }
    classified.sort_by_key(|a| normalized(text(a, "name")));
    for bucket in ["verified", "shadow", "high_risk"] {
        let rows: Vec<_> = classified
            .iter()
            .filter(|a| {
                if bucket == "high_risk" {
                    a["high_risk"] == true
                } else {
                    a["bucket"] == bucket
                }
            })
            .cloned()
            .collect();
        let users: BTreeSet<_> = rows
            .iter()
            .filter_map(|a| people.get(text(a, "id")))
            .flatten()
            .collect();
        let unknown = rows.iter().filter(|a| a["users"].is_null()).count();
        let counts_available = available && svr_source.is_some();
        groups[bucket] = json!({"apps":if counts_available {Some(rows.len())} else {None},
            "users":if counts_available && (rows.is_empty() || unknown<rows.len()) {Some(users.len())} else {None},
            "unknown_user_apps":unknown,"records":rows});
    }
    let mut freshness: Vec<_> = array(report,"sources").iter().map(|s| json!({"name":s["id"],"source":s["id"],"status":if s["last_error"].is_null(){"Accepted"}else{"Failed refresh; retained evidence"},"collected_at":s["collected_at"]})).collect();
    freshness.push(json!({"name":"Software vendor requests","source":"svr","status":match svr_source {None=>"Not collected",Some(s) if !s["last_error"].is_null()=>"Failed refresh; retained evidence",_=>"Accepted"},"collected_at":svr_source.map(|s| &s["collected_at"])}));
    json!({"available":available,"svr_available":svr_source.is_some(),"status":report["status"],"groups":groups,
        "from":report["window_start"],"to":report["window_end"],"freshness":freshness,
        "unclassified_apps":classified.iter().filter(|a| a["bucket"]=="unclassified").count(),
        "unknown_risk_apps":classified.iter().filter(|a| a["bucket"]=="shadow" && a["risk_score"].is_null()).count(),
        "scope":"AI categories only. SVR references are authoritative for security approval within their product and lifecycle scope; verified means a reference was found, so inspect its decision and lifecycle. Shadow means no matching record in collected SVR evidence; it does not prove that no ticket exists. High risk is a shadow app with Defender score 0–6 (10 is safest). Users are unique matched directory people per pane; unresolved identities are excluded. High risk is a subset of shadow apps; pane totals are not additive."})
}

#[cfg(test)]
fn project(
    report: &Value,
    people: &BTreeMap<String, BTreeSet<String>>,
    tickets: &[Value],
    svr_source: Option<&Value>,
) -> Value {
    project_with_links(report, people, tickets, svr_source, &[])
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_links_override_candidates_and_reset_without_editing_evidence() {
        let report = json!({"status":"Collected","apps":[{"id":"app","name":"Candidate","category":"generativeAi"}]});
        let tickets = vec![
            json!({"SvrRequestKey":"SVR-1","OfficialApplicationName":"Candidate"}),
            json!({"SvrRequestKey":"SVR-2","OfficialApplicationName":"Different"}),
        ];
        let project = |mode: &str, keys: Value| {
            project_with_links(
                &report,
                &BTreeMap::new(),
                &tickets,
                Some(&json!({})),
                &[json!({"app_id":"app","mode":mode,"svr_keys":keys,"version":1})],
            )
        };
        let linked = project("Reviewed", json!(["SVR-2"]));
        let row = &linked["groups"]["verified"]["records"][0];
        assert_eq!(row["svr_records"][0]["key"], "SVR-2");
        assert_eq!(row["svr_candidates"][0]["key"], "SVR-1");
        assert_eq!(
            project("Reviewed", json!([]))["groups"]["shadow"]["apps"],
            1
        );
        assert_eq!(
            project("Automatic", json!([]))["groups"]["verified"]["records"][0]["svr_records"][0]
                ["key"],
            "SVR-1"
        );
        let missing = project("Reviewed", json!(["SVR-removed"]));
        assert_eq!(
            missing["groups"]["shadow"]["records"][0]["missing_svr_keys"],
            json!(["SVR-removed"])
        );
        assert_eq!(tickets[0]["OfficialApplicationName"], "Candidate");
    }
    #[test]
    fn risk_svr_and_unique_users() {
        let apps:Vec<_>=(0..=10).map(|i|json!({"id":i.to_string(),"name":format!("App {i}"),"category":"generativeAi","users":1,"risk_score":i})).collect();
        let people = (0..=10)
            .map(|i| (i.to_string(), BTreeSet::from(["user-1".into()])))
            .collect();
        let report = json!({"status":"Collected","apps":apps});
        let tickets = json!([{"SvrRequestKey":"ITSEC-1","OfficialApplicationName":"APP 0"}]);
        let result = project(
            &report,
            &people,
            tickets.as_array().unwrap(),
            Some(&json!({})),
        );
        assert_eq!(result["groups"]["verified"]["apps"], 1);
        assert_eq!(result["groups"]["shadow"]["apps"], 10);
        assert_eq!(result["groups"]["high_risk"]["apps"], 6);
        assert_eq!(result["groups"]["high_risk"]["users"], 1);
        assert_eq!(
            result["groups"]["verified"]["records"][0]["svr_records"][0]["key"],
            "ITSEC-1"
        );
        let unknown = project(&report, &people, &[], None);
        assert!(unknown["groups"]["shadow"]["apps"].is_null());
        assert_eq!(unknown["unclassified_apps"], 11);
    }
    #[test]
    fn unknown_conflicting_risk_and_ambiguous_names() {
        let report = json!({"status":"Collected","apps":[
            {"id":"1","name":"Same","category":"generativeAi","users":null,"risk_score":null},
            {"id":"2","name":"Same","category":"generativeAi","users":0,"risk_score":0,"risk_conflict":true},
            {"id":"3","name":"Not AI","category":"other","users":40,"risk_score":0},
            {"id":"4","name":"Risk zero","category":"clientAiApp","users":0,"risk_score":0}
        ]});
        let tickets = json!([{"SvrRequestKey":"ITSEC-2","OfficialApplicationName":"Same"}]);
        let r = project(
            &report,
            &BTreeMap::new(),
            tickets.as_array().unwrap(),
            Some(&json!({})),
        );
        assert_eq!(r["groups"]["verified"]["apps"], 0);
        assert_eq!(r["groups"]["shadow"]["apps"], 3);
        assert_eq!(r["groups"]["high_risk"]["apps"], 1);
        assert_eq!(r["unknown_risk_apps"], 2);
        assert_eq!(r["groups"]["shadow"]["unknown_user_apps"], 1);
    }
}
