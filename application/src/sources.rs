//! Read-only adapters for completed collector artifacts. Only aggregate metadata leaves this module.
use anyhow::{anyhow, bail, Context, Result};
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashSet,
    fs,
    io::Read,
    path::{Component, Path, PathBuf},
};

const MAX_BYTES: u64 = 512 * 1024 * 1024;
const KINDS: [&str; 14] = [
    "enterprise",
    "users",
    "groups",
    "assignments",
    "provisioning",
    "access",
    "packages",
    "governance",
    "svr",
    "sdhc_guests",
    "sam",
    "dashboard",
    "workbook",
    "it_landscape",
];

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourceDefinition {
    pub id: String,
    pub label: String,
    pub kind: String,
    pub file: String,
    pub origin: String,
    pub freshness_hours: i64,
    #[serde(default)]
    pub sha256: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub schema_version: String,
    pub generated_at: String,
    pub sources: Vec<SourceDefinition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct SourceObservation {
    pub sha256: String,
    pub bytes: u64,
    pub file_modified_at: String,
    pub source_completed_at: Option<String>,
    pub schema_version: Option<String>,
    pub record_count: Option<i64>,
    pub collection_status: String,
    pub metrics: Value,
    pub warnings: Vec<String>,
}

fn valid_leaf(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 240
        && !name.contains(['/', '\\', ':'])
        && name.chars().all(|c| !c.is_control())
        && Path::new(name).components().count() == 1
        && matches!(
            Path::new(name).components().next(),
            Some(Component::Normal(_))
        )
}

fn safe_path(root: &Path, name: &str) -> Result<PathBuf> {
    if !valid_leaf(name) {
        bail!("Source file must be a single relative filename.");
    }
    if fs::symlink_metadata(root)
        .map_err(|_| anyhow!("The source directory is unavailable."))?
        .file_type()
        .is_symlink()
    {
        bail!("The source directory must not be a symbolic link.");
    }
    let root = root
        .canonicalize()
        .map_err(|_| anyhow!("The source directory is unavailable."))?;
    let path = root.join(name);
    let meta = fs::symlink_metadata(&path)
        .map_err(|_| anyhow!("The configured source file is unavailable."))?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        bail!("Source files must be regular files, without symbolic links.");
    }
    let resolved = path
        .canonicalize()
        .map_err(|_| anyhow!("The source file cannot be resolved."))?;
    if resolved.parent() != Some(root.as_path()) {
        bail!("The source file is outside the source directory.");
    }
    Ok(resolved)
}

fn read_stable(root: &Path, name: &str, limit: u64) -> Result<(Vec<u8>, fs::Metadata)> {
    let path = safe_path(root, name)?;
    let file = fs::File::open(&path).map_err(|_| anyhow!("The source file cannot be read."))?;
    let before = file
        .metadata()
        .map_err(|_| anyhow!("Source metadata is unavailable."))?;
    if before.len() > limit {
        bail!("The source file exceeds the size limit.");
    }
    let mut bytes = Vec::with_capacity(before.len() as usize);
    file.take(limit + 1)
        .read_to_end(&mut bytes)
        .map_err(|_| anyhow!("The source file could not be read completely."))?;
    let after = fs::metadata(&path).map_err(|_| {
        anyhow!("The source changed while being read; retry after collection finishes.")
    })?;
    if bytes.len() as u64 > limit
        || before.len() != bytes.len() as u64
        || before.len() != after.len()
        || before.modified().ok() != after.modified().ok()
    {
        bail!("The source changed while being read; retry after collection finishes.");
    }
    // Recheck the directory entry after reading in case a publisher replaced it with a link.
    safe_path(root, name)?;
    Ok((bytes, after))
}

pub(crate) fn validate_definition(source: &SourceDefinition) -> Result<()> {
    if !KINDS.contains(&source.kind.as_str()) || source.id != source.kind {
        bail!("The source identifier or kind is unsupported.");
    }
    if !valid_leaf(&source.file) {
        bail!("Source file must be a single relative filename.");
    }
    if !(1..=8760).contains(&source.freshness_hours) {
        bail!("Source freshness must be between 1 and 8760 hours.");
    }
    if source.label.trim().is_empty() || source.label.len() > 160 || source.origin.len() > 240 {
        bail!("The source label or origin is invalid.");
    }
    if source
        .sha256
        .as_ref()
        .is_some_and(|hash| hash.len() != 64 || !hash.bytes().all(|c| c.is_ascii_hexdigit()))
    {
        bail!("The expected source fingerprint is invalid.");
    }
    Ok(())
}

