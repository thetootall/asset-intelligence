//! Read-only AD inventory and tenant-scoped Entra correlation. No directory writes.
use super::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{DefaultBodyLimit, State},
    http::{header, HeaderMap, StatusCode},
    response::Html,
    routing::{get, post},
    Json, Router,
};
use chrono::DateTime;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::BTreeSet;
#[cfg(test)]
use std::collections::HashMap;

fn s<'a>(v: &'a Value, key: &str) -> &'a str {
    v[key].as_str().unwrap_or("").trim()
}
#[cfg(test)]
fn field<'a>(v: &'a Value, key: &str) -> &'a Value {
    v.as_object()
        .and_then(|o| o.iter().find(|(k, _)| k.eq_ignore_ascii_case(key)))
        .map(|(_, value)| value)
        .unwrap_or(&Value::Null)
}
#[cfg(test)]
fn txt(v: &Value, key: &str) -> String {
    field(v, key).as_str().unwrap_or("").trim().to_string()
}
fn flag(v: &Value) -> Option<bool> {
    v.as_bool().or_else(|| {
        v.as_str()
            .and_then(|s| match s.to_ascii_lowercase().as_str() {
                "true" | "1" => Some(true),
                "false" | "0" => Some(false),
                _ => None,
            })
    })
}
fn norm(v: &str) -> String {
    v.trim().to_lowercase()
}
fn values<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or(&[])
}
fn forbidden(name: &str) -> bool {
    matches!(
        name.to_ascii_lowercase().as_str(),
        "unicodepwd"
            | "userpassword"
            | "supplementalcredentials"
            | "dbcspwd"
            | "ntpwdhistory"
            | "lmpwdhistory"
            | "ms-mcs-admpwd"
            | "mslaps-password"
            | "mslaps-encryptedpassword"
            | "mslaps-encrypteddsrmpassword"
            | "mslaps-encryptedpasswordhistory"
            | "mslaps-encrypteddsrmpasswordhistory"
            | "msds-managedpassword"
            | "currentvalue"
            | "priorvalue"
    )
}
fn parent_dn(dn: &str) -> &str {
    let mut escaped = false;
    for (i, c) in dn.char_indices() {
        if escaped {
            escaped = false;
        } else if c == '\\' {
            escaped = true;
        } else if c == ',' {
            return dn[i + 1..].trim();
        }
    }
    ""
}

