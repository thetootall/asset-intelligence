//! Read-only binding for JSON-defined Group Activity dashboards.
use crate::{invalid, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    Json,
};
use chrono::{DateTime, Duration, Utc};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgConnection;
use std::collections::{BTreeMap, BTreeSet};

pub const ORIGINS: &[&str] = &["Entra only", "On-prem only", "Synced match"];
pub const METRICS: &[&str] = &[
    "groups",
    "assigned_groups",
    "groups_with_app_activity",
    "groups_with_query_evidence",
    "unmatched_query_occurrences",
];
pub const BREAKDOWNS: &[&str] = &["origin", "group_type"];
pub const COLUMNS: &[&str] = &[
    "group_name",
    "origin",
    "group_type",
    "entra_id",
    "ad_id",
    "sid",
    "cloud_observed_at",
    "ad_observed_at",
    "owner_status",
    "owner_names",
    "owner_unreadable",
    "last_observed_change_at",
    "configured_apps",
    "observed_apps",
    "query_occurrences",
    "last_query_at",
    "query_evidence",
];

#[derive(Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Options {
    lookback_days: Option<u32>,
    group_origin: Option<String>,
}

pub async fn allowed(app: &App, h: &HeaderMap) -> ApiResult<()> {
    for source in [
        "groups",
        "assignments",
        "access",
        "defender_identity_queries",
        "onprem_ad",
    ] {
        crate::insights::require(app, h, source).await?;
    }
    Ok(())
}
pub async fn dashboard(
    State(app): State<App>,
    h: HeaderMap,
    Query(options): Query<Options>,
) -> ApiResult<Json<Value>> {
    allowed(&app, &h).await?;
    let days = options.lookback_days.unwrap_or(30);
    if !matches!(days, 7 | 30 | 90)
        || options
            .group_origin
            .as_deref()
            .is_some_and(|o| !ORIGINS.contains(&o))
    {
        return Err(invalid(
            "Choose a 7, 30 or 90 day query window and a supported inventory origin.",
        ));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout = '20s'"))
        .execute(&mut *tx)
        .await?;
    let result = load(&mut tx, days, options.group_origin.as_deref()).await?;
    tx.commit().await?;
    Ok(Json(result))
}

const MAX_GROUPS: usize = 50_000;
const MAX_EVIDENCE: usize = 200_000;
async fn load(c: &mut PgConnection, days: u32, filter: Option<&str>) -> ApiResult<Value> {
    let end = Utc::now() - Duration::hours(2);
    let start = end - Duration::days(i64::from(days));
    let entra:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_entity_current WHERE source_id='groups' AND collection='Resources' AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='groups') LIMIT 50001")).fetch_all(&mut *c).await?;
    let ad: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(&format!(
        "SELECT data FROM {} WHERE collection='Records' AND data->>'kind'='group' LIMIT 50001",
        crate::insights_ad::RELATION
    )))
    .fetch_all(&mut *c)
    .await?;
    let assignments:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT jsonb_build_object('group_id',lower(coalesce(nullif(data->>'GroupObjectId',''),data->>'PrincipalId')),'app_id',lower(coalesce(nullif(data->>'ServicePrincipalId',''),parent_id))) FROM source_entity_current WHERE source_id='assignments' AND collection='Records' AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='assignments' AND lower(coalesce(metadata->>'collection_status',metadata->>'CollectionStatus'))='complete') AND lower(data->>'PrincipalType')='group' AND coalesce(data->>'DeletedDateTime','')='' LIMIT 200001")).fetch_all(&mut *c).await?;
    let app_activity: Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('app_id',lower(object_id),'activity',data->'ThirtyDayInteractiveSignInCount') FROM source_entity_current WHERE source_id='access' AND collection='Records' AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='access') LIMIT 200001")).fetch_all(&mut *c).await?;
    let queries: Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('target',lower(btrim(data->>'QueryTarget')),'occurrences',sum(event_count),'last_seen',max(event_time)) FROM source_identity_events WHERE source_id='defender_identity_queries' AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='defender_identity_queries') AND retired_at IS NULL AND event_time >= $1 AND event_time < $2 GROUP BY lower(btrim(data->>'QueryTarget')) LIMIT 200001")).bind(start).bind(end).fetch_all(&mut *c).await?;
    if entra.len() > MAX_GROUPS
        || ad.len() > MAX_GROUPS
        || [&assignments, &app_activity, &queries]
            .iter()
            .any(|r| r.len() > MAX_EVIDENCE)
    {
        return Err(invalid(
            "Group Activity exceeded its bounded evidence size; no partial totals were returned.",
        ));
    }
    let documents:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'status',coalesce(metadata->>'collection_status',metadata->>'CollectionStatus','Unknown'),'at',source_completed_at) FROM source_documents WHERE id IN ('groups','onprem_ad','assignments','access','defender_identity_queries')")).fetch_all(&mut *c).await?;
    let platform_ad: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT metadata FROM platform_ad_snapshot WHERE singleton",
    ))
    .fetch_optional(&mut *c)
    .await?;
    let query_cover: bool=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(range_agg(tstzrange((metadata->>'WindowStart')::timestamptz,(metadata->>'WindowEnd')::timestamptz,'[)')) @> tstzrange($1,$2,'[)'),false) FROM source_interval_index WHERE source_id='defender_identity_queries' AND tenant_id=(SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='defender_identity_queries') AND retired_at IS NULL AND (metadata->>'WindowEnd')::timestamptz>$1 AND (metadata->>'WindowStart')::timestamptz<$2")).bind(start).bind(end).fetch_one(&mut *c).await?;
    let doc = |id: &str| {
        documents
            .iter()
            .find(|d| field(d, "id") == id)
            .unwrap_or(&Value::Null)
    };
    let mut ad_time = ad.iter().filter_map(|r| utc(&r["observed_at"])).max();
    if ad_time.is_none() && platform_ad.is_none() {
        ad_time = utc(&doc("onprem_ad")["at"]);
    }
    let ad_status = platform_ad.as_ref().map_or_else(
        || field(doc("onprem_ad"), "status"),
        |v| field(v, "CollectionStatus"),
    );
    let entra_time = utc(&doc("groups")["at"]);
    let mut result = project(
        &entra,
        &ad,
        &assignments,
        &app_activity,
        &queries,
        entra_time,
        field(doc("assignments"), "status").eq_ignore_ascii_case("complete"),
        query_cover,
        filter,
    );
    result["freshness"] = json!([
        {"name":"Entra groups","status":freshness(field(doc("groups"),"status"),entra_time,7),"collected_at":entra_time},
        {"name":"On-premises AD snapshot","status":freshness(ad_status,ad_time,30),"collected_at":ad_time},
        {"name":"Configured application assignments","status":freshness(field(doc("assignments"),"status"),utc(&doc("assignments")["at"]),7),"collected_at":doc("assignments")["at"]},
        {"name":"Application sign-in observations (accepted 30-day counters)","status":freshness(field(doc("access"),"status"),utc(&doc("access")["at"]),7),"collected_at":doc("access")["at"]},
        {"name":"Defender directory queries (selected window)","status":if query_cover {"Complete selected window"} else {"Incomplete coverage or not collected"},"collected_at":doc("defender_identity_queries")["at"],"from":start,"to":end}
    ]);
    result["scope"]=json!("One row per matched or unmatched group. Assignment is configured access; application activity is observed across the app, not group-attributed. A directory query is a reference, not evidence of access granted by a group. No evidence observed does not mean unused. Retained on-premises inventory is not a live directory read.");
    result["from"] = json!(start);
    result["to"] = json!(end);
    Ok(result)
}