pub fn read_manifest(root: &Path) -> Result<Manifest> {
    let (bytes, _) = read_stable(root, "connections.json", 1024 * 1024)?;
    let manifest: Manifest = serde_json::from_slice(
        bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes),
    )
    .map_err(|_| anyhow!("The source manifest is not valid JSON for the supported schema."))?;
    if manifest.schema_version != "1.0" {
        bail!("The source manifest schema is unsupported.");
    }
    if manifest.sources.len() > 20 {
        bail!("The source manifest contains too many connections.");
    }
    if DateTime::parse_from_rfc3339(&manifest.generated_at).is_err() {
        bail!("The source manifest generated timestamp is invalid.");
    }
    let mut ids = HashSet::new();
    for source in &manifest.sources {
        validate_definition(source)?;
        if !ids.insert(&source.id) {
            bail!("The source manifest contains duplicate identifiers.");
        }
        // Missing artifacts are reported per source by observe(), so a single outage does not hide the inventory.
        if root.join(&source.file).exists() {
            safe_path(root, &source.file)?;
        }
    }
    Ok(manifest)
}

/// Explicitly reviewed portal definitions override staged defaults without rewriting files.
pub async fn registry(pool: &sqlx::PgPool, root: &Path) -> Result<Manifest> {
    let definitions: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT definition FROM platform_source_definitions WHERE workspace=$1 ORDER BY source_id",
    ))
    .bind(crate::ingestion_setup::workspace())
    .fetch_all(pool)
    .await?;
    let mut manifest = if root.join("connections.json").exists() || definitions.is_empty() {
        read_manifest(root)?
    } else {
        Manifest {
            schema_version: "1.0".into(),
            generated_at: Utc::now().to_rfc3339(),
            sources: vec![],
        }
    };
    for value in definitions {
        let definition: SourceDefinition = serde_json::from_value(value)?;
        validate_definition(&definition)?;
        if let Some(existing) = manifest.sources.iter_mut().find(|s| s.id == definition.id) {
            *existing = definition;
        } else {
            manifest.sources.push(definition);
        }
    }
    manifest
        .sources
        .retain(|s| s.kind != "dashboard" && collector_source(&s.id));
    Ok(manifest)
}

pub fn collector_source(id: &str) -> bool {
    !["dashboard", "shadow_ai"].contains(&id)
}

pub fn observe(root: &Path, definition: &SourceDefinition) -> Result<SourceObservation> {
    Ok(read_source(root, definition)?.1)
}

pub fn read_verified_bytes(root: &Path, definition: &SourceDefinition) -> Result<Vec<u8>> {
    validate_definition(definition)?;
    let (bytes, _) = read_stable(root, &definition.file, MAX_BYTES)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    if definition
        .sha256
        .as_ref()
        .is_some_and(|expected| !expected.eq_ignore_ascii_case(&hash))
    {
        bail!("The source fingerprint does not match its manifest.");
    }
    Ok(bytes)
}

pub fn read_document(
    root: &Path,
    definition: &SourceDefinition,
) -> Result<(Value, SourceObservation)> {
    let (document, observation) = read_source(root, definition)?;
    Ok((
        document.ok_or_else(|| anyhow!("This source is not a JSON document."))?,
        observation,
    ))
}