/// Reject malformed sources before the transactional source index is replaced.
pub fn validate_document(doc: &Value) -> anyhow::Result<()> {
    use anyhow::{bail, ensure};
    ensure!(
        doc["schema_version"] == "1.0",
        "Unsupported AD schema version."
    );
    uuid::Uuid::parse_str(s(doc, "tenant_id"))?;
    DateTime::parse_from_rfc3339(s(doc, "source_completed_at"))?;
    DateTime::parse_from_rfc3339(s(doc, "generated_at"))?;
    ensure!(
        doc["quality"]["warnings"]
            .as_array()
            .is_some_and(|a| a.iter().all(Value::is_string)),
        "AD warnings must be an array of strings."
    );
    ensure!(
        doc["quality"]["collection_issues"]
            .as_array()
            .is_some_and(|a| a
                .iter()
                .all(|v| v["file"].is_string() && v["message"].is_string())),
        "AD collection issues are invalid."
    );
    for kind in ["user", "computer", "group"] {
        let report = &doc["provenance"]["reports"][kind];
        ensure!(
            report["file"].is_string() && report["rows"].as_u64().is_some(),
            "Missing required AD report provenance."
        );
        DateTime::parse_from_rfc3339(s(report, "observed_at"))?;
    }
    let domain = norm(s(&doc["scope"], "domain_dn"));
    ensure!(
        domain.starts_with("dc=") && domain.contains(",dc="),
        "Missing AD domain scope."
    );
    ensure!(
        matches!(
            s(doc, "CollectionStatus"),
            "Unknown" | "Partial" | "Complete"
        ),
        "Invalid AD collection status."
    );
    let records = doc["Records"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("AD Records must be an array."))?;
    let mut ids = BTreeSet::new();
    let mut dns = BTreeSet::new();
    for row in records {
        ensure!(row.is_object(), "AD record must be an object.");
        let kind = s(row, "kind");
        ensure!(
            ["user", "computer", "group", "ou", "container"].contains(&kind),
            "Invalid AD object type."
        );
        ensure!(
            !s(row, "id").is_empty() && ids.insert(s(row, "id")),
            "Duplicate or missing AD ID."
        );
        let dn = norm(s(row, "dn"));
        ensure!(
            (dn == domain || dn.ends_with(&format!(",{domain}"))) && dns.insert(dn.clone()),
            "Duplicate or out-of-scope AD DN."
        );
        ensure!(
            norm(s(row, "domain_dn")) == domain,
            "AD row domain differs from its source scope."
        );
        let expected_parent = if dn == domain {
            ""
        } else {
            parent_dn(s(row, "dn"))
        };
        ensure!(
            norm(s(row, "parent_dn")) == norm(expected_parent),
            "Incorrect AD parent DN."
        );
        DateTime::parse_from_rfc3339(s(row, "observed_at"))?;
        if kind != "container" {
            let guid = uuid::Uuid::parse_str(s(row, "object_guid"))?.to_string();
            ensure!(
                s(row, "id") == format!("ad:{domain}:{guid}"),
                "AD ID must use domain and objectGUID."
            );
            ensure!(
                row["inferred"] == false,
                "Collected objects cannot be inferred."
            );
        } else {
            ensure!(
                row["inferred"] == true && row["object_guid"].is_null(),
                "Inferred containers cannot claim an object GUID."
            );
        }
        for key in ["name", "dn", "parent_dn", "domain_dn", "id"] {
            ensure!(row[key].is_string(), "AD text field is invalid.");
        }
        for key in [
            "display_name",
            "upn",
            "sam_account_name",
            "sid",
            "source_anchor",
        ] {
            ensure!(
                row[key].is_string() || row[key].is_null(),
                "Invalid optional AD text."
            );
        }
        for key in [
            "members",
            "primary_group_members",
            "member_of",
            "redacted_attributes",
        ] {
            ensure!(
                row[key]
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_string)),
                "AD membership/attribute arrays must contain strings."
            );
        }
        ensure!(
            row["enabled"].is_null() || row["enabled"].is_boolean(),
            "AD Enabled must be boolean or null."
        );
        if !row["entra_object_id"].is_null() {
            uuid::Uuid::parse_str(s(row, "entra_object_id"))?;
        }
        let attributes = row["attributes"]
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("AD attributes must be an object."))?;
        for (key, value) in attributes {
            if forbidden(key) {
                bail!("Secret AD attributes must be removed before ingestion.");
            }
            ensure!(
                value.is_string() || value.is_null(),
                "Preserved AD CSV cells must be string or null."
            );
        }
        let multi = row["multi_value_attributes"]
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("AD multivalues must be an object."))?;
        for (key, value) in multi {
            ensure!(
                !forbidden(key)
                    && value
                        .as_array()
                        .is_some_and(|a| a.iter().all(Value::is_string)),
                "Invalid multivalue AD attribute."
            );
        }
        if kind == "user" {
            ensure!(
                matches!(
                    s(&row["service_account"], "status"),
                    "confirmed" | "candidate" | "not_identified"
                ),
                "Invalid service account classification."
            );
            ensure!(
                row["service_account"]["reasons"]
                    .as_array()
                    .is_some_and(|a| a.iter().all(Value::is_string)),
                "Invalid service account evidence."
            );
        }
    }
    for row in records {
        ensure!(
            s(row, "parent_dn").is_empty() || dns.contains(&norm(s(row, "parent_dn"))),
            "AD hierarchy has a missing parent."
        );
    }
    for kind in ["user", "computer", "group", "ou"] {
        if let Some(declared) = doc["provenance"]["reports"][kind]["rows"].as_u64() {
            ensure!(
                records.iter().filter(|r| r["kind"] == kind).count() as u64 == declared,
                "AD report count differs from records."
            );
        }
    }
    let evidence = doc["CloudEvidence"]
        .as_array()
        .ok_or_else(|| anyhow::anyhow!("CloudEvidence must be an array."))?;
    let mut cloud_ids = BTreeSet::new();
    for row in evidence {
        ensure!(row.is_object(), "Cloud evidence must be an object.");
        let kind = s(row, "kind");
        ensure!(
            matches!(kind, "user" | "group"),
            "Invalid cloud evidence kind."
        );
        let oid = uuid::Uuid::parse_str(s(row, "entra_object_id"))?.to_string();
        ensure!(
            cloud_ids.insert((kind, oid.clone())),
            "Duplicate cloud evidence."
        );
        ensure!(
            s(row, "id") == format!("{kind}:{oid}"),
            "Invalid cloud evidence ID."
        );
        DateTime::parse_from_rfc3339(s(row, "observed_at"))?;
        ensure!(
            row["evidence_ref"].is_null() || row["evidence_ref"].is_string(),
            "Invalid cloud evidence reference."
        );
        for key in [
            "is_cloud_managed",
            "mailbox_in_cloud",
            "is_exchange_cloud_managed",
            "writeback_configured",
            "writeback_verified",
        ] {
            ensure!(
                row[key].is_null() || row[key].is_boolean(),
                "Cloud state must be boolean or null."
            );
        }
        ensure!(
            row["writeback_verified"].is_null() || !s(row, "evidence_ref").is_empty(),
            "Writeback verification requires an evidence reference."
        );
    }
    Ok(())
}

