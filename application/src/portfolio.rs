//! Reviewed portfolio relationships. Collector facts remain independently owned.
use crate::{invalid, permissions, ApiError, ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet};

/// Inventory owner cells use semicolons or line breaks. Keep comma-formatted
/// names intact and retain unresolved labels rather than guessing identities.
pub fn owner_labels(value: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    value
        .split([';', '\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("null"))
        .filter(|s| seen.insert(s.to_lowercase()))
        .map(str::to_owned)
        .collect()
}

fn text<'a>(v: &'a Value, key: &str) -> &'a str {
    let value = v[key].as_str().unwrap_or("");
    if value.trim().eq_ignore_ascii_case("null") {
        ""
    } else {
        value
    }
}
fn catalog_name(value: &str) -> String {
    let mut result = String::new();
    let mut separator = false;
    for c in value.trim().chars().flat_map(char::to_lowercase) {
        if c.is_alphanumeric() {
            result.push(c);
            separator = false;
        } else if !result.is_empty() {
            separator = true;
        }
        if separator && !result.ends_with('-') {
            result.push('-');
        }
    }
    result.trim_matches('-').to_owned()
}
pub fn effective<'a>(source: &'a Value, management: &'a Value, key: &str) -> &'a str {
    if matches!(key, "business_owner" | "technical_owner")
        && management.get(format!("{key}_ids")).is_some()
    {
        return text(management, key);
    }
    if matches!(key, "business_owner" | "technical_owner")
        && management
            .get(format!("{key}_id"))
            .is_some_and(|id| id == "")
    {
        return "";
    }
    if key == "business_unit" && management.get(key).is_some() {
        return text(management, key);
    }
    let reviewed = text(management, key);
    if reviewed.trim().is_empty() {
        text(source, key)
    } else {
        reviewed
    }
}
pub struct Catalog {
    pub rows: Vec<Value>,
}
fn owner_summary(owners: Vec<Value>) -> Value {
    let mut summary = if owners.len() == 1 {
        owners[0].clone()
    } else {
        json!({"id":null,"user":null,"candidates":[],"basis":"Multiple inventory or reviewed owner entries"})
    };
    summary["status"] = json!(if owners.len() == 1 {
        text(&owners[0], "status")
    } else if owners.is_empty() {
        "Unassigned"
    } else if owners.iter().all(|o| o["status"] == "Connected") {
        "Connected"
    } else if owners.iter().any(|o| o["status"] == "Connected") {
        "Partially resolved"
    } else if owners.iter().any(|o| o["status"] == "Ambiguous") {
        "Ambiguous"
    } else {
        "Unresolved"
    });
    summary["label"] = json!(owners
        .iter()
        .map(|o| text(o, "label"))
        .collect::<Vec<_>>()
        .join("; "));
    summary["owners"] = json!(owners);
    summary
}
impl Catalog {
    pub async fn references(
        c: &mut PgConnection,
        source: &Value,
        management: &Value,
    ) -> ApiResult<Self> {
        let mut ids = BTreeSet::new();
        let mut labels = BTreeSet::from([effective(source, management, "name").to_owned()]);
        for key in ["business_owner", "technical_owner"] {
            labels.extend(owner_labels(effective(source, management, key)));
            let id = text(management, &format!("{key}_id"));
            if !id.is_empty() {
                ids.insert(id.to_owned());
            }
            ids.extend(
                crate::collection_contract::array(management, &format!("{key}_ids"))
                    .iter()
                    .filter_map(Value::as_str)
                    .map(str::to_owned),
            );
        }
        for v in [management, source] {
            for key in ["service_principal_ids", "technical_cost_center_ids"] {
                ids.extend(
                    crate::collection_contract::array(v, key)
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned),
                );
            }
        }
        labels.retain(|s| !s.is_empty());
        if ids.is_empty() && labels.is_empty() {
            return Ok(Self { rows: vec![] });
        }
        let ids: Vec<_> = ids.into_iter().collect();
        let labels: Vec<_> = labels.into_iter().collect();
        let mut rows = BTreeMap::new();
        for (are_ids, values) in [(true, &ids), (false, &labels)] {
            for chunk in values.chunks(200) {
                let q = crate::catalog_choices::Query {
                    tenant: Some(text(source, "tenant").into()),
                    ids: are_ids.then(|| json!(chunk).to_string()),
                    names: (!are_ids).then(|| json!(chunk).to_string()),
                    limit: Some(200),
                    ..Default::default()
                };
                let response = crate::catalog_choices::read(c, &q).await?;
                if response["has_more"] == true {
                    return Err(invalid("Too many ambiguous catalog matches. Select explicit owner and application identities."));
                }
                for row in response["records"].as_array().into_iter().flatten() {
                    rows.insert(
                        (
                            text(row, "kind").to_owned(),
                            text(row, "tenant").to_owned(),
                            text(row, "id").to_owned(),
                        ),
                        row.clone(),
                    );
                }
            }
        }
        Ok(Self {
            rows: rows.into_values().collect(),
        })
    }

    async fn application_choices(
        c: &mut PgConnection,
        tenant: &str,
        ids: &[String],
    ) -> Result<Self, sqlx::Error> {
        let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('kind','application','tenant',$3,'directory_id',r.tenant_id,'id',r.object_id,'name',r.data->'DisplayName','app_id',r.data->'AppId','collected_at',d.source_completed_at) FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='enterprise' AND r.collection='Resources' AND r.tenant_id=$1 AND r.object_id=ANY($2) AND d.metadata->>'collection_contract_version'='2' AND d.metadata->>'collection_status'='Complete'"))
            .bind(tenant).bind(ids).bind(crate::tenants::workspace_key(tenant)).fetch_all(c).await?;
        Ok(Self { rows })
    }
    fn find(&self, tenant: &str, kind: &str, id: &str) -> Option<&Value> {
        let tenant = crate::tenants::workspace_key(tenant);
        self.rows.iter().find(|r| {
            text(r, "tenant").eq_ignore_ascii_case(&tenant)
                && r["kind"] == kind
                && text(r, "id").eq_ignore_ascii_case(id)
        })
    }
    pub fn owner(&self, source: &Value, management: &Value, key: &str) -> Value {
        let ids_key = format!("{key}_ids");
        let cost_ids = if key == "technical_owner" {
            crate::collection_contract::array(management, "technical_cost_center_ids")
        } else {
            &[]
        };
        if management.get(&ids_key).is_some() || !cost_ids.is_empty() {
            let mut owners = vec![];
            for (kind, ids) in [
                (
                    "user",
                    crate::collection_contract::array(management, &ids_key),
                ),
                ("cost_center", cost_ids),
            ] {
                for id in ids {
                    let record = self.find(text(source, "tenant"), kind, id.as_str().unwrap_or(""));
                    owners.push(json!({"kind":kind,"id":id,"label":record.map(|r| if kind=="user" && !text(r,"upn").is_empty(){text(r,"upn")}else{text(r,"name")}).unwrap_or(id.as_str().unwrap_or("")),"status":if record.is_some(){"Connected"}else{"Missing catalog record"},"user":if kind=="user"{record}else{None},"cost_center":if kind=="cost_center"{record}else{None},"basis":"Reviewed catalog identity"}));
                }
            }
            return owner_summary(owners);
        }
        let labels = owner_labels(effective(source, management, key));
        if text(management, &format!("{key}_id")).is_empty()
            && (labels.len() > 1 || key == "technical_owner")
        {
            return owner_summary(
                labels
                    .iter()
                    .map(|label| {
                        self.resolve_owner(text(source, "tenant"), label, key == "technical_owner")
                    })
                    .collect(),
            );
        }
        let mut single = self.single_owner(source, management, key);
        single["kind"] = json!("user");
        single["owners"] = if single["status"] == "Unassigned" {
            json!([])
        } else {
            json!([single.clone()])
        };
        single
    }
    fn resolve_owner(&self, tenant: &str, label: &str, technical: bool) -> Value {
        let tenant = crate::tenants::workspace_key(tenant);
        let candidates: Vec<_> = self
            .rows
            .iter()
            .filter(|r| {
                text(r, "tenant").eq_ignore_ascii_case(&tenant)
                    && (r["kind"] == "user" || (technical && r["kind"] == "cost_center"))
                    && ["upn", "mail", "name", "code"]
                        .iter()
                        .any(|k| !text(r, k).is_empty() && text(r, k).eq_ignore_ascii_case(label))
            })
            .collect();
        let found = (candidates.len() == 1).then(|| candidates[0]);
        json!({"kind":found.map(|r|&r["kind"]),"id":found.map(|r|&r["id"]),"label":label,"status":if found.is_some(){"Connected"}else if candidates.len()>1{"Ambiguous"}else{"Unresolved"},"user":found.filter(|r|r["kind"]=="user"),"cost_center":found.filter(|r|r["kind"]=="cost_center"),"candidates":candidates,"basis":"Exact inventory owner entry; attestation unchanged"})
    }
    fn single_owner(&self, source: &Value, management: &Value, key: &str) -> Value {
        let tenant = text(source, "tenant");
        let id = text(management, &format!("{key}_id"));
        let label = effective(source, management, key).trim();
        if !id.is_empty() {
            return json!({"status":if self.find(tenant,"user",id).is_some(){"Connected"}else{"Missing directory record"},"id":id,"label":label,"user":self.find(tenant,"user",id),"basis":"Reviewed directory ID"});
        }
        let candidates: Vec<_> = self
            .rows
            .iter()
            .filter(|r| {
                r["kind"] == "user"
                    && text(r, "tenant").eq_ignore_ascii_case(tenant)
                    && !label.is_empty()
                    && ["upn", "mail", "name"]
                        .iter()
                        .any(|k| text(r, k).eq_ignore_ascii_case(label))
            })
            .collect();
        let exact = candidates.len() == 1;
        json!({"status":if label.is_empty(){"Unassigned"}else if exact{"Connected"}else if candidates.len()>1{"Ambiguous"}else{"Unresolved"},"label":label,"id":if exact{candidates[0]["id"].clone()}else{Value::Null},"user":if exact{candidates[0].clone()}else{Value::Null},"candidates":candidates,"basis":if exact{"Unique exact Entra user match from retained source label"}else{"Legacy label; ownership attestation unchanged"}})
    }
    pub fn inferred_management(&self, source: &Value, management: &Value) -> Value {
        let mut resolved = management.clone();
        if !crate::collection_contract::array(management, "service_principal_ids").is_empty()
            || !crate::collection_contract::array(source, "service_principal_ids").is_empty()
            || matches!(
                text(management, "mapping_status"),
                "Rejected" | "Not applicable"
            )
        {
            return resolved;
        }
        let tenant = crate::tenants::workspace_key(text(source, "tenant"));
        let name = catalog_name(effective(source, management, "name"));
        if name.is_empty() {
            return resolved;
        }
        let matches: Vec<_> = self
            .rows
            .iter()
            .filter(|row| {
                row["kind"] == "application"
                    && text(row, "tenant").eq_ignore_ascii_case(&tenant)
                    && catalog_name(text(row, "name")) == name
            })
            .collect();
        if matches.len() == 1 {
            resolved["service_principal_ids"] = json!([matches[0]["id"].clone()]);
            resolved["mapping_status"] = json!("Auto-resolved");
        }
        resolved
    }
    pub fn owners(&self, source: &Value, management: &Value) -> Value {
        json!({"business_owner":self.owner(source,management,"business_owner"),"technical_owner":self.owner(source,management,"technical_owner")})
    }
    pub fn validate(&self, source: &Value, before: &Value, after: &mut Value) -> ApiResult<()> {
        let tenant = text(source, "tenant");
        for key in [
            "name",
            "business_unit",
            "business_owner_id",
            "technical_owner_id",
        ] {
            if let Some(v) = after.get(key) {
                if !v.is_string() || v.as_str().unwrap().len() > 4000 {
                    return Err(invalid(&format!(
                        "{key} must be text, up to 4000 characters."
                    )));
                }
            }
        }
        if after.get("name").is_some() && text(after, "name").trim().is_empty() {
            return Err(invalid("Portfolio name is required."));
        }
        for key in ["business_owner", "technical_owner"] {
            let ids_key = format!("{key}_ids");
            let cost_key = "technical_cost_center_ids";
            let plural_changed = after.get(&ids_key) != before.get(&ids_key)
                || (key == "technical_owner" && after.get(cost_key) != before.get(cost_key));
            let legacy_changed = after.get(format!("{key}_id")) != before.get(format!("{key}_id"))
                || after[key] != before[key];
            if !plural_changed && legacy_changed && before.get(&ids_key).is_some() {
                if crate::collection_contract::array(before, &ids_key).len() > 1
                    || (key == "technical_owner"
                        && !crate::collection_contract::array(before, cost_key).is_empty())
                {
                    return Err(invalid("This asset has multiple or cost-center owners. Submit the complete owner ID lists."));
                }
                let id = text(after, &format!("{key}_id"));
                after[&ids_key] = if id.is_empty() {
                    json!([])
                } else {
                    json!([id])
                };
            }
            if after.get(&ids_key).is_some()
                || (key == "technical_owner" && after.get(cost_key).is_some())
            {
                if after.get(&ids_key).is_none() {
                    let id = text(after, &format!("{key}_id"));
                    after[&ids_key] = if id.is_empty() {
                        json!([])
                    } else {
                        json!([id])
                    };
                }
                let changed = plural_changed || legacy_changed;
                let attesting = key == "business_owner"
                    && after["owner_attestation"] == "Accepted"
                    && before["owner_attestation"] != "Accepted";
                let mut labels = vec![];
                let mut user_ids = vec![];
                for (kind, field) in [("user", ids_key.as_str()), ("cost_center", cost_key)] {
                    if kind == "cost_center" && key != "technical_owner" {
                        continue;
                    }
                    let values = after.get(field).cloned().unwrap_or(json!([]));
                    let ids = values
                        .as_array()
                        .ok_or_else(|| invalid("Owner ID selections must be arrays."))?;
                    let mut distinct = BTreeSet::new();
                    if ids.len() > 100 {
                        return Err(invalid("Select at most 100 owners of each type."));
                    }
                    let mut canonical = vec![];
                    for id in ids {
                        let id = id
                            .as_str()
                            .filter(|s| !s.trim().is_empty() && s.len() <= 4000)
                            .ok_or_else(|| {
                                invalid("Owner IDs must be nonempty catalog identities.")
                            })?;
                        if !distinct.insert(id.to_lowercase()) {
                            return Err(invalid("Owner selections must be distinct."));
                        }
                        if changed || attesting {
                            let record=self.find(tenant,kind,id).ok_or_else(||invalid("Owner or cost center is not in the accepted workspace catalog."))?;
                            canonical.push(record["id"].clone());
                            labels.push(if kind == "user" && !text(record, "upn").is_empty() {
                                text(record, "upn").to_owned()
                            } else {
                                format!(
                                    "{}{}",
                                    if kind == "cost_center" {
                                        "Cost center: "
                                    } else {
                                        ""
                                    },
                                    text(record, "name")
                                )
                            });
                        } else {
                            canonical.push(json!(id));
                        }
                    }
                    if kind == "user" {
                        user_ids = canonical.clone();
                    }
                    after[field] = json!(canonical);
                }
                if changed || attesting {
                    if attesting && user_ids.is_empty() {
                        return Err(invalid("Select at least one accountable business owner before accepting attestation."));
                    }
                    after[key] = json!(labels.join("; "));
                    after[format!("{key}_id")] = if user_ids.len() == 1 {
                        user_ids[0].clone()
                    } else {
                        json!("")
                    };
                    if changed && !attesting && key == "business_owner" {
                        after["owner_attestation"] = json!("Unverified");
                    }
                }
                continue;
            }
            let id_key = format!("{key}_id");
            let id = text(after, &id_key).to_owned();
            let changed = after.get(&id_key) != before.get(&id_key) || after[key] != before[key];
            let attesting = key == "business_owner"
                && after["owner_attestation"] == "Accepted"
                && before["owner_attestation"] != "Accepted";
            if changed || attesting {
                if id.is_empty() {
                    if !text(after, key).is_empty() || attesting {
                        return Err(invalid(
                            "Select the owner from the accepted Entra user catalog.",
                        ));
                    }
                } else {
                    let user = self.find(tenant, "user", &id).ok_or_else(|| {
                        invalid("Owner is not an accepted Entra user in this tenant.")
                    })?;
                    after[&id_key] = user["id"].clone();
                    after[key] = json!(if text(user, "upn").is_empty() {
                        text(user, "name")
                    } else {
                        text(user, "upn")
                    });
                }
            }
        }
        if after["service_principal_ids"] != before["service_principal_ids"]
            || (after["mapping_status"] == "Accepted" && before["mapping_status"] != "Accepted")
        {
            for id in after["service_principal_ids"]
                .as_array()
                .ok_or_else(|| invalid("Application IDs must be an array."))?
            {
                if self
                    .find(tenant, "application", id.as_str().unwrap_or(""))
                    .is_none()
                {
                    return Err(invalid(
                        "Application is not in the accepted Entra catalog for this tenant.",
                    ));
                }
            }
        }
        Ok(())
    }
}
pub async fn catalog(
    State(app): State<App>,
    headers: HeaderMap,
    Query(q): Query<crate::catalog_choices::Query>,
) -> ApiResult<Json<Value>> {
    permissions::require(&app, &headers, "portfolio.read").await?;
    let mut c = app.pool.acquire().await?;
    Ok(Json(crate::catalog_choices::read(&mut c, &q).await?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    tenant: String,
    #[serde(default)]
    applications: String,
}
/// A read-only projection of proposed links; never updates management or collection.
pub async fn preview(
    State(app): State<App>,
    headers: HeaderMap,
    Query(request): Query<Preview>,
) -> ApiResult<Json<Value>> {
    permissions::require(&app, &headers, "portfolio.read").await?;
    let ids: Vec<String> = request
        .applications
        .split(',')
        .filter(|s| !s.is_empty())
        .map(|s| {
            uuid::Uuid::parse_str(s)
                .map(|id| id.to_string())
                .map_err(|_| invalid("Application IDs must be GUIDs."))
        })
        .collect::<ApiResult<_>>()?;
    if ids.len() > 100 {
        return Err(invalid("Preview supports up to 100 applications."));
    }
    let directory = crate::tenants::directory_id(&app.pool, &request.tenant).await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ, READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    let source = json!({"tenant":directory});
    let catalog = Catalog::application_choices(&mut tx, &directory, &ids).await?;
    let mut proposed = json!({"mapping_status":"Accepted","service_principal_ids":ids});
    catalog.validate(&source, &json!({}), &mut proposed)?;
    let current = crate::technical::Current::load_for_apps(&mut tx, &directory, &ids).await?;
    let mut result = current.project(&source, &proposed);
    result["mapping_basis"] = json!("Unsaved application selection");
    result["preview"] = json!(true);
    tx.commit().await?;
    Ok(Json(result))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Create {
    request_id: uuid::Uuid,
    tenant: uuid::Uuid,
    management: Value,
    reason: String,
    evidence: String,
}
pub async fn create(
    State(app): State<App>,
    headers: HeaderMap,
    Json(request): Json<Create>,
) -> ApiResult<Json<Value>> {
    let user = permissions::write(&app, &headers, "portfolio.write").await?;
    let id = request.request_id.to_string();
    let source = json!({"origin":"Manual","tenant":request.tenant.to_string(),"name":"","business_unit":"","service_principal_ids":[]});
    let fingerprint=format!("{:x}",Sha256::digest(serde_json::to_vec(&json!({"request_id":request.request_id,"tenant":request.tenant,"management":request.management,"reason":request.reason,"evidence":request.evidence})).map_err(|_|invalid("Invalid request"))?));
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("portfolio-create:{id}"))
    .execute(&mut *tx)
    .await?;
    if let Some(row) = sqlx::query(&crate::tenants::sql(
        "SELECT s.metadata FROM assets a JOIN snapshots s ON s.id=a.snapshot_id WHERE a.id=$1",
    ))
    .bind(&id)
    .fetch_optional(&mut *tx)
    .await?
    {
        let metadata: Value = row.get("metadata");
        if metadata["request_hash"] != fingerprint || metadata["actor"] != user.name {
            return Err(ApiError(
                StatusCode::CONFLICT,
                "Request ID already used with different content.".into(),
            ));
        }
        return Ok(Json(json!({"id":id,"created":false})));
    }
    let before = crate::importer::empty_management();
    let mut management = before.clone();
    for (k, v) in request
        .management
        .as_object()
        .ok_or_else(|| invalid("management must be an object"))?
    {
        management[k] = v.clone();
    }
    if text(&management, "name").trim().is_empty() {
        return Err(invalid("Portfolio name is required."));
    }
    management["decision_reason"] = json!(request.reason.trim());
    management["evidence_ref"] = json!(request.evidence.trim());
    let catalog = Catalog::references(&mut tx, &source, &management).await?;
    let tenant = crate::tenants::workspace_key(text(&source, "tenant"));
    let choices = crate::catalog_choices::read(&mut tx, &Default::default()).await?;
    if !choices["tenants"]
        .as_array()
        .is_some_and(|rows| rows.iter().any(|t| t == &tenant))
    {
        return Err(invalid("Select a tenant with accepted catalog evidence."));
    }
    catalog.validate(&source, &before, &mut management)?;
    crate::validate_management(&before, &management, &request.reason, &request.evidence)?;
    let snapshot = format!("manual:{id}");
    sqlx::query(&crate::tenants::sql("INSERT INTO snapshots(id,kind,filename,sha256,status,metadata) VALUES($1,'Manual','Portfolio entry',$2,'Managed',$3)"))
        .bind(&snapshot).bind(&fingerprint).bind(json!({"tenant":request.tenant,"actor":user.name,"request_hash":fingerprint,"origin":"User-created portfolio entry"})).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO assets(id,source_key,source,management,snapshot_id) VALUES($1,$2,$3,$4,$2)",
    ))
    .bind(&id)
    .bind(&snapshot)
    .bind(&source)
    .bind(&management)
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('asset',$1,$2,'Portfolio entry created',$3)")).bind(&id).bind(&user.name).bind(&management).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"id":id,"created":true})))
}