fn read_source(
    root: &Path,
    definition: &SourceDefinition,
) -> Result<(Option<Value>, SourceObservation)> {
    validate_definition(definition)?;
    let (bytes, metadata) = read_stable(root, &definition.file, MAX_BYTES)?;
    let sha256 = format!("{:x}", Sha256::digest(&bytes));
    if definition
        .sha256
        .as_ref()
        .is_some_and(|expected| !expected.eq_ignore_ascii_case(&sha256))
    {
        bail!("The source fingerprint does not match its manifest. Refresh the published source bundle and retry.");
    }
    let file_modified_at = DateTime::<Utc>::from(
        metadata
            .modified()
            .context("Source modification time is unavailable.")?,
    )
    .to_rfc3339();
    if definition.kind == "workbook" {
        return Ok((
            None,
            SourceObservation {
                sha256: sha256.clone(),
                bytes: metadata.len(),
                file_modified_at,
                source_completed_at: None,
                schema_version: None,
                record_count: None,
                collection_status: "NotApplicable".into(),
                metrics: json!({"workbook_bytes": metadata.len(), "workbook_sha256": sha256}),
                warnings: vec![],
            },
        ));
    }
    let data: Value =
        serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(&bytes))
            .map_err(|_| anyhow!("The source artifact is not valid JSON."))?;
    let mut observation = summarize(&definition.kind, &data)?;
    observation.sha256 = sha256;
    observation.bytes = metadata.len();
    observation.file_modified_at = file_modified_at;
    Ok((Some(data), observation))
}

fn array<'a>(data: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    let rows = data
        .get(key)
        .and_then(Value::as_array)
        .ok_or_else(|| anyhow!("The source artifact is missing its expected record collection."))?;
    if rows.iter().any(|r| !r.is_object()) {
        bail!("The source record collection contains an invalid row shape.");
    }
    Ok(rows)
}

fn number(value: &Value) -> Option<i64> {
    value.as_i64().filter(|n| *n >= 0).or_else(|| {
        value
            .as_f64()
            .filter(|n| n.is_finite() && *n >= 0.0 && *n < i64::MAX as f64 && n.fract() == 0.0)
            .map(|n| n as i64)
    })
}
fn count(data: &Value, key: &str) -> Option<i64> {
    data.get(key).and_then(number)
}
fn metric(metrics: &mut Map<String, Value>, key: &str, value: i64) {
    metrics.insert(key.into(), json!(value));
}
fn optional_metric(metrics: &mut Map<String, Value>, key: &str, value: Option<i64>) {
    metrics.insert(key.into(), value.map_or(Value::Null, |v| json!(v)));
}
fn present(value: Option<&Value>) -> bool {
    value.is_some_and(|v| !v.is_null() && v.as_str().is_none_or(|s| !s.trim().is_empty()))
}
fn distinct(rows: &[Value], key: &str) -> i64 {
    rows.iter()
        .filter_map(|r| r.get(key).and_then(Value::as_str))
        .filter(|s| !s.is_empty())
        .collect::<HashSet<_>>()
        .len() as i64
}

fn completed(data: &Value, pointers: &[&str], warnings: &mut Vec<String>) -> Option<String> {
    for pointer in pointers {
        if let Some(value) = data.pointer(pointer).and_then(Value::as_str) {
            if let Ok(date) = DateTime::parse_from_rfc3339(value) {
                return Some(date.with_timezone(&Utc).to_rfc3339());
            }
            warnings.push("A source completion timestamp is invalid; freshness is unknown for that timestamp.".into());
        }
    }
    None
}

fn mismatch(data: &Value, declared_key: &str, actual: i64, warnings: &mut Vec<String>) -> bool {
    if let Some(declared) = count(data, declared_key) {
        if declared != actual {
            warnings.push(format!("Declared {declared_key} is {declared}, but the completed artifact contains {actual} records."));
            return true;
        }
    } else if data.get(declared_key).is_some_and(|v| !v.is_null()) {
        warnings.push(format!(
            "Declared {declared_key} is not a valid nonnegative count."
        ));
        return true;
    }
    false
}