#[cfg(test)]
#[derive(Default)]
struct CloudIndex {
    records: HashMap<String, Vec<Value>>,
    sid: HashMap<String, BTreeSet<String>>,
    anchor: HashMap<String, BTreeSet<String>>,
    upn: HashMap<String, BTreeSet<String>>,
    loaded: bool,
}
#[cfg(test)]
impl CloudIndex {
    fn new(rows: Vec<Value>, loaded: bool) -> Self {
        let mut result = Self {
            loaded,
            ..Self::default()
        };
        for row in rows {
            let id = ["Id", "ResourceId", "GroupId"]
                .iter()
                .map(|k| txt(&row, k))
                .find(|v| !v.is_empty())
                .unwrap_or_default();
            let Ok(id) = uuid::Uuid::parse_str(&id) else {
                continue;
            };
            let id = id.to_string();
            for (index, value) in [
                (
                    &mut result.sid,
                    norm(&txt(&row, "OnPremisesSecurityIdentifier")),
                ),
                (&mut result.anchor, txt(&row, "OnPremisesImmutableId")),
                (&mut result.upn, norm(&txt(&row, "UserPrincipalName"))),
            ] {
                if !value.is_empty() {
                    index.entry(value).or_default().insert(id.clone());
                }
            }
            result.records.entry(id).or_default().push(row);
        }
        result
    }
    fn correlate(&self, ad: &Value) -> Value {
        if !self.loaded {
            return json!({"status":"not_loaded","basis":[],"candidate_ids":[],"entra_object_id":null});
        }
        let mut ids = BTreeSet::new();
        let mut basis = vec![];
        let explicit = norm(s(ad, "entra_object_id"));
        if !explicit.is_empty() {
            // Keep a missing explicit identity in the set to expose conflicting UPN evidence.
            ids.insert(explicit.clone());
            basis.push("Explicit Entra object ID");
        }
        for (index, key, label) in [
            (&self.sid, norm(s(ad, "sid")), "On-premises SID"),
            (
                &self.anchor,
                s(ad, "source_anchor").to_string(),
                "Source anchor",
            ),
            (&self.upn, norm(s(ad, "upn")), "UPN"),
        ] {
            if let Some(found) = index.get(&key) {
                ids.extend(found.iter().cloned());
                basis.push(label);
            }
        }
        if ids.is_empty() {
            return json!({"status":"unmatched","basis":[],"candidate_ids":[],"entra_object_id":null});
        }
        if ids.len() != 1 {
            return json!({"status":"ambiguous","basis":basis,"candidate_ids":ids,"entra_object_id":null});
        }
        let id = ids.iter().next().unwrap();
        let Some(rows) = self.records.get(id) else {
            return json!({"status":"unmatched","basis":basis,"candidate_ids":ids,"entra_object_id":null});
        };
        if rows.len() != 1 {
            return json!({"status":"ambiguous","basis":basis,"candidate_ids":ids,"entra_object_id":null});
        }
        let cloud = &rows[0];
        let cloud_sid = norm(&txt(cloud, "OnPremisesSecurityIdentifier"));
        let cloud_anchor = txt(cloud, "OnPremisesImmutableId");
        if (!cloud_sid.is_empty() && !s(ad, "sid").is_empty() && cloud_sid != norm(s(ad, "sid")))
            || (!cloud_anchor.is_empty()
                && !s(ad, "source_anchor").is_empty()
                && cloud_anchor != s(ad, "source_anchor"))
        {
            return json!({"status":"conflict","basis":basis,"candidate_ids":ids,"entra_object_id":null});
        }
        json!({"status":if basis == ["UPN"] {"upn_match"} else {"matched"},
            "basis":basis,"candidate_ids":ids,"entra_object_id":id,
            "cloud":{"id":id,"display_name":txt(cloud,"DisplayName"),"upn":txt(cloud,"UserPrincipalName"),
            "on_premises_sync_enabled":flag(field(cloud,"OnPremisesSyncEnabled")),
            "is_cloud_managed":flag(field(field(cloud,"OnPremisesSyncBehavior"),"IsCloudManaged"))
                .or_else(||flag(field(cloud,"IsCloudManaged"))),
            "last_sync_at":field(cloud,"OnPremisesLastSyncDateTime")}})
    }
}