/// Runtime contracts and accepted source receipts; never includes credentials/configuration.
pub async fn contracts(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    let user = permissions::require(&app, &headers, "contracts.read").await?;
    if user.role != "admin" {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Administrator role required for the API/source inspector.".into(),
        ));
    }
    let rows=sqlx::query(&crate::tenants::sql("SELECT id,label,source_completed_at,imported_at,sha256,metadata->'collection_status' AS collection_status,metadata->'collection_contract_version' AS contract_version FROM source_documents ORDER BY id")).fetch_all(&app.pool).await?;
    let sources:Vec<Value>=rows.iter().map(|r|json!({"id":r.get::<String,_>("id"),"label":r.get::<String,_>("label"),"collected_at":r.get::<Option<String>,_>("source_completed_at"),"accepted_at":r.get::<chrono::DateTime<chrono::Utc>,_>("imported_at"),"sha256":r.get::<String,_>("sha256"),"status":r.get::<Option<Value>,_>("collection_status"),"contract_version":r.get::<Option<Value>,_>("contract_version")})).collect();
    Ok(Json(
        json!({"observed_at":chrono::Utc::now(),"contracts":crate::access::contracts(),"source_contracts":crate::service::contracts(),"sources":sources,"components":[
            {"name":"Portfolio and owners","calls":["GET /api/bootstrap","GET /api/portfolio/catalog","POST /api/assets","PATCH /api/assets/:id"],"storage":["assets.management","source_current_records: users/Users","source_current_records: enterprise/Resources","audit"]},
            {"name":"Access and technical evidence","calls":["GET /api/bootstrap","GET /api/portfolio/preview","GET /api/objects"],"storage":["source_current_records: enterprise/Resources","source_current_records: provisioning/Resources","source_current_records: access/Records","source_current_records: access/UserActivity","source_documents"]},
            {"name":"Shadow AI relationships","calls":["GET /api/shadow-ai/relationships","PUT /api/shadow-ai/relationships"],"storage":["platform_shadow_relationships","source_current_records: enterprise/Resources","assets","audit"]},
            {"name":"Initial source evidence","calls":["GET /api/portfolio/snapshots/:id","GET /service/api/sources/:id/rows"],"storage":["snapshots","assets.source","source_current_records"]},
            {"name":"Live collection","calls":["GET /service/api/delta/plan","POST /service/api/delta","GET /service/api/delta/:id"],"storage":["collection.runs","source_current_records","source_documents"]}
        ]}),
    ))
}
#[derive(Deserialize)]
pub struct SnapshotQuery {
    asset_id: uuid::Uuid,
}
pub async fn snapshot(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Query(q): Query<SnapshotQuery>,
) -> ApiResult<Json<Value>> {
    permissions::require(&app, &headers, "portfolio.read").await?;
    let r=sqlx::query(&crate::tenants::sql("SELECT s.id,s.kind,s.filename,s.sha256,s.completed_at,s.imported_at,s.status,a.source FROM snapshots s JOIN assets a ON a.snapshot_id=s.id WHERE s.id=$1 AND a.id=$2"))
        .bind(&id).bind(q.asset_id.to_string()).fetch_optional(&app.pool).await?.ok_or_else(||ApiError(StatusCode::NOT_FOUND,"No retained asset evidence for this snapshot.".into()))?;
    Ok(Json(
        json!({"snapshot_id":r.get::<String,_>("id"),"kind":r.get::<String,_>("kind"),"filename":r.get::<String,_>("filename"),"sha256":r.get::<String,_>("sha256"),"completed_at":r.get::<Option<String>,_>("completed_at"),"imported_at":r.get::<chrono::DateTime<chrono::Utc>,_>("imported_at"),"status":r.get::<String,_>("status"),"asset_id":q.asset_id,"retained_source":r.get::<Value,_>("source"),"basis":"Retained normalized import evidence; current Entra evidence and reviewed management are separate."}),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn catalog() -> Catalog {
        Catalog {
            rows: vec![
                json!({"kind":"user","tenant":"DSUS","id":"peg-id","name":"Peg Mickelson","upn":"Peg.Mickelson@datasite.com","mail":"peg.mickelson@datasite.com"}),
                json!({"kind":"application","tenant":"DSUS","id":"fifteenfive-id","name":"15Five","app_id":"15five-app"}),
            ],
        }
    }

    #[test]
    fn unique_exact_owner_and_application_names_resolve_without_review() {
        let source = json!({"tenant":"DSUS","business_owner":"Peg Mickelson","technical_owner":"null","name":"15Five","service_principal_ids":[]});
        let management = json!({"business_owner":"","technical_owner":"","service_principal_ids":[],"mapping_status":"Unreviewed"});
        let owners = catalog().owners(&source, &management);
        assert_eq!(owners["business_owner"]["status"], "Connected");
        assert_eq!(owners["business_owner"]["id"], "peg-id");
        assert_eq!(owners["technical_owner"]["status"], "Unassigned");
        let inferred = catalog().inferred_management(&source, &management);
        assert_eq!(inferred["mapping_status"], "Auto-resolved");
        assert_eq!(inferred["service_principal_ids"], json!(["fifteenfive-id"]));
    }

    #[test]
    fn ambiguous_owner_and_application_names_remain_unresolved() {
        let mut catalog = catalog();
        catalog.rows.push(json!({"kind":"user","tenant":"DSUS","id":"other-peg","name":"Peg Mickelson","upn":"other.peg@datasite.com","mail":""}));
        catalog.rows.push(json!({"kind":"application","tenant":"DSUS","id":"other-fifteenfive","name":"15Five ","app_id":"other-app"}));
        let source = json!({"tenant":"DSUS","business_owner":"Peg Mickelson","name":"15Five","service_principal_ids":[]});
        let management =
            json!({"business_owner":"","service_principal_ids":[],"mapping_status":"Unreviewed"});
        assert_eq!(
            catalog.owners(&source, &management)["business_owner"]["status"],
            "Ambiguous"
        );
        assert!(
            catalog.inferred_management(&source, &management)["service_principal_ids"]
                .as_array()
                .is_some_and(Vec::is_empty)
        );
        assert_eq!(
            catalog.inferred_management(&source, &management)["mapping_status"],
            "Unreviewed"
        );
    }
    #[test]
    fn imported_multiple_owners_resolve_independently_without_splitting_surnames() {
        let mut c = catalog();
        c.rows.push(json!({"kind":"user","tenant":"DSUS","id":"jane-id","name":"Doe, Jane","upn":"jane@example.invalid"}));
        c.rows.push(json!({"kind":"cost_center","tenant":"DSUS","id":"CC-100","code":"CC-100","name":"Engineering"}));
        let source = json!({"tenant":"DSUS","business_owner":"Peg Mickelson\r\nDoe, Jane; Peg Mickelson; Unknown Person","technical_owner":"CC-100; Doe, Jane"});
        let owners = c.owners(&source, &json!({}));
        assert_eq!(owners["business_owner"]["status"], "Partially resolved");
        assert_eq!(
            owners["business_owner"]["owners"].as_array().unwrap().len(),
            3
        );
        assert_eq!(owners["business_owner"]["owners"][1]["id"], "jane-id");
        assert_eq!(
            owners["business_owner"]["owners"][2]["label"],
            "Unknown Person"
        );
        assert_eq!(
            owners["technical_owner"]["owners"][0]["kind"],
            "cost_center"
        );
        assert_eq!(owners["technical_owner"]["status"], "Connected");
    }

    #[test]
    fn multiple_owners_and_technical_cost_centers_validate_and_clear() {
        let mut c = catalog();
        c.rows.push(json!({"kind":"user","tenant":"DSUS","id":"jane-id","name":"Jane","upn":"jane@example.invalid"}));
        c.rows
            .push(json!({"kind":"cost_center","tenant":"DSUS","id":"CC-100","name":"Engineering"}));
        c.rows.push(
            json!({"kind":"cost_center","tenant":"OTHER","id":"CC-200","name":"Other workspace"}),
        );
        let source = json!({"tenant":"DSUS","business_owner":"Imported Owner"});
        let before = json!({});
        let mut after = json!({"business_owner_ids":["peg-id","jane-id"],"technical_owner_ids":["jane-id"],"technical_cost_center_ids":["CC-100"]});
        c.validate(&source, &before, &mut after).unwrap();
        assert_eq!(after["business_owner_id"], "");
        assert_eq!(
            after["business_owner"],
            "Peg.Mickelson@datasite.com; jane@example.invalid"
        );
        assert_eq!(
            after["technical_owner"],
            "jane@example.invalid; Cost center: Engineering"
        );
        let saved = after.clone();
        c.validate(&source, &saved, &mut after).unwrap();
        assert_eq!(after, saved, "Unchanged roundtrip retains all owners");
        for (key, value) in [
            ("business_owner_id", json!("peg-id")),
            ("business_owner_ids", json!(["peg-id", "PEG-ID"])),
            ("business_owner_ids", json!(["CC-100"])),
            ("technical_cost_center_ids", json!(["CC-200"])),
        ] {
            let mut invalid = saved.clone();
            invalid[key] = value;
            assert!(c.validate(&source, &saved, &mut invalid).is_err(), "{key}");
        }
        after["business_owner_ids"] = json!([]);
        after["technical_owner_ids"] = json!([]);
        after["technical_cost_center_ids"] = json!([]);
        c.validate(&source, &saved, &mut after).unwrap();
        assert_eq!(effective(&source, &after, "business_owner"), "");
        assert_eq!(
            c.owners(&source, &after)["business_owner"]["status"],
            "Unassigned"
        );
        assert_eq!(after["technical_owner"], "");
    }
}
