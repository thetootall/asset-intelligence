//! Normalize the IT landscape workbook snapshot without guessing application identities.
use crate::sources::{self, Manifest, SourceObservation};
use anyhow::{anyhow, bail, Result};
use chrono::{DateTime, NaiveDate, NaiveDateTime, Utc};
use serde::Serialize;
use serde_json::{json, Value};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

#[derive(Clone, Debug, Serialize)]
pub struct ItGroup {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Serialize)]
pub struct ItProvisioningJob {
    pub id: String,
    pub template_id: Option<String>,
    pub status: Option<String>,
    pub schedule_state: Option<String>,
    pub schema_read_failed: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct ItRecord {
    pub id: String,
    pub tenant_id: String,
    pub service_principal_id: String,
    pub app_id: Option<String>,
    pub display_name: String,
    pub enabled: Option<bool>,
    pub service_principal_type: Option<String>,
    pub publisher: Option<String>,
    pub sso_mode: Option<String>,
    pub assignment_required: Option<bool>,
    pub owner_count: Option<i64>,
    pub owner_display_names: Vec<String>,
    pub owner_source: Option<String>,
    pub created_at: Option<String>,
    pub last_changed_at: Option<String>,
    pub last_accessed_at: Option<String>,
    pub access_collection_status: Option<String>,
    pub direct_user_assignments: Option<i64>,
    pub group_assignments: Option<i64>,
    pub effective_user_assignments: Option<i64>,
    pub assigned_groups: Vec<ItGroup>,
    pub sign_in_events_30d: Option<i64>,
    pub provisioning_enabled: Option<bool>,
    pub provisioning_status: Option<String>,
    pub provisioning_job_count: Option<i64>,
    pub provisioning_jobs: Vec<ItProvisioningJob>,
    pub certificate_count: Option<i64>,
    pub certificate_earliest_expiry: Option<String>,
    pub certificate_status: Option<String>,
    pub governance_status: Option<String>,
    pub governance_completed_at: Option<String>,
    pub governed_resource_count: Option<i64>,
    pub governed_member_rows: Option<i64>,
    pub ungoverned_member_rows: Option<i64>,
    pub access_package_count: Option<i64>,
    pub access_package_names: Vec<String>,
    pub csa_covered_user_count: Option<i64>,
    pub csa_coverage_percent: Option<f64>,
    pub source_completed_at: Option<String>,
    pub source_provenance: Value,
    pub warnings: Vec<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct ItSnapshot {
    pub records: Vec<ItRecord>,
    pub metadata: Value,
    pub fingerprint: String,
}

pub fn load(root: &Path, manifest: &Manifest) -> Result<ItSnapshot> {
    let definition = manifest
        .sources
        .iter()
        .find(|s| s.kind == "it_landscape")
        .ok_or_else(|| anyhow!("No IT application landscape source is connected."))?;
    let (document, observation) = sources::read_document(root, definition)?;
    normalize(&document, &observation)
}

fn text(row: &Value, key: &str) -> Option<String> {
    row.get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}
fn has_value(value: Option<&Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
}
fn guid(value: &str) -> Result<String> {
    Uuid::parse_str(value.trim())
        .map(|id| id.to_string())
        .map_err(|_| anyhow!("The IT source contains an invalid tenant or application identifier."))
}
fn required_guid(row: &Value, key: &str) -> Result<String> {
    guid(&text(row, key).ok_or_else(|| {
        anyhow!("The IT source is missing a required tenant or application identifier.")
    })?)
}
fn row_identity(row: &Value, tenant: &str) -> Result<String> {
    if let Some(other) = text(row, "TenantId").or_else(|| text(row, "tenant_id")) {
        if guid(&other)? != tenant {
            bail!("An IT source row belongs to a different tenant.");
        }
    }
    required_guid(row, "ServicePrincipalId")
}
fn records<'a>(document: &'a Value, key: &str, required: bool) -> Result<&'a [Value]> {
    match document.get(key) {
        None | Some(Value::Null) if !required => Ok(&[]),
        Some(Value::Array(rows)) if rows.iter().all(Value::is_object) => Ok(rows),
        _ => bail!("The IT source has an invalid record collection."),
    }
}
fn integer(value: &Value) -> Option<i64> {
    value
        .as_i64()
        .filter(|v| *v >= 0)
        .or_else(|| {
            value
                .as_f64()
                .filter(|v| v.is_finite() && *v >= 0.0 && *v < i64::MAX as f64 && v.fract() == 0.0)
                .map(|v| v as i64)
        })
        .or_else(|| {
            value
                .as_str()
                .and_then(|v| v.trim().parse::<i64>().ok())
                .filter(|v| *v >= 0)
        })
}
fn count(row: &Value, key: &str, warnings: &mut Vec<String>) -> Option<i64> {
    let result = row.get(key).and_then(integer);
    if result.is_none() && has_value(row.get(key)) {
        warnings.push(format!(
            "{key} is not a valid nonnegative count; its value is unknown."
        ));
    }
    result
}
fn boolean(row: &Value, key: &str, warnings: &mut Vec<String>) -> Option<bool> {
    let result = row.get(key).and_then(|value| {
        value.as_bool().or_else(|| {
            value
                .as_str()
                .and_then(|s| match s.trim().to_ascii_lowercase().as_str() {
                    "true" => Some(true),
                    "false" => Some(false),
                    _ => None,
                })
        })
    });
    if result.is_none() && has_value(row.get(key)) {
        warnings.push(format!(
            "{key} is not a recognized Boolean; its value is unknown."
        ));
    }
    result
}
fn percentage(row: &Value, key: &str, warnings: &mut Vec<String>) -> Option<f64> {
    let result = row
        .get(key)
        .and_then(|v| {
            v.as_f64()
                .or_else(|| v.as_str().and_then(|s| s.parse::<f64>().ok()))
        })
        .filter(|v| v.is_finite() && (0.0..=100.0).contains(v));
    if result.is_none() && has_value(row.get(key)) {
        warnings.push(format!(
            "{key} is outside the supported percentage range; its value is unknown."
        ));
    }
    result
}
fn date(row: &Value, key: &str, warnings: &mut Vec<String>) -> Option<String> {
    let raw = text(row, key)?;
    if let Ok(date) = DateTime::parse_from_rfc3339(&raw) {
        return Some(date.with_timezone(&Utc).to_rfc3339());
    }
    if NaiveDateTime::parse_from_str(&raw, "%Y-%m-%dT%H:%M:%S%.f").is_ok()
        || NaiveDateTime::parse_from_str(&raw, "%Y-%m-%d %H:%M:%S%.f").is_ok()
        || NaiveDate::parse_from_str(&raw, "%Y-%m-%d").is_ok()
    {
        warnings.push(
            "A workbook date has no timezone; its original calendar value is preserved.".into(),
        );
        return Some(raw);
    }
    warnings.push(format!(
        "{key} is not a recognized timestamp; its value is unknown."
    ));
    None
}
fn names(row: &Value, key: &str) -> Vec<String> {
    text(row, key)
        .map(|value| {
            value
                .split(';')
                .map(str::trim)
                .filter(|s| !s.is_empty())
                .map(str::to_owned)
                .collect::<std::collections::BTreeSet<_>>()
                .into_iter()
                .collect()
        })
        .unwrap_or_default()
}
fn error_flag(row: &Value, flag: &str, legacy: &str) -> bool {
    row.get(flag)
        .and_then(Value::as_bool)
        .unwrap_or_else(|| has_value(row.get(legacy)))
}