pub(crate) fn transition(matched: &Value, supplement: Option<&Value>) -> Value {
    if !matches!(s(matched, "status"), "matched" | "upn_match") {
        return json!({"stage":"Unresolved Entra identity","identity_authority":"Unknown",
            "mailbox_in_cloud":null,"exchange_cloud_managed":null,"writeback_configured":null,
            "writeback_verified":null,"observed_at":null,"evidence_ref":null});
    }
    let empty = Value::Null;
    let evidence = supplement.unwrap_or(&empty);
    let cloud_managed =
        flag(&evidence["is_cloud_managed"]).or_else(|| flag(&matched["cloud"]["is_cloud_managed"]));
    let sync = flag(&matched["cloud"]["on_premises_sync_enabled"]);
    let identity_authority = if cloud_managed == Some(true) {
        "Cloud"
    } else if sync == Some(true) {
        "On-premises AD"
    } else {
        "Unknown"
    };
    let exchange = flag(&evidence["is_exchange_cloud_managed"]);
    let mailbox = flag(&evidence["mailbox_in_cloud"]);
    let verified = flag(&evidence["writeback_verified"]);
    let stage = if cloud_managed == Some(true) {
        "Identity authority observed in cloud"
    } else if exchange == Some(true) && verified == Some(true) {
        "Exchange cloud managed; writeback verified"
    } else if exchange == Some(true) {
        "Exchange attributes cloud managed"
    } else if mailbox == Some(true) {
        "Cloud mailbox observed"
    } else if sync == Some(true) {
        "Directory synchronization observed"
    } else {
        "Entra match; transition unknown"
    };
    json!({"stage":stage,"identity_authority":identity_authority,"mailbox_in_cloud":mailbox,
        "exchange_cloud_managed":exchange,"writeback_configured":evidence["writeback_configured"],
        "writeback_verified":verified,"observed_at":evidence["observed_at"],
        "evidence_ref":evidence["evidence_ref"],"upn_match_only":matched["status"]=="upn_match",
        "note":"These are observed states, not a required sequence or proof that AD can be decommissioned."})
}

pub async fn page(State(app): State<App>, headers: HeaderMap) -> ApiResult<Html<&'static str>> {
    crate::permissions::require(&app, &headers, "ad.read").await?;
    Ok(Html(include_str!("../web/ad.html")))
}
pub async fn import(
    State(app): State<App>,
    headers: HeaderMap,
    Json(doc): Json<Value>,
) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::write(&app, &headers, "ad.ingest").await?;
    import_document(&app.pool, &actor.name, &doc)
        .await
        .map(Json)
}