fn field<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
fn utc(v: &Value) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v.as_str()?)
        .ok()
        .map(|d| d.with_timezone(&Utc))
}
fn key(v: &str) -> String {
    v.trim().to_lowercase()
}
fn sid(v: &str) -> Option<String> {
    let s = key(v);
    s.strip_prefix("s-1-").filter(|tail| {
        tail.split('-').count() >= 2
            && tail
                .split('-')
                .all(|p| !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()))
    })?;
    Some(s)
}
fn cloud_sid_key(g: &Value) -> Option<String> {
    (g["OnPremisesSyncEnabled"] == true)
        .then(|| sid(field(g, "OnPremisesSecurityIdentifier")))
        .flatten()
}
fn guid(v: &str) -> Option<String> {
    uuid::Uuid::parse_str(v).ok().map(|v| v.to_string())
}
fn freshness(status: &str, at: Option<DateTime<Utc>>, days: i64) -> String {
    if let Some(at) = at {
        let state = if status.is_empty() {
            "Unknown coverage"
        } else {
            status
        };
        if Utc::now() - at > Duration::days(days) {
            format!("Stale · {state}")
        } else {
            state.to_owned()
        }
    } else {
        "Unknown".into()
    }
}
fn group_type(cloud: &Value, ad: &Value) -> &'static str {
    if cloud.is_null() {
        return if ad["attributes.GroupCategory"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("distribution"))
        {
            "AD distribution"
        } else if ad["attributes.GroupCategory"]
            .as_str()
            .is_some_and(|s| s.eq_ignore_ascii_case("security"))
        {
            "AD security"
        } else {
            "AD group"
        };
    }
    if cloud["GroupTypes"]
        .as_array()
        .is_some_and(|v| v.iter().any(|t| t == "Unified"))
    {
        "Microsoft 365"
    } else {
        match (
            cloud["SecurityEnabled"].as_bool(),
            cloud["MailEnabled"].as_bool(),
        ) {
            (Some(true), Some(true)) => "Mail-enabled security",
            (Some(true), Some(false)) => "Security",
            (Some(false), Some(true)) => "Distribution",
            _ => "Unknown",
        }
    }
}