fn summarize(kind: &str, data: &Value) -> Result<SourceObservation> {
    if !data.is_object() {
        bail!("The source artifact must contain a JSON object.");
    }
    let (collection, declared, dates): (&str, Option<&str>, &[&str]) = match kind {
        "enterprise" => ("Resources", Some("ResourceCount"), &["/ExportedUtc"]),
        "users" => (
            "Users",
            Some("RecordCount"),
            &["/LastCompletedUtc", "/ExportedUtc"],
        ),
        "groups" => (
            "Resources",
            Some("ResourceCount"),
            &["/LastCompletedUtc", "/ExportedUtc"],
        ),
        "assignments" => (
            "Records",
            Some("RecordCount"),
            &["/LastCompletedUtc", "/ExportedUtc"],
        ),
        // The root ExportedUtc is copied from the base application snapshot, not provisioning completion.
        "provisioning" => (
            "Resources",
            Some("ResourceCount"),
            &[
                "/ProvisioningEngine/EnrichedUtc",
                "/ProvisioningEngine/Discovery/CompletedUtc",
            ],
        ),
        "access" => (
            "Records",
            Some("EnterpriseApplicationCount"),
            &["/LastSuccessfulV1CollectionUtc", "/ExportedUtc"],
        ),
        "packages" => (
            "Packages",
            Some("PackageCount"),
            &["/CompletedUtc", "/ExportedUtc"],
        ),
        "governance" => (
            "Resources",
            Some("ResourceCount"),
            &["/GovernanceCompletedUtc"],
        ),
        "svr" | "sdhc_guests" => (
            "Records",
            Some("RecordCount"),
            &["/CompletedUtc", "/ExportedUtc"],
        ),
        "sam" => (
            "SoftwareAssets",
            Some("RecordCount"),
            &["/CompletedUtc", "/ExportedUtc"],
        ),
        "dashboard" => ("Rows", None, &["/GeneratedUtc"]),
        "it_landscape" => ("catalog_rows", None, &["/source_completed_at"]),
        _ => bail!("The source kind is unsupported."),
    };
    let rows = array(data, collection)?;
    let actual = rows.len() as i64;
    let mut warnings = Vec::new();
    let mut partial = declared.is_some_and(|key| mismatch(data, key, actual, &mut warnings));
    let source_completed_at = completed(data, dates, &mut warnings);
    let mut metrics = Map::new();
    metric(&mut metrics, "actual_records", actual);
    optional_metric(
        &mut metrics,
        "declared_records",
        declared.and_then(|key| count(data, key)),
    );
    // A source without a failure ledger has an unknown failure count, not a known zero.
    let mut failed: Option<i64> = None;
    match kind {
        "enterprise" => {
            metric(&mut metrics, "application_count", actual);
            metric(&mut metrics, "distinct_app_ids", distinct(rows, "AppId"));
            metric(
                &mut metrics,
                "managed_identity_count",
                rows.iter()
                    .filter(|r| r["ServicePrincipalType"] == "ManagedIdentity")
                    .count() as i64,
            );
            metric(
                &mut metrics,
                "applications_with_owner_evidence",
                rows.iter()
                    .filter(|r| count(r, "OwnerCount").unwrap_or(0) > 0)
                    .count() as i64,
            );
            warnings.push("Enterprise applications are service principals, not purchased software products. Owner evidence is not an ownership attestation.".into());
        }
        "users" => {
            metric(&mut metrics, "user_count", actual);
            metric(&mut metrics, "distinct_user_ids", distinct(rows, "Id"));
            optional_metric(
                &mut metrics,
                "attribute_columns",
                data["AttributeColumns"].as_array().map(|a| a.len() as i64),
            );
            failed = count(data, "LookupFailureCount");
            if data.get("LookupFailureCount").is_some_and(|v| !v.is_null()) && failed.is_none() {
                bail!("The source failure count has an invalid shape.");
            }
            warnings.push("Directory user counts reflect the configured collection scope and may exclude disabled users.".into());
        }
        "groups" | "governance" => {
            let members = rows
                .iter()
                .map(|r| array(r, "Members").map(|a| a.len() as i64))
                .collect::<Result<Vec<_>>>()?
                .iter()
                .sum();
            metric(
                &mut metrics,
                if kind == "groups" {
                    "group_count"
                } else {
                    "resource_count"
                },
                actual,
            );
            metric(&mut metrics, "member_rows", members);
            partial |= mismatch(data, "TotalMembers", members, &mut warnings);
            let observed_failures = rows
                .iter()
                .filter(|r| {
                    r["MemberFetchNote"].as_str().is_some_and(|s| {
                        let s = s.to_ascii_lowercase();
                        s.contains("error") || s.contains("fail")
                    })
                })
                .count() as i64;
            if observed_failures > 0 {
                failed = Some(observed_failures);
            }
            if kind == "governance" {
                optional_metric(
                    &mut metrics,
                    "governed_member_rows",
                    count(data, "TotalGoverned"),
                );
                optional_metric(
                    &mut metrics,
                    "ungoverned_member_rows",
                    count(data, "TotalUngoverned"),
                );
                if let (Some(governed), Some(ungoverned)) =
                    (count(data, "TotalGoverned"), count(data, "TotalUngoverned"))
                {
                    if governed.checked_add(ungoverned) != Some(members) {
                        partial = true;
                        warnings.push("Governed and ungoverned member totals do not reconcile to membership rows.".into());
                    }
                }
            }
            warnings.push("Membership rows can repeat the same person across groups or resources; they are not distinct people.".into());
        }
        "assignments" => {
            metric(&mut metrics, "assignment_count", actual);
            metric(
                &mut metrics,
                "group_assignment_count",
                rows.iter()
                    .filter(|r| r["PrincipalType"] == "Group")
                    .count() as i64,
            );
            metric(
                &mut metrics,
                "direct_user_assignment_count",
                rows.iter().filter(|r| r["PrincipalType"] == "User").count() as i64,
            );
            metric(
                &mut metrics,
                "distinct_service_principals",
                distinct(rows, "ServicePrincipalId"),
            );
            optional_metric(
                &mut metrics,
                "queried_applications",
                count(data, "ApplicationCount"),
            );
            optional_metric(
                &mut metrics,
                "successful_queries",
                count(data, "SuccessfulApplicationQueryCount"),
            );
            failed = count(data, "FailedApplicationQueryCount");
            if data
                .get("FailedApplicationQueryCount")
                .is_some_and(|v| !v.is_null())
                && failed.is_none()
            {
                bail!("The source failure count has an invalid shape.");
            }
            warnings.push("Assignment rows are access relationships, not unique users or licenses. Missing rows do not prove a failed lookup.".into());
        }
        "provisioning" => {
            if rows.iter().any(|r| !r["Provisioning"].is_object()) {
                bail!("The provisioning artifact is missing expected per-application collection metadata.");
            }
            let jobs = rows
                .iter()
                .map(|r| array(&r["Provisioning"], "Jobs").map(|a| a.len() as i64))
                .collect::<Result<Vec<_>>>()?
                .iter()
                .sum();
            metric(&mut metrics, "application_count", actual);
            metric(&mut metrics, "provisioning_jobs", jobs);
            metric(
                &mut metrics,
                "applications_with_jobs",
                rows.iter()
                    .filter(|r| {
                        r["Provisioning"]["Jobs"]
                            .as_array()
                            .is_some_and(|a| !a.is_empty())
                    })
                    .count() as i64,
            );
            let observed_failures = rows
                .iter()
                .filter(|r| present(r["Provisioning"].get("LookupError")))
                .count() as i64;
            if observed_failures > 0
                || rows
                    .iter()
                    .all(|r| r["Provisioning"].get("LookupError").is_some())
            {
                failed = Some(observed_failures);
            }
            warnings.push("Provisioning jobs indicate configured automation; they do not independently prove successful provisioning or SCIM support.".into());
        }
        "access" => {
            metric(&mut metrics, "application_count", actual);
            optional_metric(
                &mut metrics,
                "sign_in_events_30d",
                count(data, "ThirtyDayInteractiveSignInEventCount"),
            );
            let complete_event_counts =
                data["ThirtyDaySignInCountStatus"]
                    .as_str()
                    .is_some_and(|s| {
                        matches!(s.to_ascii_lowercase().as_str(), "complete" | "completed")
                    });
            let event_counts: Option<Vec<i64>> = rows
                .iter()
                .map(|r| count(r, "ThirtyDayInteractiveSignInCount"))
                .collect();
            let report_events = event_counts
                .filter(|counts| !counts.is_empty() && complete_event_counts)
                .and_then(|counts| {
                    counts
                        .into_iter()
                        .try_fold(0_i64, |total, count| total.checked_add(count))
                });
            optional_metric(
                &mut metrics,
                "report_application_sign_in_events_30d",
                report_events,
            );
            if report_events.is_none() {
                warnings.push("A complete report application event total is unavailable because the source counts or collection outcome are missing or incomplete.".into());
            }
            optional_metric(
                &mut metrics,
                "applications_with_sign_ins",
                count(
                    data,
                    "EnterpriseApplicationsWithThirtyDayInteractiveSignIns",
                ),
            );
            optional_metric(&mut metrics, "lookback_days", count(data, "LookbackDays"));
            optional_metric(
                &mut metrics,
                "retention_days",
                count(data, "CacheRetentionDays"),
            );
            optional_metric(
                &mut metrics,
                "completed_partitions",
                data["CompletedPartitions"]
                    .as_array()
                    .map(|a| a.len() as i64),
            );
            warnings.push("Sign-ins are events, not unique active users or successful usage. The overall event scope can exceed the report application scope. Configured retention is not collected coverage.".into());
        }
        "packages" => {
            metric(&mut metrics, "package_count", actual);
            for (field, key) in [
                ("AssignmentPolicies", "assignment_policy_count"),
                ("ResourceRoles", "resource_role_count"),
            ] {
                metric(
                    &mut metrics,
                    key,
                    rows.iter()
                        .map(|r| array(r, field).map(|a| a.len() as i64))
                        .collect::<Result<Vec<_>>>()?
                        .iter()
                        .sum(),
                );
            }
        }
        "sdhc_guests" => {
            metric(&mut metrics, "request_form_count", actual);
        }
        "svr" => {
            metric(&mut metrics, "request_count", actual);
            optional_metric(
                &mut metrics,
                "completed_request_count",
                count(data, "CompletedRecordCount"),
            );
            warnings.push(
                "Review request records may contain multiple reviews for the same application."
                    .into(),
            );
        }
        "sam" => {
            metric(&mut metrics, "asset_count", actual);
            for (field, key) in [
                ("SoftwareProducts", "product_count"),
                ("Contracts", "contract_count"),
                ("ContractVersions", "contract_version_count"),
                ("BusinessUnits", "business_unit_count"),
                ("People", "person_count"),
                ("AssetOwners", "owner_assignment_count"),
                ("SvrRequestLinks", "candidate_review_link_count"),
            ] {
                optional_metric(
                    &mut metrics,
                    key,
                    data[field].as_array().map(|a| a.len() as i64),
                );
            }
            warnings.push("SAM entities are imported evidence; provisional contracts and candidate links require business validation.".into());
        }
        "dashboard" => {
            metric(&mut metrics, "asset_count", actual);
            metric(
                &mut metrics,
                "assets_with_owner_evidence",
                rows.iter().filter(|r| present(r.get("Owner"))).count() as i64,
            );
            metric(
                &mut metrics,
                "assets_with_cost",
                rows.iter()
                    .filter(|r| r.get("AnnualCost").is_some_and(Value::is_number))
                    .count() as i64,
            );
            warnings.push("This dashboard is a generated snapshot; its refresh is separate from collector completion and portfolio import.".into());
        }
        "it_landscape" => {
            metric(&mut metrics, "application_count", actual);
            if data["schema_version"] != "1.0" {
                bail!("The IT landscape schema is unsupported.");
            }
            warnings.push("Application landscape workbook evidence is a separate snapshot from the collector exports. Workbook generation does not prove successful sign-in collection.".into());
        }
        _ => unreachable!(),
    }
    optional_metric(&mut metrics, "failed_queries", failed);
    if let Some(failed) = failed.filter(|n| *n > 0) {
        partial = true;
        warnings.push(format!("The artifact records {failed} failed lookups. Empty results must not be treated as successful reads for those lookups."));
    }
    let explicit_status = match kind {
        "access" => data["ThirtyDaySignInCountStatus"].as_str(),
        "governance" => data["GovernanceStatus"].as_str(),
        _ => data.get("CollectionStatus").and_then(Value::as_str),
    };
    let unknown_status = match explicit_status.map(str::to_ascii_lowercase).as_deref() {
        Some("complete" | "completed" | "success" | "succeeded") => false,
        Some(
            "failed" | "error" | "partial" | "incomplete" | "running" | "inprogress" | "cancelled",
        ) => {
            partial = true;
            warnings.push("The collector has not marked this data collection complete.".into());
            false
        }
        _ => {
            warnings.push("The artifact supplies no explicit collection outcome. A timestamp alone does not verify collection success.".into());
            true
        }
    };
    if source_completed_at.is_none() {
        warnings.push("No valid collector completion timestamp is available. File modification time is not a successful ingestion time.".into());
    }
    let collection_status = if partial {
        "Partial"
    } else if source_completed_at.is_none() || unknown_status {
        "Unknown"
    } else {
        "Complete"
    };
    Ok(SourceObservation {
        sha256: String::new(),
        bytes: 0,
        file_modified_at: String::new(),
        source_completed_at,
        schema_version: data
            .get("SchemaVersion")
            .or_else(|| data.get("CollectionSchemaVersion"))
            .and_then(Value::as_str)
            .map(str::to_owned),
        record_count: Some(actual),
        collection_status: collection_status.into(),
        metrics: Value::Object(metrics),
        warnings,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Fixture(PathBuf);
    impl Fixture {
        fn new() -> Self {
            let path =
                std::env::temp_dir().join(format!("sam-source-test-{}", uuid::Uuid::new_v4()));
            fs::create_dir(&path).unwrap();
            Self(path)
        }
        fn source(&self) -> SourceDefinition {
            SourceDefinition {
                id: "users".into(),
                label: "Directory users".into(),
                kind: "users".into(),
                file: "users.json".into(),
                origin: "Collector".into(),
                freshness_hours: 24,
                sha256: None,
            }
        }
        fn manifest(&self, sources: Vec<SourceDefinition>) {
            fs::write(
                self.0.join("connections.json"),
                serde_json::to_vec(&Manifest {
                    schema_version: "1.0".into(),
                    generated_at: "2026-09-17T00:00:00Z".into(),
                    sources,
                })
                .unwrap(),
            )
            .unwrap();
        }
    }
    impl Drop for Fixture {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn duplicate_manifest_identifiers_are_rejected() {
        let fixture = Fixture::new();
        fixture.manifest(vec![fixture.source(), fixture.source()]);
        assert!(read_manifest(&fixture.0).is_err());
    }

    #[test]
    fn fingerprint_and_bom_are_checked_without_returning_records() {
        let fixture = Fixture::new();
        let bytes = b"\xef\xbb\xbf{\"Users\":[{\"Id\":\"private-user-id\",\"DisplayName\":\"Private person\"}],\"RecordCount\":1}";
        fs::write(fixture.0.join("users.json"), bytes).unwrap();
        let mut definition = fixture.source();
        definition.sha256 = Some("0".repeat(64));
        assert!(observe(&fixture.0, &definition)
            .unwrap_err()
            .to_string()
            .contains("fingerprint"));
        definition.sha256 = Some(format!("{:x}", Sha256::digest(bytes)));
        let observation = observe(&fixture.0, &definition).unwrap();
        assert_eq!(observation.record_count, Some(1));
        assert_eq!(observation.metrics["distinct_user_ids"], 1);
        let serialized = serde_json::to_string(&observation).unwrap();
        assert!(!serialized.contains("private-user-id"));
        assert!(!serialized.contains("Private person"));
    }

    #[test]
    fn workbook_is_hashed_without_fabricating_an_ingestion_time() {
        let fixture = Fixture::new();
        fs::write(fixture.0.join("workbook.xlsx"), b"binary workbook fixture").unwrap();
        let definition = SourceDefinition {
            id: "workbook".into(),
            kind: "workbook".into(),
            file: "workbook.xlsx".into(),
            ..fixture.source()
        };
        let observation = observe(&fixture.0, &definition).unwrap();
        assert_eq!(observation.collection_status, "NotApplicable");
        assert!(observation.source_completed_at.is_none());
        assert!(observation.record_count.is_none());
        assert!(!observation.file_modified_at.is_empty());
    }

    #[cfg(unix)]
    #[test]
    fn symlinks_cannot_expose_files_outside_the_bundle() {
        let fixture = Fixture::new();
        let outside = Fixture::new();
        fs::write(outside.0.join("outside.json"), b"{}").unwrap();
        std::os::unix::fs::symlink(outside.0.join("outside.json"), fixture.0.join("users.json"))
            .unwrap();
        assert!(observe(&fixture.0, &fixture.source()).is_err());
        fixture.manifest(vec![fixture.source()]);
        assert!(read_manifest(&fixture.0).is_err());
    }

    #[test]
    fn source_paths_cannot_escape_the_read_only_directory() {
        for path in [
            "",
            ".",
            "..",
            "../users.json",
            "..\\users.json",
            "/etc/passwd",
            "C:\\users.json",
            "users.json:secret",
            "a/b.json",
        ] {
            assert!(!valid_leaf(path), "accepted {path}");
        }
        assert!(valid_leaf("enterprise.json"));
    }

    #[test]
    fn malformed_collection_does_not_become_an_empty_success() {
        assert!(summarize(
            "users",
            &json!({"Users": {}, "LastCompletedUtc":"2026-09-17T00:00:00Z"})
        )
        .is_err());
        assert!(summarize("users", &json!({"Users": [null]})).is_err());
        assert!(summarize("enterprise", &json!([])).is_err());
    }

    #[test]
    fn failures_are_separate_from_successful_zero_records() {
        let mut source = json!({"Records": [], "RecordCount": 0, "LastCompletedUtc":"2026-09-17T00:00:00Z", "FailedApplicationQueryCount": 0, "CollectionStatus":"Complete"});
        assert_eq!(
            summarize("assignments", &source).unwrap().collection_status,
            "Complete"
        );
        source["FailedApplicationQueryCount"] = json!(3);
        let observation = summarize("assignments", &source).unwrap();
        assert_eq!(observation.collection_status, "Partial");
        assert_eq!(observation.record_count, Some(0));
        assert_eq!(observation.metrics["failed_queries"], 3);
    }

    #[test]
    fn provisioning_uses_enrichment_time_and_checks_actual_records() {
        let source = json!({"Resources":[{"Provisioning":{"Jobs":[],"LookupError":"failed request with private details"}}], "ResourceCount":0,
            "ExportedUtc":"2026-01-01T00:00:00Z", "ProvisioningEngine":{"EnrichedUtc":"2026-09-17T06:54:42Z"}});
        let observation = summarize("provisioning", &source).unwrap();
        assert_eq!(
            observation.source_completed_at.as_deref(),
            Some("2026-09-17T06:54:42+00:00")
        );
        assert_eq!(observation.collection_status, "Partial");
        assert_eq!(observation.metrics["actual_records"], 1);
        assert_eq!(observation.metrics["declared_records"], 0);
        assert!(!serde_json::to_string(&observation)
            .unwrap()
            .contains("private details"));
    }

    #[test]
    fn missing_provisioning_completion_does_not_fall_back_to_base_timestamp() {
        let source = json!({"Resources":[],"ExportedUtc":"2026-01-01T00:00:00Z"});
        let observation = summarize("provisioning", &source).unwrap();
        assert!(observation.source_completed_at.is_none());
        assert_eq!(observation.collection_status, "Unknown");
    }

    #[test]
    fn expected_group_scope_note_is_not_a_failure() {
        let source = json!({"Resources":[{"Members":[],"MemberFetchNote":"Governance is not evaluated by this group/member export."}], "LastCompletedUtc":"2026-09-17T00:00:00Z"});
        let observation = summarize("groups", &source).unwrap();
        assert_eq!(observation.collection_status, "Unknown");
        assert_eq!(observation.metrics["failed_queries"], Value::Null);
    }

    #[test]
    fn access_preserves_different_event_denominators() {
        let source = json!({"Records":[{"ThirtyDayInteractiveSignInCount":4}], "ThirtyDayInteractiveSignInEventCount":10,
            "LastSuccessfulV1CollectionUtc":"2026-09-17T00:00:00Z", "ThirtyDaySignInCountStatus":"Complete"});
        let observation = summarize("access", &source).unwrap();
        assert_eq!(observation.metrics["sign_in_events_30d"], 10);
        assert_eq!(
            observation.metrics["report_application_sign_in_events_30d"],
            4
        );
        assert_eq!(observation.collection_status, "Complete");
    }

    #[test]
    fn incomplete_access_evidence_is_unknown_instead_of_zero() {
        for source in [
            json!({"Records":[],"ThirtyDaySignInCountStatus":"Complete"}),
            json!({"Records":[{}],"ThirtyDaySignInCountStatus":"Complete"}),
            json!({"Records":[{"ThirtyDayInteractiveSignInCount":2}],"ThirtyDaySignInCountStatus":"Partial"}),
            json!({"Records":[{"ThirtyDayInteractiveSignInCount":2},{}],"ThirtyDaySignInCountStatus":"Complete"}),
        ] {
            assert!(summarize("access", &source).unwrap().metrics
                ["report_application_sign_in_events_30d"]
                .is_null());
        }
    }
}
