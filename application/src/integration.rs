//! Cross-tenant integration assessment.  This is a read-only evidence and
//! mapping workspace; it plans relationships but never migrates tenant data.
use crate::{tenants, ApiError, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::{get, post},
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use uuid::Uuid;

const MICROSOFT_OWNER_ORG: &str = "f8cdef31-a31e-4b4a-93e4-5f571e91255a";

async fn administrator(app: &App, headers: &HeaderMap, write: bool) -> ApiResult<String> {
    if tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Tenant Manager is available from the DSUS workspace.".into(),
        ));
    }
    let user = if write {
        crate::permissions::write(app, headers, "integration.manage").await?
    } else {
        crate::permissions::require(app, headers, "integration.read").await?
    };
    Ok(user.name)
}
fn normalized(value: &str) -> String {
    value
        .to_ascii_lowercase()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric())
        .collect()
}
fn email(value: &str) -> String {
    value.trim().to_ascii_lowercase()
}
// Build ambiguity-aware keys once; duplicate keys never become automatic matches.
struct CandidateIndex<'a> {
    keys: [BTreeMap<String, Option<&'a Value>>; 3],
}
impl<'a> CandidateIndex<'a> {
    fn new(destinations: &'a [Value]) -> Self {
        let mut keys: [BTreeMap<String, Option<&'a Value>>; 3] = Default::default();
        for row in destinations {
            for (map, key) in keys.iter_mut().zip(Self::keys(row)) {
                if !key.is_empty() {
                    map.entry(key)
                        .and_modify(|value| *value = None)
                        .or_insert(Some(row));
                }
            }
        }
        Self { keys }
    }
    fn keys(row: &Value) -> [String; 3] {
        [
            email(row["UserPrincipalName"].as_str().unwrap_or("")),
            email(row["Mail"].as_str().unwrap_or("")),
            normalized(row["DisplayName"].as_str().unwrap_or("")),
        ]
    }
    fn candidate(&self, source: &Value) -> Value {
        for ((map, key), method) in self.keys.iter().zip(Self::keys(source)).zip([
            "AutomaticExactUpn",
            "AutomaticMail",
            "AutomaticDisplayName",
        ]) {
            if let Some(Some(row)) = map.get(&key) {
                return json!({"status":"Connected","confidence":"High","method":method,"destination":row});
            }
        }
        json!({"status":"Unmatched","confidence":"None","method":null,"destination":null})
    }
}
#[cfg(test)]
fn candidate(source: &Value, destinations: &[Value]) -> Value {
    let upn = email(source["UserPrincipalName"].as_str().unwrap_or(""));
    let mail = email(source["Mail"].as_str().unwrap_or(""));
    let name = normalized(source["DisplayName"].as_str().unwrap_or(""));
    let unique = |predicate: &dyn Fn(&Value) -> bool| -> Option<&Value> {
        let matches: Vec<_> = destinations.iter().filter(|row| predicate(row)).collect();
        if matches.len() == 1 {
            matches.first().copied()
        } else {
            None
        }
    };
    let matched = if !upn.is_empty() {
        unique(&|row| email(row["UserPrincipalName"].as_str().unwrap_or("")) == upn)
            .map(|r| (r, "AutomaticExactUpn"))
    } else {
        None
    }
    .or_else(|| {
        if !mail.is_empty() {
            unique(&|row| email(row["Mail"].as_str().unwrap_or("")) == mail)
                .map(|r| (r, "AutomaticMail"))
        } else {
            None
        }
    })
    .or_else(|| {
        if !name.is_empty() {
            unique(&|row| normalized(row["DisplayName"].as_str().unwrap_or("")) == name)
                .map(|r| (r, "AutomaticDisplayName"))
        } else {
            None
        }
    });
    match matched {
        Some((row, method)) => {
            json!({"status":"Connected","confidence":"High","method":method,"destination":row})
        }
        None => json!({"status":"Unmatched","confidence":"None","method":null,"destination":null}),
    }
}
async fn users(pool: &sqlx::PgPool, table_sql: &str) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql(table_sql))
        .fetch_all(pool)
        .await
}
fn event_sql(target: &tenants::Tenant, query: &str) -> String {
    if target.code == "DSUS" {
        crate::tenants::sql(query).into_owned()
    } else {
        tenants::scoped_sql(target, query)
    }
}
fn app_activity(app: &Value, records: &BTreeMap<String, Value>) -> Value {
    let id = app["ServicePrincipalId"]
        .as_str()
        .or_else(|| app["Id"].as_str())
        .unwrap_or("");
    let row = records
        .get(id)
        .filter(|row| row["AppId"].as_str().is_some() && row["AppId"] == app["AppId"]);
    match row {
        Some(row) => {
            json!({"status":"Accepted","sign_ins":row["ThirtyDayInteractiveSignInCount"],"successful_sign_ins":row["ThirtyDaySuccessfulSignInCount"],"active_users":row["ThirtyDayDistinctActiveUserCount"],"last_sign_in":row["ThirtyDayLastAccessedDateTime"]})
        }
        None => {
            json!({"status":"Not collected","sign_ins":null,"successful_sign_ins":null,"active_users":null,"last_sign_in":null})
        }
    }
}
#[derive(Deserialize)]
struct Scope {
    tenant: String,
    #[serde(default)]
    include_microsoft: bool,
}
async fn dashboard(
    State(app): State<App>,
    headers: HeaderMap,
    Query(scope): Query<Scope>,
) -> ApiResult<Json<Value>> {
    administrator(&app, &headers, false).await?;
    // DSUS is the existing unprefixed workspace, never a provisioned tenant.
    // Only this read endpoint permits the implicit root; writes still use load().
    let is_root = scope.tenant.eq_ignore_ascii_case("DSUS");
    let target = if is_root {
        let directory: Option<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT COALESCE(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='users' AND metadata->>'collection_status'='Complete'"))
            .fetch_optional(&app.pool).await?.flatten();
        tenants::Tenant {
            id: Uuid::nil(),
            code: "DSUS".into(),
            directory: directory.unwrap_or_else(|| "DSUS".into()),
            client: String::new(),
            role: "admin".into(),
            version: 0,
        }
    } else {
        tenants::accessible(&app, &headers, &scope.tenant, false).await?
    };
    let grants = crate::permissions::effective(&app, &headers).await?;
    let can_manage = !is_root
        && !app.read_only
        && grants["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "integration.manage");
    let readiness = if is_root {
        Value::Null
    } else {
        tenants::readiness(&app.pool, &target).await?
    };
    let decisions: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(d) FROM tenant_integration_dispositions d WHERE tenant_code=$1 ORDER BY entity_type,object_id")).bind(&target.code).fetch_all(&app.pool).await?;
    let mapping_history:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(a) FROM audit a WHERE entity_type='integration_mapping' AND after_data->>'tenant_code'=$1 ORDER BY at DESC,id DESC LIMIT 200"))
        .bind(&target.code).fetch_all(&app.pool).await?;
    let target_users = users(&app.pool, &event_sql(&target, "SELECT data || jsonb_build_object('Id',object_id) FROM source_entity_current r JOIN source_documents d ON d.id='users' WHERE r.source_id='users' AND r.collection='Users' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY lower(data->>'DisplayName'),object_id")).await?;
    let dsus_users = users(&app.pool, "SELECT data || jsonb_build_object('Id',object_id) FROM source_entity_current r JOIN source_documents d ON d.id='users' WHERE r.source_id='users' AND r.collection='Users' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY lower(data->>'DisplayName'),object_id").await?;
    let saved: BTreeMap<String, Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'destination_user_id',destination_user_id,'status',status,'method',method,'confidence',confidence,'evidence',evidence,'updated_at',updated_at) FROM tenant_integration_user_mappings WHERE tenant_code=$1"))
        .bind(&target.code).fetch_all(&app.pool).await?.into_iter().filter_map(|row:Value| { let id=row["evidence"]["source_user_id"].as_str()?.to_owned(); Some((id,row)) }).collect();
    let candidate_index = CandidateIndex::new(&dsus_users);
    let destinations: BTreeMap<String, Value> = dsus_users
        .iter()
        .filter_map(|user| user["Id"].as_str().map(|id| (id.to_owned(), user.clone())))
        .collect();
    let mappings: Vec<Value> = target_users.iter().map(|source| {
        let auto=if is_root { Value::Null } else { candidate_index.candidate(source) }; let id=source["Id"].as_str().unwrap_or("");
        let relation=if is_root { json!({"status":"Root","method":"DatasiteDirectory","destination":null}) } else if let Some(row)=saved.get(id) {
            let destination=row["destination_user_id"].as_str().and_then(|id|destinations.get(id)).cloned();
            json!({"status":row["status"],"confidence":row["confidence"],"method":row["method"],"destination":destination,"saved":true,"version":row["version"]})
        } else { auto };
        json!({"source":source,"relationship":relation,"mapping_version":saved.get(id).map_or(0,|r|r["version"].as_i64().unwrap_or(0))})
    }).collect();
    let apps: Vec<Value> = users(&app.pool, &event_sql(&target, "SELECT data || jsonb_build_object('Id',object_id) FROM source_entity_current r JOIN source_documents d ON d.id='enterprise' WHERE r.source_id='enterprise' AND r.collection='Resources' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY lower(data->>'DisplayName'),object_id")).await?;
    let mut apps: Vec<Value> = apps
        .into_iter()
        .filter(|app| {
            if app["AccountEnabled"] == false {
                return false;
            }
            if scope.include_microsoft {
                return true;
            }
            let owner = app["AppOwnerOrganizationId"].as_str().unwrap_or("");
            let publisher = app["PublisherName"]
                .as_str()
                .unwrap_or("")
                .to_ascii_lowercase();
            owner != MICROSOFT_OWNER_ORG && !publisher.contains("microsoft")
        })
        .collect();
    let activity: Vec<Value> = users(&app.pool, &event_sql(&target, "SELECT data FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='access' AND r.collection='Records' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id')")).await?;
    let activity: BTreeMap<String, Value> = activity
        .into_iter()
        .filter_map(|row| {
            row["ServicePrincipalId"]
                .as_str()
                .map(|id| (id.to_owned(), row.clone()))
        })
        .collect();
    for app in &mut apps {
        app["activity"] = app_activity(app, &activity);
    }
    let access_evidence: Option<Value> = sqlx::query_scalar(&event_sql(&target, "SELECT jsonb_build_object('collected_at',source_completed_at,'window_start',metadata->'ThirtyDayWindowStartUtc','window_end',metadata->'ThirtyDayWindowEndUtc') FROM source_documents WHERE id='access' AND metadata->>'collection_status'='Complete'")).fetch_optional(&app.pool).await?;
    let metrics: Vec<Value> = users(&app.pool, &event_sql(&target, "SELECT data FROM source_entity_current r JOIN source_documents d ON d.id='m365' WHERE r.source_id='m365' AND r.collection='UserMetrics' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY lower(data->>'DisplayName'),data->>'UserPrincipalName'")).await?;
    let subscriptions: Vec<Value> = users(&app.pool, &event_sql(&target, "SELECT data FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='m365' AND r.collection='Subscriptions' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') ORDER BY data->>'skuPartNumber'")).await?;
    let m365_evidence: Option<Value> = sqlx::query_scalar(&event_sql(&target, "SELECT jsonb_build_object('collected_at',d.source_completed_at,'report_period',r.data->'ReportPeriod') FROM source_documents d JOIN source_entity_current r ON r.source_id=d.id AND r.collection='Resources' AND r.object_id='m365' WHERE d.id='m365' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id')")).fetch_optional(&app.pool).await?;
    let capabilities: Value = sqlx::query_scalar(&event_sql(&target, "SELECT data->'Capabilities' FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='m365' AND r.collection='Resources' AND r.object_id='m365' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') LIMIT 1")).fetch_optional(&app.pool).await?.unwrap_or_else(||json!([]));
    let m365_available = capabilities
        .as_array()
        .is_some_and(|items| items.iter().any(|item| item["status"] == "Available"));
    let active_users = if metrics.is_empty() || !m365_available {
        Value::Null
    } else {
        json!(metrics
            .iter()
            .filter(|row| row["ActiveInPeriod"] == true)
            .count())
    };
    let connected = mappings
        .iter()
        .filter(|m| m["relationship"]["status"] == "Connected")
        .count();
    let destination_choices: Vec<Value> = dsus_users.iter().map(|row| json!({"Id":row["Id"],"DisplayName":row["DisplayName"],"UserPrincipalName":row["UserPrincipalName"],"Mail":row["Mail"]})).collect();
    Ok(Json(
        json!({"can_manage":can_manage,"decisions":decisions,"mapping_history":mapping_history,"tenant":{"code":target.code,"name":if is_root { "Datasite" } else { &scope.tenant },"is_root":is_root,"directory_id":target.directory},"summary":{"directory_users":target_users.len(),"active_users":active_users,"active_apps":apps.len(),"mapped_users":connected,"m365_collected":m365_available},"users":mappings,"destinations":destination_choices,"apps":apps,"capabilities":capabilities,"m365_metrics":metrics.len(),"m365":{"users":metrics,"subscriptions":subscriptions,"evidence":m365_evidence},"access_evidence":access_evidence,"first_party_microsoft_included":scope.include_microsoft,"collection":{"endpoint":if is_root { "/service/api/delta".to_owned() } else { format!("/service/api/tenants/{}/delta",target.code) },"source":"m365","readiness":readiness,"description":"Runs the tenant-scoped Graph M365 reporting source; it enriches evidence without changing directory records."}}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Mapping {
    tenant: String,
    source_user_id: Uuid,
    destination_user_id: Option<Uuid>,
    version: i64,
}
async fn save_mapping(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Mapping>,
) -> ApiResult<Json<Value>> {
    let actor = administrator(&app, &headers, true).await?;
    // integration.manage authorizes the decision; membership authorizes its scope.
    let target = tenants::accessible(&app, &headers, &input.tenant, false).await?;
    if input.version < 0 || input.version == i64::MAX {
        return Err(crate::invalid(
            "Use version zero for a new mapping or the current saved version.",
        ));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!(
        "integration-mapping:{}:{}",
        target.code, input.source_user_id
    ))
    .execute(&mut *tx)
    .await?;
    let before: Option<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(m) FROM tenant_integration_user_mappings m WHERE tenant_code=$1 AND source_user_id=$2"))
        .bind(&target.code).bind(input.source_user_id).fetch_optional(&mut *tx).await?;
    if before
        .as_ref()
        .and_then(|v| v["version"].as_i64())
        .unwrap_or(0)
        != input.version
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "This mapping changed. Refresh and review it before saving.".into(),
        ));
    }
    let source: Option<Value>=sqlx::query_scalar(&event_sql(&target,"SELECT r.data FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='users' AND r.collection='Users' AND r.object_id=$1 AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id')")).bind(input.source_user_id.to_string()).fetch_optional(&mut *tx).await?;
    if source.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "Target directory user was not found in accepted tenant evidence.".into(),
        ));
    }
    if let Some(destination) = input.destination_user_id {
        let exists: bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='users' AND r.collection='Users' AND r.object_id=$1 AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id'))")).bind(destination.to_string()).fetch_one(&mut *tx).await?;
        if !exists {
            return Err(ApiError(
                StatusCode::NOT_FOUND,
                "Datasite directory user was not found in accepted DSUS evidence.".into(),
            ));
        }
    }
    let (status, method, confidence) = if input.destination_user_id.is_some() {
        ("Connected", "Manual", "High")
    } else {
        ("Cleared", "Cleared", "None")
    };
    let after:Value=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO tenant_integration_user_mappings AS m(tenant_code,source_user_id,destination_user_id,method,confidence,status,actor,evidence,version) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9) ON CONFLICT(tenant_code,source_user_id) DO UPDATE SET destination_user_id=EXCLUDED.destination_user_id,method=EXCLUDED.method,confidence=EXCLUDED.confidence,status=EXCLUDED.status,actor=EXCLUDED.actor,evidence=EXCLUDED.evidence,version=EXCLUDED.version,updated_at=clock_timestamp() RETURNING to_jsonb(m)"))
        .bind(&target.code).bind(input.source_user_id).bind(input.destination_user_id).bind(method).bind(confidence).bind(status).bind(&actor).bind(json!({"source_user_id":input.source_user_id,"target_directory":target.directory,"decision":"Operator mapping override"})).bind(input.version+1).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('integration_mapping',$1,$2,'Reviewed user mapping',$3,$4)"))
        .bind(format!("{}:{}",target.code,input.source_user_id)).bind(&actor).bind(before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"status":status,"tenant":target.code,"source_user_id":input.source_user_id,"destination_user_id":input.destination_user_id,"version":input.version+1}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Disposition {
    tenant: String,
    entity_type: String,
    object_id: Uuid,
    disposition: String,
    progress: String,
    reason: String,
    version: i64,
}
async fn save_disposition(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Disposition>,
) -> ApiResult<Json<Value>> {
    let actor = administrator(&app, &headers, true).await?;
    let target = tenants::accessible(&app, &headers, &input.tenant, false).await?;
    if !["Review", "Migrate", "NotMigrating"].contains(&input.disposition.as_str())
        || !["NotStarted", "InProgress", "Completed"].contains(&input.progress.as_str())
        || (input.disposition != "Migrate" && input.progress != "NotStarted")
        || input.reason.trim().is_empty()
        || input.reason.len() > 4000
        || input.version < 0
    {
        return Err(crate::invalid(
            "Choose a valid disposition and progress and provide a reason (up to 4000 characters).",
        ));
    }
    let (source, collection) = match input.entity_type.as_str() {
        "user" => ("users", "Users"),
        "app" => ("enterprise", "Resources"),
        _ => return Err(crate::invalid("Choose a user or application.")),
    };
    let exists: bool = sqlx::query_scalar(&event_sql(&target,"SELECT EXISTS(SELECT 1 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id=$1 AND r.collection=$2 AND r.object_id=$3 AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id'))")).bind(source).bind(collection).bind(input.object_id.to_string()).fetch_one(&app.pool).await?;
    if !exists {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "Object not found in this tenant's accepted evidence.".into(),
        ));
    }
    let mut tx = app.pool.begin().await?;
    // Version zero means insert only. A competing editor must reload, never overwrite.
    let version: Option<i64> = if input.version == 0 {
        sqlx::query_scalar(&crate::tenants::sql("INSERT INTO tenant_integration_dispositions(tenant_code,entity_type,object_id,disposition,progress,reason,actor) VALUES($1,$2,$3,$4,$5,$6,$7) ON CONFLICT DO NOTHING RETURNING version")).bind(&target.code).bind(&input.entity_type).bind(input.object_id).bind(&input.disposition).bind(&input.progress).bind(input.reason.trim()).bind(&actor).fetch_optional(&mut *tx).await?
    } else {
        sqlx::query_scalar(&crate::tenants::sql("UPDATE tenant_integration_dispositions SET disposition=$4,progress=$5,reason=$6,actor=$7,version=version+1,updated_at=clock_timestamp() WHERE tenant_code=$1 AND entity_type=$2 AND object_id=$3 AND version=$8 RETURNING version")).bind(&target.code).bind(&input.entity_type).bind(input.object_id).bind(&input.disposition).bind(&input.progress).bind(input.reason.trim()).bind(&actor).bind(input.version).fetch_optional(&mut *tx).await?
    };
    let version = version.ok_or_else(|| {
        ApiError(
            StatusCode::CONFLICT,
            "This decision changed. Close the detail panel, refresh, and reopen it before saving."
                .into(),
        )
    })?;
    sqlx::query(&crate::tenants::sql("INSERT INTO platform_tenant_events(tenant_id,actor,action,details) VALUES($1,$2,'Migration disposition saved',$3)")).bind(target.id).bind(&actor).bind(json!({"entity_type":input.entity_type,"object_id":input.object_id,"disposition":input.disposition,"progress":input.progress,"reason":input.reason.trim(),"version":version})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"version":version})))
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/api/integration", get(dashboard))
        .route("/api/integration/mappings", post(save_mapping))
        .route("/api/integration/dispositions", post(save_disposition))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn indexed_candidates_preserve_ambiguity_and_priority() {
        let rows = vec![
            json!({"Id":"a","UserPrincipalName":" User@Example.com ","Mail":"first@example.com","DisplayName":"Same Name"}),
            json!({"Id":"b","UserPrincipalName":"user@example.com","Mail":"other@example.com","DisplayName":"Same-Name"}),
            json!({"Id":"c","UserPrincipalName":"unique@example.com","DisplayName":"Unique"}),
            json!({"Id":"d"}),
        ];
        let index = CandidateIndex::new(&rows);
        for source in [
            json!({"UserPrincipalName":"USER@example.com"}),
            json!({"UserPrincipalName":"USER@example.com","Mail":"FIRST@example.com"}),
            json!({"UserPrincipalName":"unique@example.com","Mail":"other@example.com"}),
            json!({"DisplayName":"same name"}),
            json!({"DisplayName":"Unique!"}),
            json!({}),
        ] {
            assert_eq!(index.candidate(&source), candidate(&source, &rows));
        }
        let rows: Vec<_> = (0..5000)
            .map(|n| json!({"Id":n,"UserPrincipalName":format!("user{n}@example.com")}))
            .collect();
        let started = std::time::Instant::now();
        let index = CandidateIndex::new(&rows);
        for source in &rows {
            assert_eq!(index.candidate(source)["destination"], *source);
        }
        eprintln!(
            "Indexed 5,000 destination keys and matched 5,000 users in {:?}",
            started.elapsed()
        );
    }

    #[test]
    fn activity_requires_matching_application_and_keeps_zero_distinct_from_unknown() {
        let app = json!({"ServicePrincipalId":"sp","AppId":"app"});
        assert!(app_activity(&app, &BTreeMap::new())["sign_ins"].is_null());
        let records = BTreeMap::from([(
            "sp".into(),
            json!({"AppId":"app","ThirtyDayInteractiveSignInCount":0,"ThirtyDaySuccessfulSignInCount":0,"ThirtyDayDistinctActiveUserCount":0}),
        )]);
        assert_eq!(app_activity(&app, &records)["sign_ins"], 0);
        assert!(app_activity(
            &json!({"ServicePrincipalId":"sp","AppId":"different"}),
            &records
        )["sign_ins"]
            .is_null());
    }
}