// Exact targets only: entire normalized group SID or AD distinguished name,
// resolved to a unique inventory row. Never infer from IP, bare name or text.
fn add_target(targets: &mut BTreeMap<String, Option<usize>>, value: String, row: usize) {
    targets
        .entry(value)
        .and_modify(|existing| {
            if *existing != Some(row) {
                *existing = None;
            }
        })
        .or_insert(Some(row));
}
#[allow(clippy::too_many_arguments)]
fn project(
    entra: &[Value],
    ad: &[Value],
    assignments: &[Value],
    apps: &[Value],
    queries: &[Value],
    entra_at: Option<DateTime<Utc>>,
    assignments_complete: bool,
    queries_complete: bool,
    filter: Option<&str>,
) -> Value {
    let mut ad_sid: BTreeMap<String, Vec<usize>> = BTreeMap::new();
    let mut cloud_sid: BTreeMap<String, usize> = BTreeMap::new();
    for (n, a) in ad.iter().enumerate() {
        if let Some(s) = sid(field(a, "sid")) {
            ad_sid.entry(s).or_default().push(n);
        }
    }
    for g in entra {
        if let Some(s) = cloud_sid_key(g) {
            *cloud_sid.entry(s).or_default() += 1;
        }
    }
    let mut matched = BTreeSet::new();
    let mut rows = Vec::new();
    let mut targets = BTreeMap::new();
    let mut configured: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for row in assignments {
        if let (Some(group), Some(app)) = (guid(field(row, "group_id")), guid(field(row, "app_id")))
        {
            configured.entry(group).or_default().insert(app);
        }
    }
    let activity: BTreeMap<_, _> = apps
        .iter()
        .filter_map(|r| Some((guid(field(r, "app_id"))?, r["activity"].as_i64()?)))
        .collect();
    for cloud in entra {
        let s = cloud_sid_key(cloud);
        let ad_row = s
            .as_ref()
            .filter(|s| cloud_sid.get(*s) == Some(&1))
            .and_then(|s| ad_sid.get(s))
            .filter(|v| v.len() == 1)
            .map(|v| v[0]);
        if let Some(i) = ad_row {
            matched.insert(i);
        }
        let ad_data = ad_row.map_or(&Value::Null, |i| &ad[i]);
        let row_ix = rows.len();
        if let Some(s) = s {
            add_target(&mut targets, s, row_ix);
        }
        let dn = key(field(ad_data, "dn"));
        if !dn.is_empty() {
            add_target(&mut targets, dn, row_ix);
        }
        rows.push(group_row(
            cloud,
            ad_data,
            entra_at,
            &configured,
            &activity,
            assignments_complete,
        ));
    }
    for (_, a) in ad.iter().enumerate().filter(|(i, _)| !matched.contains(i)) {
        if let Some(s) = sid(field(a, "sid")) {
            add_target(&mut targets, s, rows.len());
        }
        let dn = key(field(a, "dn"));
        if !dn.is_empty() {
            add_target(&mut targets, dn, rows.len());
        }
        rows.push(group_row(
            &Value::Null,
            a,
            entra_at,
            &configured,
            &activity,
            assignments_complete,
        ));
    }
    let mut unmatched = 0_i64;
    for q in queries {
        let count = q["occurrences"].as_i64().filter(|n| *n > 0).unwrap_or(0);
        if let Some(Some(row)) = targets.get(&key(field(q, "target"))) {
            rows[*row]["query_occurrences"] = json!(rows[*row]["query_occurrences"]
                .as_i64()
                .unwrap_or(0)
                .saturating_add(count));
            if utc(&q["last_seen"]) > utc(&rows[*row]["last_query_at"]) {
                rows[*row]["last_query_at"] = q["last_seen"].clone();
            }
        } else {
            unmatched = unmatched.saturating_add(count);
        }
    }
    for r in &mut rows {
        r["query_evidence"] = json!(if r["query_occurrences"].as_i64().unwrap_or(0) > 0 {
            "Observed reference"
        } else if queries_complete {
            "No evidence observed"
        } else {
            "Unknown coverage; no evidence observed"
        });
        if queries_complete && r["query_occurrences"].is_null() {
            r["query_occurrences"] = json!(0);
        }
    }
    rows.retain(|r| filter.is_none_or(|v| r["origin"] == v));
    rows.sort_by(|a, b| {
        key(field(a, "group_name"))
            .cmp(&key(field(b, "group_name")))
            .then(field(a, "entra_id").cmp(field(b, "entra_id")))
            .then(field(a, "ad_id").cmp(field(b, "ad_id")))
    });
    let by = |column| {
        let mut counts = BTreeMap::new();
        for r in &rows {
            *counts.entry(field(r, column)).or_insert(0) += 1;
        }
        counts
            .into_iter()
            .map(|(label, count)| json!({"label":label,"count":count}))
            .collect::<Vec<_>>()
    };
    json!({"available":true,"breakdowns":{"origin":by("origin"),"group_type":by("group_type")},
      "groups":rows.len(),"assigned_groups":rows.iter().filter(|r|r["configured_apps"].as_i64().unwrap_or(0)>0).count(),
      "groups_with_app_activity":rows.iter().filter(|r|r["observed_apps"].as_i64().unwrap_or(0)>0).count(),
      "groups_with_query_evidence":rows.iter().filter(|r|r["query_occurrences"].as_i64().unwrap_or(0)>0).count(),
      "unmatched_query_occurrences":unmatched,"records":rows})
}
fn group_row(
    cloud: &Value,
    ad: &Value,
    entra_at: Option<DateTime<Utc>>,
    configured: &BTreeMap<String, BTreeSet<String>>,
    activity: &BTreeMap<String, i64>,
    complete: bool,
) -> Value {
    let id = guid(field(cloud, "ResourceId")).or_else(|| guid(field(cloud, "Id")));
    let assigned = id.as_ref().and_then(|id| configured.get(id));
    let count = assigned.map(BTreeSet::len);
    let seen = assigned.map(|ids| {
        ids.iter()
            .filter(|app| activity.get(*app).is_some_and(|n| *n > 0))
            .count()
    });
    let name = if field(cloud, "DisplayName").is_empty() {
        field(ad, "display_name")
    } else {
        field(cloud, "DisplayName")
    };
    json!({"group_name":name,"origin":if cloud.is_null(){"On-prem only"}else if ad.is_null(){"Entra only"}else{"Synced match"},
        "group_type":group_type(cloud,ad),"entra_id":id,"ad_id":ad["id"],
        "sid":sid(field(cloud,"OnPremisesSecurityIdentifier")).or_else(||sid(field(ad,"sid"))),
        "cloud_observed_at":if cloud.is_null(){None}else{entra_at},"ad_observed_at":ad["observed_at"],
        "owner_status":cloud["GraphRelationshipStatus_groupOwners"].as_str().unwrap_or(if cloud.is_null(){"Not collected (on-premises)"}else{"Unknown"}),
        "owner_names":cloud["GraphRelationshipDisplayNames_groupOwners"],"owner_unreadable":cloud["GraphRelationshipUnreadableNameCount_groupOwners"],
        "last_observed_change_at":cloud["LastObservedChangeAt"],
        "configured_apps":count.or_else(||(complete && !cloud.is_null()).then_some(0)),
        "observed_apps":seen.filter(|n|*n>0 || assigned.is_some_and(|ids|ids.iter().all(|id|activity.contains_key(id))))})
}