/// Shared initial-seed gate for HTTP uploads and operator Jobs with large archives.
pub async fn import_document(pool: &sqlx::PgPool, actor: &str, doc: &Value) -> ApiResult<Value> {
    validate_document(doc).map_err(|e| invalid(&format!("AD snapshot rejected: {e}")))?;
    let tenant = s(doc, "tenant_id").to_lowercase();
    if let Ok(expected) = std::env::var("AZURE_TENANT_ID") {
        if !expected.eq_ignore_ascii_case(&tenant) {
            return Err(invalid(
                "AD tenant differs from the configured platform tenant.",
            ));
        }
    }
    let bytes = serde_json::to_vec(&doc).map_err(|_| invalid("Invalid AD document."))?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    drop(bytes);
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(72031013)",
    ))
    .execute(&mut *tx)
    .await?;
    let tenants:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT lower(metadata->>'tenant_id') FROM source_documents WHERE id IN ('users','groups','enterprise') AND metadata->>'tenant_id' IS NOT NULL")).fetch_all(&mut *tx).await?;
    if tenants.iter().any(|t| t != &tenant) {
        return Err(invalid("AD tenant differs from accepted Entra evidence."));
    }
    let prior: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sha256 FROM platform_ad_snapshot WHERE singleton",
    ))
    .fetch_optional(&mut *tx)
    .await?;
    if let Some(prior) = prior {
        if prior == hash {
            return Ok(json!({"ok":true,"unchanged":true,"sha256":hash}));
        }
        return Err(ApiError(StatusCode::CONFLICT,"AD initial seed already exists. Follow-up collection must use the future direct AD connector; this upload cannot replace it.".into()));
    }
    let legacy: bool = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT EXISTS(SELECT 1 FROM source_documents WHERE id='onprem_ad')",
    ))
    .fetch_one(&mut *tx)
    .await?;
    if legacy {
        return Err(ApiError(StatusCode::CONFLICT,"Previously ingested AD evidence is already available. Initial upload cannot replace it.".into()));
    }
    let metadata: serde_json::Map<String, Value> = doc
        .as_object()
        .unwrap()
        .iter()
        .filter(|(k, _)| !["Records", "CloudEvidence"].contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    sqlx::query(&crate::tenants::sql("INSERT INTO platform_ad_snapshot(singleton,sha256,metadata,imported_by) VALUES(true,$1,$2,$3)")).bind(&hash).bind(Value::Object(metadata)).bind(actor).execute(&mut *tx).await?;
    for collection in ["Records", "CloudEvidence"] {
        for (chunk_index, chunk) in values(doc, collection).chunks(200).enumerate() {
            let mut q = sqlx::QueryBuilder::<sqlx::Postgres>::new(
                crate::tenants::sql(
                    "INSERT INTO platform_ad_records(collection,object_id,ordinal,data) ",
                )
                .into_owned(),
            );
            q.push_values(chunk.iter().enumerate(), |mut b, (i, r)| {
                b.push_bind(collection)
                    .push_bind(s(r, "id"))
                    .push_bind((chunk_index * 200 + i) as i64)
                    .push_bind(r);
            });
            q.build().execute(&mut *tx).await?;
        }
    }
    let result = json!({"ok":true,"sha256":hash,"records":values(doc,"Records").len()});
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('ad_snapshot',$1,$2,'Classic AD initial seed imported',$3)")).bind(&hash).bind(actor).bind(&result).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(result)
}
pub fn routes() -> Router<App> {
    Router::new()
        .route("/ad", get(page))
        .route("/api/ad/bootstrap", get(crate::ad_browser::bootstrap))
        .route("/api/ad/containers", get(crate::ad_browser::containers))
        .route("/api/ad/members", get(crate::ad_browser::members))
        .route("/api/ad/object", get(crate::ad_browser::object))
        .route("/api/ad/export.csv", get(crate::ad_browser::export))
        .route(
            "/api/ad/import",
            post(import).layer(DefaultBodyLimit::max(256 * 1024 * 1024)),
        )
        .route(
            "/ad.js",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/javascript; charset=utf-8")],
                    include_str!("../web/ad.js"),
                )
            }),
        )
        .route(
            "/ad.css",
            get(|| async {
                (
                    [(header::CONTENT_TYPE, "text/css; charset=utf-8")],
                    include_str!("../web/ad.css"),
                )
            }),
        )
}