fn normalize(document: &Value, observation: &SourceObservation) -> Result<ItSnapshot> {
    if document["schema_version"] != "1.0" {
        bail!("The IT landscape schema is unsupported.");
    }
    let tenant_id = required_guid(document, "tenant_id")?;
    let workbook_sha256 = text(document, "workbook_sha256")
        .filter(|hash| hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()))
        .ok_or_else(|| anyhow!("The IT landscape workbook fingerprint is missing or invalid."))?;
    let source_completed_at = text(document, "source_completed_at")
        .map(|date| {
            DateTime::parse_from_rfc3339(&date).map(|date| date.with_timezone(&Utc).to_rfc3339())
        })
        .transpose()
        .map_err(|_| anyhow!("The IT source collector completion timestamp is invalid."))?;
    let generated_at = text(document, "generated_at")
        .map(|date| {
            DateTime::parse_from_rfc3339(&date).map(|date| date.with_timezone(&Utc).to_rfc3339())
        })
        .transpose()
        .map_err(|_| anyhow!("The IT source publication timestamp is invalid."))?;
    let catalog = records(document, "catalog_rows", true)?;
    if catalog.is_empty() {
        bail!("The IT application catalog is empty; the previous snapshot has been preserved.");
    }
    let mut result = Vec::with_capacity(catalog.len());
    let mut ids = HashSet::new();
    let mut application_ids: HashMap<String, usize> = HashMap::new();
    for row in catalog {
        let service_principal_id = row_identity(row, &tenant_id)?;
        if !ids.insert(service_principal_id.clone()) {
            bail!("The IT application catalog contains duplicate service-principal identifiers.");
        }
        let app_id = text(row, "AppId").map(|id| guid(&id)).transpose()?;
        if let Some(id) = &app_id {
            *application_ids.entry(id.clone()).or_default() += 1;
        }
        let mut warnings = Vec::new();
        let owner_count = count(row, "OwnerCount", &mut warnings);
        if owner_count == Some(0) {
            warnings.push("No technical owner evidence is present. Retrieval success and accountable ownership still require verification.".into());
        }
        let lookup_failed = error_flag(row, "ProvisioningLookupFailed", "ProvisioningLookupError");
        if lookup_failed {
            warnings.push("The provisioning lookup failed. A reported empty job set does not prove provisioning is unconfigured.".into());
        }
        if error_flag(
            row,
            "AccessPackageGovernanceHasIssues",
            "AccessPackageGovernanceIssues",
        ) {
            warnings.push("The workbook records access-package governance issues; the collected governance evidence requires review.".into());
        }
        let access_collection_status = text(row, "LastAccessCollectionStatus");
        if !access_collection_status
            .as_deref()
            .is_some_and(|s| matches!(s.to_ascii_lowercase().as_str(), "complete" | "completed"))
        {
            warnings.push("Access collection is unavailable or unverified. A historical last-accessed date does not establish current activity.".into());
        }
        let provisioning_completed_at = date(row, "ProvisioningEnrichedUtc", &mut warnings);
        let mut record = ItRecord {
            id: format!("entra:{tenant_id}:{service_principal_id}"),
            tenant_id: tenant_id.clone(),
            service_principal_id,
            app_id,
            display_name: text(row, "DisplayName")
                .unwrap_or_else(|| "Unnamed service principal".into()),
            enabled: boolean(row, "AccountEnabled", &mut warnings),
            service_principal_type: text(row, "ServicePrincipalType"),
            publisher: text(row, "PublisherName"),
            sso_mode: text(row, "SsoType").or_else(|| text(row, "GraphPreferredSingleSignOnMode")),
            assignment_required: boolean(row, "AppRoleAssignmentRequired", &mut warnings),
            owner_count,
            owner_display_names: names(row, "OwnerDisplayNames"),
            owner_source: text(row, "OwnerSource"),
            created_at: date(row, "CreatedDateTime", &mut warnings),
            last_changed_at: date(row, "LastChangedDateTime", &mut warnings),
            last_accessed_at: date(row, "LastAccessedDateTime", &mut warnings),
            access_collection_status,
            direct_user_assignments: count(row, "ActualAppUserAssignmentCount", &mut warnings),
            group_assignments: count(row, "ActualAppGroupAssignmentCount", &mut warnings),
            effective_user_assignments: count(row, "EffectiveUserAssignmentCount", &mut warnings),
            assigned_groups: vec![],
            // This workbook does not contain sign-in event counts. Last-accessed dates cannot reconstruct them.
            sign_in_events_30d: None,
            provisioning_enabled: if lookup_failed {
                None
            } else {
                boolean(row, "ProvisioningEnabled", &mut warnings)
            },
            provisioning_status: if lookup_failed {
                Some("Unknown".into())
            } else {
                text(row, "ProvisioningStatus")
            },
            provisioning_job_count: if lookup_failed {
                None
            } else {
                count(row, "ProvisioningJobCount", &mut warnings)
            },
            provisioning_jobs: vec![],
            certificate_count: count(row, "SamlCertificateCount", &mut warnings),
            certificate_earliest_expiry: date(
                row,
                "SamlCertificateEarliestExpiryDateTime",
                &mut warnings,
            ),
            certificate_status: text(row, "SamlCertificateStatus"),
            governance_status: text(row, "AccessPackageGovernanceStatus"),
            governance_completed_at: date(
                row,
                "AccessPackageGovernanceCompletedUtc",
                &mut warnings,
            ),
            governed_resource_count: count(
                row,
                "AccessPackageGovernedResourceCount",
                &mut warnings,
            ),
            governed_member_rows: count(row, "AccessPackageGovernedUserCount", &mut warnings),
            ungoverned_member_rows: count(row, "AccessPackageUngovernedUserCount", &mut warnings),
            // Package display names are labels, not stable package identifiers, so no unique package count is inferred.
            access_package_count: None,
            access_package_names: names(row, "AccessPackageNames"),
            csa_covered_user_count: count(
                row,
                "CustomSecurityAttributeCoverageCount",
                &mut warnings,
            ),
            csa_coverage_percent: percentage(
                row,
                "CustomSecurityAttributeCoveragePercent",
                &mut warnings,
            ),
            source_completed_at: source_completed_at.clone(),
            source_provenance: json!({"source_id":"it_landscape","sheet":"Application Catalog","source_sha256":observation.sha256,
                "workbook_sha256":workbook_sha256,"provisioning_completed_at":provisioning_completed_at,
                "provisioning_lookup_failed":lookup_failed,"assignment_counts_basis":"Observed workbook assignment rows; zero is not a per-application successful-query attestation.",
                "governance_counts_basis":"Resource membership rows; not distinct tenant people.","identity_basis":"Workbook tenant and service-principal ID; no display-name or AppId joins.",
                "sso_protocol_detail":text(row,"SsoProtocolDetail"),"graph_preferred_sso_mode":text(row,"GraphPreferredSingleSignOnMode"),
                "oidc_redirect_uris":names(row,"OidcRedirectUris"),"oidc_configuration_source":text(row,"OidcConfigurationSource"),
                "saml_entity_ids":names(row,"SamlEntityIds"),"saml_reply_urls":names(row,"SamlReplyUrls"),
                "saml_sign_on_url":text(row,"SamlSignOnUrl"),"saml_logout_url":text(row,"SamlLogoutUrl"),
                "saml_relay_state":text(row,"SamlRelayState"),"saml_metadata_url":text(row,"SamlMetadataUrl"),
                "last_changed_timestamp_source":text(row,"LastChangedTimestampSource"),"last_accessed_source":text(row,"LastAccessedSource")}),
            warnings: vec![],
        };
        warnings.sort();
        warnings.dedup();
        record.warnings = warnings;
        result.push(record);
    }
    let indexes: HashMap<String, usize> = result
        .iter()
        .enumerate()
        .map(|(index, row)| (row.service_principal_id.clone(), index))
        .collect();
    let mut source_warnings = vec![
        "IT application records are service principals. They are a separate inventory from purchased software assets.".into(),
        "Assignment counts are observed access relationships; missing or failed reads are not proof of zero access.".into(),
        "Governance memberships may count the same person across multiple resources and applications.".into(),
        "Workbook package labels and name-based vendor review candidates are not verified identity links.".into(),
        "The workbook executive provisioning-job total includes scope rows; application job counts and actual job rows are used instead.".into(),
    ];
    if source_completed_at.is_none() {
        source_warnings.push("Collector completion is not known for the combined workbook. Publication and file timestamps do not certify source freshness.".into());
    }
    let collisions = application_ids.values().filter(|count| **count > 1).count();
    if collisions > 0 {
        source_warnings.push(format!("{collisions} application IDs occur on multiple service principals. Records remain separate and no AppId joins are performed."));
        for row in &mut result {
            if row
                .app_id
                .as_ref()
                .and_then(|id| application_ids.get(id))
                .is_some_and(|count| *count > 1)
            {
                row.warnings.push("This application ID occurs on multiple service principals; use the tenant and service-principal identity.".into());
            }
        }
    }
    let mut groups: HashMap<usize, BTreeMap<String, String>> = HashMap::new();
    let group_rows = records(document, "group_assignment_rows", false)?;
    let mut orphan_group_rows = 0;
    for row in group_rows {
        let spid = row_identity(row, &tenant_id)?;
        let Some(index) = indexes.get(&spid).copied() else {
            orphan_group_rows += 1;
            continue;
        };
        let Some(group_id) = text(row, "GroupId").or_else(|| text(row, "AssignedGroupId")) else {
            bail!("An IT group-assignment row is missing its group identifier.");
        };
        let group_id = guid(&group_id)?;
        let name = text(row, "GroupDisplayName")
            .or_else(|| text(row, "AssignedGroupDisplayName"))
            .unwrap_or_else(|| "Unnamed group".into());
        groups
            .entry(index)
            .or_default()
            .entry(group_id)
            .or_insert(name);
    }
    for (index, members) in groups {
        result[index].assigned_groups = members
            .into_iter()
            .map(|(id, name)| ItGroup { id, name })
            .collect();
    }
    if orphan_group_rows > 0 {
        source_warnings.push(format!("{orphan_group_rows} group context rows reference service principals outside this workbook catalog and were not linked."));
    }
    if !group_rows.is_empty() {
        for row in &mut result {
            row.source_provenance["group_context_sheet"] = json!("App User Group Context");
            if row.group_assignments.is_some_and(|count| count > 0)
                && row.assigned_groups.is_empty()
            {
                row.warnings.push("Group assignments are recorded but this workbook has no expanded group context for the application. Groups without collected members may be absent.".into());
            }
        }
    }
    let provisioning_rows = records(document, "provisioning_rows", false)?;
    let mut job_ids: HashMap<usize, HashSet<String>> = HashMap::new();
    let mut scope_groups: HashMap<usize, BTreeMap<String, String>> = HashMap::new();
    let mut scope_row_count = 0usize;
    let mut orphan_job_rows = 0;
    for row in provisioning_rows {
        let spid = row_identity(row, &tenant_id)?;
        let Some(index) = indexes.get(&spid).copied() else {
            orphan_job_rows += 1;
            continue;
        };
        // Scope-group rows intentionally repeat JobId and never create additional jobs.
        let row_type = text(row, "RowType")
            .unwrap_or_default()
            .to_ascii_lowercase();
        if row_type.contains("scope") {
            let group_id = required_guid(row, "ScopeGroupId")?;
            let group_name =
                text(row, "ScopeGroupDisplayName").unwrap_or_else(|| "Unnamed group".into());
            scope_groups
                .entry(index)
                .or_default()
                .entry(group_id)
                .or_insert(group_name);
            scope_row_count += 1;
            continue;
        }
        if !matches!(row_type.as_str(), "provisioning job" | "provisioningjob") {
            continue;
        }
        let Some(id) = text(row, "JobId") else {
            continue;
        };
        if !job_ids.entry(index).or_default().insert(id.clone()) {
            continue;
        }
        result[index].provisioning_jobs.push(ItProvisioningJob {
            id,
            template_id: text(row, "TemplateId"),
            status: text(row, "Status"),
            schedule_state: text(row, "ScheduleState"),
            schema_read_failed: error_flag(row, "SchemaReadFailed", "SchemaReadError"),
        });
    }
    if orphan_job_rows > 0 {
        source_warnings.push(format!("{orphan_job_rows} provisioning rows reference service principals outside this workbook catalog and were not linked."));
    }
    for (index, groups) in scope_groups {
        result[index].source_provenance["provisioning_scope_groups"] = json!(groups
            .into_iter()
            .map(|(id, name)| ItGroup { id, name })
            .collect::<Vec<_>>());
        result[index].source_provenance["provisioning_scope_basis"] = json!("Assigned groups are potential provisioning scope, not proof that every member is provisioned.");
    }
    if !provisioning_rows.is_empty() {
        for row in &mut result {
            row.source_provenance["provisioning_sheet"] =
                json!("Provisioning Jobs (scope rows excluded)");
            if row
                .provisioning_job_count
                .is_some_and(|count| count != row.provisioning_jobs.len() as i64)
            {
                row.warnings.push("The application job count and the workbook job rows do not reconcile; review both collection results.".into());
            }
        }
    }
    // Governance rows are joined by SPID solely to record independently collected status and timestamp evidence.
    let governance_rows = records(document, "governance_rows", false)?;
    let mut governance_counts: HashMap<usize, usize> = HashMap::new();
    let mut orphan_governance_rows = 0;
    for row in governance_rows {
        let spid = row_identity(row, &tenant_id)?;
        let Some(index) = indexes.get(&spid).copied() else {
            orphan_governance_rows += 1;
            continue;
        };
        *governance_counts.entry(index).or_default() += 1;
    }
    for (index, count) in governance_counts {
        result[index].source_provenance["governance_mapping_rows"] = json!(count);
    }
    if orphan_governance_rows > 0 {
        source_warnings.push(format!("{orphan_governance_rows} governance rows reference service principals outside this workbook catalog and were not linked."));
    }
    let svr_rows = records(document, "svr_coverage_rows", false)?;
    let mut seen_svr = HashSet::new();
    let mut orphan_svr_rows = 0;
    for row in svr_rows {
        let spid = row_identity(row, &tenant_id)?;
        if !seen_svr.insert(spid.clone()) {
            bail!("The IT review-coverage sheet contains duplicate application identities.");
        }
        let Some(index) = indexes.get(&spid).copied() else {
            orphan_svr_rows += 1;
            continue;
        };
        let found = boolean(row, "SvrApprovalFound", &mut result[index].warnings);
        result[index].source_provenance["svr_candidates"] = json!({"name_based":true,"found":found,"request_keys":names(row,"SvrRequestKeys"),
            "interpretation":"Workbook name-based review candidates only; not a verified application link or an approval decision."});
    }
    if orphan_svr_rows > 0 {
        source_warnings.push(format!("{orphan_svr_rows} review candidate rows reference service principals outside this catalog and were not linked."));
    }
    let metadata = json!({"schema_version":"1.0","tenant_id":tenant_id,"workbook_sha256":workbook_sha256,
        "workbook_name":text(document,"workbook_name"),"workbook_metadata":{"created":text(&document["workbook_metadata"],"created"),"modified":text(&document["workbook_metadata"],"modified")},
        "date_semantics":text(document,"date_semantics"),
        "source_sha256":observation.sha256,"source_completed_at":source_completed_at,"generated_at":generated_at,
        "source_completed_at_basis":text(document,"source_completed_at_basis"),"record_count":result.len(),
        "group_context_rows":group_rows.len(),"provisioning_job_rows":result.iter().map(|r|r.provisioning_jobs.len()).sum::<usize>(),
        "provisioning_scope_rows":scope_row_count,"svr_candidate_rows":svr_rows.len(),"governance_mapping_rows":governance_rows.len(),"duplicate_app_id_groups":collisions,"warnings":source_warnings});
    Ok(ItSnapshot {
        records: result,
        metadata,
        fingerprint: observation.sha256.clone(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    const TENANT: &str = "11111111-1111-4111-8111-111111111111";
    const APP: &str = "22222222-2222-4222-8222-222222222222";
    const SP1: &str = "33333333-3333-4333-8333-333333333333";
    const SP2: &str = "44444444-4444-4444-8444-444444444444";
    const GROUP: &str = "55555555-5555-4555-8555-555555555555";
    fn observation() -> SourceObservation {
        SourceObservation {
            sha256: "b".repeat(64),
            bytes: 100,
            file_modified_at: "2026-09-25T00:00:00Z".into(),
            source_completed_at: None,
            schema_version: Some("1.0".into()),
            record_count: None,
            collection_status: "Unknown".into(),
            metrics: json!({}),
            warnings: vec![],
        }
    }
    fn document(rows: Value) -> Value {
        json!({"schema_version":"1.0","tenant_id":TENANT,"workbook_sha256":"a".repeat(64),"generated_at":"2026-09-25T00:00:00Z","source_completed_at":null,"catalog_rows":rows})
    }
    fn app(id: &str) -> Value {
        json!({"ServicePrincipalId":id,"AppId":APP,"DisplayName":"Test application"})
    }

    #[test]
    fn missing_metrics_remain_unknown_and_sign_in_identities_are_not_projected() {
        let mut row = app(SP1);
        row["OwnerDisplayNames"] = json!("Technical owner");
        row["LastAccessedByUserPrincipalName"] = json!("private@example.invalid");
        let snapshot = normalize(&document(json!([row])), &observation()).unwrap();
        let row = &snapshot.records[0];
        assert_eq!(row.id, format!("entra:{TENANT}:{SP1}"));
        assert!(row.owner_count.is_none());
        assert!(row.direct_user_assignments.is_none());
        assert!(row.sign_in_events_30d.is_none());
        assert!(row.source_completed_at.is_none());
        assert_eq!(row.owner_display_names, vec!["Technical owner"]);
        let serialized = serde_json::to_string(&snapshot).unwrap();
        assert!(!serialized.contains("private@example.invalid"));
    }

    #[test]
    fn duplicated_app_ids_do_not_merge_service_principals_or_assignment_context() {
        let mut input = document(json!([app(SP1), app(SP2)]));
        input["group_assignment_rows"] =
            json!([{"ServicePrincipalId":SP1,"GroupId":GROUP,"GroupDisplayName":"Engineering"}]);
        let snapshot = normalize(&input, &observation()).unwrap();
        assert_eq!(snapshot.records.len(), 2);
        assert_eq!(snapshot.records[0].assigned_groups.len(), 1);
        assert!(snapshot.records[1].assigned_groups.is_empty());
        assert_eq!(snapshot.metadata["duplicate_app_id_groups"], 1);
    }

    #[test]
    fn duplicate_and_invalid_catalog_identities_reject_the_snapshot() {
        for rows in [
            json!([app(SP1), app(SP1)]),
            json!([{"DisplayName":"Missing identity"}]),
            json!([{"ServicePrincipalId":"invalid"}]),
        ] {
            assert!(normalize(&document(rows), &observation()).is_err());
        }
    }

    #[test]
    fn context_rows_from_another_tenant_cannot_attach() {
        let mut input = document(json!([app(SP1)]));
        input["group_assignment_rows"] =
            json!([{"TenantId":SP2,"ServicePrincipalId":SP1,"GroupId":GROUP}]);
        assert!(normalize(&input, &observation()).is_err());
    }

    #[test]
    fn zero_and_failed_provisioning_are_distinct() {
        let mut zero = app(SP1);
        zero["ProvisioningJobCount"] = json!(0);
        zero["ProvisioningEnabled"] = json!(false);
        let mut failed = app(SP2);
        failed["ProvisioningJobCount"] = json!(0);
        failed["ProvisioningLookupError"] = json!("private failure details");
        let snapshot = normalize(&document(json!([zero, failed])), &observation()).unwrap();
        assert_eq!(snapshot.records[0].provisioning_job_count, Some(0));
        assert_eq!(snapshot.records[1].provisioning_job_count, None);
        assert_eq!(
            snapshot.records[1].provisioning_status.as_deref(),
            Some("Unknown")
        );
        assert!(!serde_json::to_string(&snapshot)
            .unwrap()
            .contains("private failure details"));
    }

    #[test]
    fn scope_rows_do_not_inflate_jobs_and_name_only_rows_cannot_link() {
        let mut input = document(json!([app(SP1)]));
        input["provisioning_rows"] = json!([
            {"ServicePrincipalId":SP1,"RowType":"ProvisioningJob","JobId":"job-1"},
            {"ServicePrincipalId":SP1,"RowType":"ScopeGroup","JobId":"scope-only","ScopeGroupId":GROUP,"ScopeGroupDisplayName":"Engineering"},
            {"ServicePrincipalId":SP1,"RowType":"ProvisioningJob","JobId":"job-1"}]);
        let snapshot = normalize(&input, &observation()).unwrap();
        assert_eq!(snapshot.records[0].provisioning_jobs.len(), 1);
        assert_eq!(
            snapshot.records[0].source_provenance["provisioning_scope_groups"][0]["id"],
            GROUP
        );
        assert_eq!(snapshot.metadata["provisioning_scope_rows"], 1);
        input["group_assignment_rows"] =
            json!([{"Application":"Test application","GroupId":GROUP}]);
        assert!(normalize(&input, &observation()).is_err());
    }

    #[test]
    fn historical_access_date_never_becomes_a_sign_in_count() {
        let mut row = app(SP1);
        row["LastAccessedDateTime"] = json!("2026-09-01T14:00:00Z");
        row["LastAccessCollectionStatus"] = json!("Unavailable or unknown");
        let snapshot = normalize(&document(json!([row])), &observation()).unwrap();
        assert!(snapshot.records[0].last_accessed_at.is_some());
        assert!(snapshot.records[0].sign_in_events_30d.is_none());
        assert!(snapshot.records[0]
            .warnings
            .iter()
            .any(|s| s.contains("Access collection")));
    }

    #[test]
    fn invalid_optional_numeric_fields_become_unknown_not_zero() {
        let mut row = app(SP1);
        row["ActualAppUserAssignmentCount"] = json!(-1);
        row["CustomSecurityAttributeCoveragePercent"] = json!(150);
        let snapshot = normalize(&document(json!([row])), &observation()).unwrap();
        assert!(snapshot.records[0].direct_user_assignments.is_none());
        assert!(snapshot.records[0].csa_coverage_percent.is_none());
    }

    #[test]
    fn workbook_metadata_and_review_candidates_preserve_their_limited_meaning() {
        let mut input = document(json!([app(SP1), app(SP2)]));
        input["workbook_name"] = json!("landscape.xlsx");
        input["workbook_metadata"] = json!({"modified":"2026-09-24T12:00:00Z"});
        input["svr_coverage_rows"] = json!([{"ServicePrincipalId":SP1,"SvrApprovalFound":true,"SvrRequestKeys":"SVR-12; SVR-13"}]);
        let snapshot = normalize(&input, &observation()).unwrap();
        assert_eq!(snapshot.metadata["workbook_name"], "landscape.xlsx");
        assert!(snapshot.metadata["source_completed_at"].is_null());
        assert_eq!(
            snapshot.records[0].source_provenance["svr_candidates"]["name_based"],
            true
        );
        assert_eq!(
            snapshot.records[0].source_provenance["svr_candidates"]["request_keys"]
                .as_array()
                .unwrap()
                .len(),
            2
        );
        assert!(snapshot.records[1]
            .source_provenance
            .get("svr_candidates")
            .is_none());
    }
}