#[cfg(test)]
pub(crate) async fn verify_dashboard_fixture(app: &App, headers: &HeaderMap) -> anyhow::Result<()> {
    use axum::{
        body::{to_bytes, Body},
        http::{Request, StatusCode},
    };
    use tower::ServiceExt;
    let groups = crate::insights::routes().with_state(app.clone());
    let request = |allowed| {
        let mut r = Request::builder()
            .uri("/api/insights/dashboard/groups?lookback_days=7&group_origin=Entra+only");
        if allowed {
            r.headers_mut().unwrap().extend(headers.clone());
        }
        r.body(Body::empty()).unwrap()
    };
    let denied = groups.clone().oneshot(request(false)).await?;
    assert!(matches!(
        denied.status(),
        StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN
    ));
    let response = groups.oneshot(request(true)).await?;
    let status = response.status();
    let body = to_bytes(response.into_body(), 1024 * 1024).await?;
    assert_eq!(status, StatusCode::OK, "{}", String::from_utf8_lossy(&body));
    let data: Value = serde_json::from_slice(&body)?;
    assert_eq!(data["groups"], 1);
    assert_eq!(data["records"][0]["origin"], "Entra only");
    assert_eq!(
        data["records"][0]["query_evidence"],
        "Unknown coverage; no evidence observed"
    );
    assert_eq!(data["freshness"][1]["name"], "On-premises AD snapshot");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_stable_joins_resolve_and_evidence_stays_separate() {
        let group = "11111111-1111-4111-8111-111111111111";
        let orphan = "22222222-2222-4222-8222-222222222222";
        let app = "33333333-3333-4333-8333-333333333333";
        let cloud = [
            json!({"ResourceId":group,"OnPremisesSecurityIdentifier":"S-1-5-21-10","OnPremisesSyncEnabled":true,"DisplayName":"A","MailEnabled":false,"SecurityEnabled":true,"GraphRelationshipStatus_groupOwners":"Observed","GraphRelationshipDisplayNames_groupOwners":"Sample Owner"}),
            json!({"ResourceId":orphan,"DisplayName":"B","GroupTypes":["Unified"]}),
        ];
        let ad = [
            json!({"id":"ad:a","sid":"s-1-5-21-10","dn":"CN=Group A,DC=example,DC=invalid","observed_at":"2026-01-01T00:00:00Z"}),
            json!({"id":"ad:c","sid":"s-1-5-21-20","dn":"CN=Group C,DC=example,DC=invalid","display_name":"C"}),
            json!({"id":"ad:d","sid":"s-1-5-21-20","dn":"CN=Group D,DC=example,DC=invalid","display_name":"D"}),
        ];
        let assignments = [
            json!({"group_id":group,"app_id":app}),
            json!({"group_id":"A","app_id":app}),
        ];
        let apps = [json!({"app_id":app,"activity":8})];
        let queries = [
            json!({"target":"CN=Group A,DC=example,DC=invalid","occurrences":3,"last_seen":"2026-12-15T00:00:00Z"}),
            json!({"target":"A","occurrences":7}),
            json!({"target":"s-1-5-21-20","occurrences":4}),
            json!({"target":"192.0.2.5","occurrences":11}),
        ];
        let v = project(
            &cloud,
            &ad,
            &assignments,
            &apps,
            &queries,
            None,
            true,
            false,
            None,
        );
        assert_eq!(v["groups"], 4);
        assert_eq!(v["unmatched_query_occurrences"], 22);
        let first = &v["records"][0];
        assert_eq!(first["origin"], "Synced match");
        assert_eq!(first["entra_id"], group);
        assert_eq!(first["ad_id"], "ad:a");
        assert_eq!(first["owner_names"], "Sample Owner");
        assert_eq!(first["configured_apps"], 1);
        assert_eq!(first["observed_apps"], 1);
        assert_eq!(first["query_occurrences"], 3);
        assert_eq!(v["records"][1]["group_type"], "Microsoft 365");
        assert!(v["records"][1]["query_occurrences"].is_null());
        assert_eq!(
            v["records"][1]["query_evidence"],
            "Unknown coverage; no evidence observed"
        );
        assert_eq!(v["records"][2]["origin"], "On-prem only");
        let filtered = project(
            &cloud,
            &ad,
            &assignments,
            &apps,
            &queries,
            None,
            true,
            true,
            Some("Entra only"),
        );
        assert_eq!(filtered["groups"], 1);
        assert_eq!(
            filtered["records"][0]["query_evidence"],
            "No evidence observed"
        );
        assert!(freshness("Unknown", utc(&ad[0]["observed_at"]), 30).starts_with("Stale"));
    }
}