#[cfg(test)]
pub async fn verify_indexed_correlations(c: &mut sqlx::PgConnection) -> anyhow::Result<()> {
    let a = "90000000-0000-4000-8000-000000000001";
    let b = "90000000-0000-4000-8000-000000000002";
    let cloud = json!({"Id":a,"DisplayName":"One","UserPrincipalName":"one@example.invalid","OnPremisesSecurityIdentifier":"S-1","OnPremisesImmutableId":"Anchor","OnPremisesSyncEnabled":true,"OnPremisesSyncBehavior":{"IsCloudManaged":false}});
    for rows in [
        vec![],
        vec![cloud.clone()],
        vec![cloud.clone(), cloud.clone()],
        vec![
            cloud.clone(),
            json!({"Id":b,"UserPrincipalName":"one@example.invalid","OnPremisesSecurityIdentifier":"S-2"}),
        ],
    ] {
        let mut projected = Vec::new();
        for r in &rows {
            let value: Value = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT public.ad_cloud_profile($1,$2)",
            ))
            .bind(r)
            .bind(r["Id"].as_str().unwrap())
            .fetch_one(&mut *c)
            .await?;
            projected.push(value);
        }
        for ad in [
            json!({"kind":"user"}),
            json!({"kind":"user","upn":"ONE@example.invalid"}),
            json!({"kind":"user","sid":"S-1"}),
            json!({"kind":"user","source_anchor":"Anchor"}),
            json!({"kind":"user","entra_object_id":a}),
            json!({"kind":"user","entra_object_id":b,"upn":"one@example.invalid"}),
            json!({"kind":"user","sid":"conflicting","upn":"one@example.invalid"}),
            json!({"kind":"user","sid":"S-1","source_anchor":"conflicting"}),
        ] {
            for loaded in [true, false] {
                let expected = CloudIndex::new(rows.clone(), loaded).correlate(&ad);
                let actual: Value = sqlx::query_scalar(&crate::tenants::sql(
                    "SELECT public.ad_cloud_match($1,$2,$3)",
                ))
                .bind(&ad)
                .bind(json!(projected))
                .bind(loaded)
                .fetch_one(&mut *c)
                .await?;
                anyhow::ensure!(
                    expected == actual,
                    "Indexed AD match differs: input={ad}, expected={expected}, actual={actual}"
                );
            }
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "11111111-1111-4111-8111-111111111111";
    const ID2: &str = "22222222-2222-4222-8222-222222222222";
    #[test]
    fn upns_are_case_insensitive_but_ad_guids_are_not_cloud_ids() {
        let index = CloudIndex::new(
            vec![json!({"Id":ID,"UserPrincipalName":"USER@EXAMPLE.TEST"})],
            true,
        );
        assert_eq!(
            index.correlate(&json!({"upn":"user@example.test"}))["status"],
            "upn_match"
        );
        assert_eq!(
            index.correlate(&json!({"object_guid":ID}))["status"],
            "unmatched"
        );
    }
    #[test]
    fn conflicting_and_duplicate_matches_are_never_selected() {
        let index = CloudIndex::new(
            vec![
                json!({"Id":ID,"UserPrincipalName":"u@example.test","OnPremisesSecurityIdentifier":"S-1-5-1"}),
                json!({"Id":ID2,"UserPrincipalName":"u@example.test","OnPremisesSecurityIdentifier":"S-1-5-2"}),
            ],
            true,
        );
        assert_eq!(
            index.correlate(&json!({"upn":"u@example.test"}))["status"],
            "ambiguous"
        );
        assert_eq!(
            index.correlate(&json!({"entra_object_id":ID,"sid":"S-1-5-2"}))["status"],
            "ambiguous"
        );
        let one = CloudIndex::new(
            vec![
                json!({"Id":ID,"UserPrincipalName":"u@example.test","OnPremisesSecurityIdentifier":"S-1-5-2"}),
            ],
            true,
        );
        assert_eq!(
            one.correlate(&json!({"upn":"u@example.test","sid":"S-1-5-1"}))["status"],
            "conflict"
        );
    }
    #[test]
    fn missing_sync_and_mail_attributes_do_not_prove_a_transition() {
        let matched = json!({"status":"matched","cloud":{"on_premises_sync_enabled":null}});
        assert_eq!(transition(&matched, None)["identity_authority"], "Unknown");
        let exchange = json!({"is_exchange_cloud_managed":true});
        assert_eq!(
            transition(&matched, Some(&exchange))["writeback_verified"],
            Value::Null
        );
        assert_eq!(
            transition(&matched, Some(&exchange))["identity_authority"],
            "Unknown"
        );
        let soa = json!({"is_cloud_managed":true});
        assert_eq!(
            transition(&matched, Some(&soa))["stage"],
            "Identity authority observed in cloud"
        );
    }
    #[test]
    fn empty_sources_and_not_loaded_sources_remain_distinct() {
        assert_eq!(
            CloudIndex::new(vec![], false).correlate(&json!({}))["status"],
            "not_loaded"
        );
        assert_eq!(
            CloudIndex::new(vec![], true).correlate(&json!({}))["status"],
            "unmatched"
        );
        assert_eq!(
            parent_dn(r"OU=Research\, Development,OU=People,DC=example,DC=test"),
            "OU=People,DC=example,DC=test"
        );
    }
}
