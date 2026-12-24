//! Local, staged imports. Worksheet keys are provenance, never authoritative identities.
use anyhow::{bail, ensure, Context, Result};
use chrono::NaiveDate;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Postgres, Row, Transaction};
use std::{
    collections::{HashMap, HashSet},
    path::Path,
};
use uuid::Uuid;

const IDENTITY_WARNING: &str = "Upstream asset IDs depend on workbook filename and row. Changed labels, moved rows, and ambiguous repeated product/BU rows require identity reconciliation before reimport. Missing rows are retained, not retired.";
const EVIDENCE_WARNING: &str = "Imported means local ingestion succeeded, not that upstream collection is complete. Dashboard v1.1 lacks per-source hashes and complete failure ledgers; counts and control labels remain unverified source evidence.";
// DSUS is the original, unprefixed workspace. Older root inventory exports used
// `Datasite` or `UnknownTenant` before the tenant code was made explicit. Those
// labels describe the same root portfolio only; target workspaces are never
// included in this alias set.
const ROOT_TENANT_ALIASES: [&str; 4] = [
    "dsus",
    "datasite",
    "unknowntenant",
    "617c6097-e5ba-42f8-b131-11b4d05a73ca",
];
const SCORE_FIELDS: [(&str, &str); 12] = [
    ("Application", "name"),
    ("BusinessUnit", "business_unit"),
    ("SAMStatus", "sam_status"),
    ("AnnualCost", "annual_cost"),
    ("Currency", "currency"),
    ("TotalUsers", "total_users"),
    ("ActiveUsers30Days", "active_users_30d"),
    ("SignIns30Days", "sign_ins_30d"),
    ("SCIM", "scim"),
    ("ProvisioningStatus", "provisioning_status"),
    ("Governed", "governed"),
    ("Owner", "score_owner"),
];

struct PreparedAsset {
    key: String,
    source: Value,
}
struct PreparedImport {
    tenant: String,
    assets: Vec<PreparedAsset>,
    metadata: Value,
    completed_at: Option<String>,
}

type ExistingAsset = (String, Value);
type ReconciliationCandidate = (String, String, Value);

fn text(v: &Value, key: &str) -> String {
    v.get(key)
        .and_then(Value::as_str)
        .unwrap_or("")
        .trim()
        .to_owned()
}

fn required_text(v: &Value, key: &str) -> Result<String> {
    let result = text(v, key);
    ensure!(!result.is_empty(), "Missing or invalid {key}");
    Ok(result)
}

fn array<'a>(v: &'a Value, key: &str) -> Result<&'a Vec<Value>> {
    v.get(key)
        .and_then(Value::as_array)
        .with_context(|| format!("Missing or invalid {key} array"))
}

fn index<'a>(v: &'a Value, collection: &str, id: &str) -> Result<HashMap<String, &'a Value>> {
    let mut result = HashMap::new();
    for row in array(v, collection)? {
        let key = required_text(row, id)?;
        ensure!(
            result.insert(key.clone(), row).is_none(),
            "Duplicate {id}: {key}"
        );
    }
    Ok(result)
}

/// The dashboard's exact 12-field rule. Zero and false are known values.
fn populated(value: &Value) -> bool {
    match value {
        Value::Null => false,
        Value::String(s) => {
            let s = s.trim().to_lowercase();
            !matches!(
                s.as_str(),
                "" | "unknown"
                    | "missing"
                    | "n/a"
                    | "na"
                    | "tbd"
                    | "not available"
                    | "unassigned"
                    | "none"
                    | "-"
            ) && !s.contains("unconfirmed")
        }
        Value::Bool(_) | Value::Number(_) => true,
        _ => false,
    }
}

fn optional_text(v: &Value, key: &str) -> Result<Value> {
    match v.get(key) {
        None | Some(Value::Null) => Ok(Value::Null),
        Some(Value::String(s)) => Ok(if populated(&json!(s)) {
            json!(s.trim())
        } else {
            Value::Null
        }),
        _ => bail!("{key} must be text or null"),
    }
}

/// Decimal strings deliberately avoid binary floating-point money arithmetic.
fn amount(v: &Value, key: &str) -> Result<Value> {
    let value = v.get(key).unwrap_or(&Value::Null);
    if value.is_null() || (value.is_string() && !populated(value)) {
        return Ok(Value::Null);
    }
    let s = match value {
        Value::String(s) => s.trim().to_owned(),
        Value::Number(n) => n.to_string(),
        _ => bail!("{key} must be a decimal number, decimal string, or null"),
    };
    let body = s.strip_prefix('-').unwrap_or(&s);
    let mut parts = body.split('.');
    let whole = parts.next().unwrap_or("");
    let fractional = parts.next();
    ensure!(
        !whole.is_empty()
            && whole.bytes().all(|c| c.is_ascii_digit())
            && fractional
                .map(|p| !p.is_empty() && p.bytes().all(|c| c.is_ascii_digit()))
                .unwrap_or(true)
            && parts.next().is_none(),
        "{key} is not a plain decimal amount"
    );
    Ok(json!(s))
}

fn date(v: &Value, key: &str) -> Result<Value> {
    let value = optional_text(v, key)?;
    if let Some(s) = value.as_str() {
        ensure!(
            s.len() == 10 && NaiveDate::parse_from_str(s, "%Y-%m-%d").is_ok(),
            "{key} must be YYYY-MM-DD"
        );
    }
    Ok(value)
}

fn count(v: &Value, key: &str) -> Result<Value> {
    let value = v.get(key).unwrap_or(&Value::Null);
    if value.is_null() || (value.is_string() && !populated(value)) {
        return Ok(Value::Null);
    }
    let n = value
        .as_u64()
        .with_context(|| format!("{key} must be a nonnegative integer or null"))?;
    Ok(json!(n))
}

fn control(v: &Value, key: &str) -> Result<Value> {
    match v.get(key) {
        Some(Value::Bool(known)) => Ok(json!(if *known { "Yes" } else { "No" })),
        Some(Value::String(s)) if s.to_lowercase().contains("unconfirmed") => Ok(json!(s.trim())),
        _ => optional_text(v, key),
    }
}

fn workbook_hash(v: &Value, key: &str) -> Result<String> {
    let hash = required_text(v, key)?;
    ensure!(
        hash.len() == 64 && hash.bytes().all(|c| c.is_ascii_hexdigit()),
        "{key} must be SHA-256 hex"
    );
    Ok(hash.to_lowercase())
}

fn score(source: &mut Value) {
    let missing: Vec<&str> = SCORE_FIELDS
        .iter()
        .filter(|(_, key)| !populated(&source[*key]))
        .map(|(label, _)| *label)
        .collect();
    source["completeness"] = json!(((12 - missing.len()) as f64 * 1000.0 / 12.0).round() / 10.0);
    source["missing_fields"] = json!(missing);
}

pub(crate) fn empty_management() -> Value {
    json!({"lifecycle":"Unknown", "business_owner":"", "technical_owner":"", "purpose":"",
        "criticality":"Unknown", "renewal_date":"", "notice_date":"", "next_review_date":"",
        "owner_attestation":"Unverified", "mapping_status":"Unreviewed", "service_principal_ids":[],
        "decision_reason":"", "evidence_ref":""})
}

fn normalize(fields: &Value, record: &Value, asset: &Value, tenant: &str) -> Result<Value> {
    ensure!(fields.is_object(), "SourceFields must be an object");
    let current = amount(fields, "CurrentAnnualCost")?;
    let baseline = amount(fields, "BaselineAnnualCost")?;
    let (cost, currency, basis) = if !current.is_null() {
        (
            current,
            optional_text(fields, "CurrentCurrency")?,
            "Current",
        )
    } else if !baseline.is_null() {
        (
            baseline,
            optional_text(fields, "BaselineCurrency")?,
            "Baseline",
        )
    } else {
        (Value::Null, Value::Null, "Unknown")
    };
    let current_renewal = date(fields, "CurrentRenewalDate")?;
    let baseline_renewal = date(fields, "BaselineRenewalDate")?;
    let (renewal, renewal_basis) = if !current_renewal.is_null() {
        (current_renewal, "Current")
    } else if !baseline_renewal.is_null() {
        (baseline_renewal, "Baseline")
    } else {
        (Value::Null, "Unknown")
    };
    let owner = optional_text(fields, "BusinessOwner")?;
    let owner_source = if populated(&owner) {
        "Inventory business owner"
    } else {
        "Missing"
    };
    let mut source = json!({
        "name":optional_text(fields,"VendorName")?, "business_unit":optional_text(fields,"BusinessUnit")?,
        "sam_status":optional_text(fields,"OverallStatus")?, "business_owner":owner,
        "business_owner_labels":crate::portfolio::owner_labels(owner.as_str().unwrap_or("")),
        "technical_owner_labels":crate::portfolio::owner_labels(optional_text(fields,"Admin")?.as_str().unwrap_or("")),
        "technical_owner":optional_text(fields,"Admin")?, "owner_source":owner_source,
        "score_owner":owner, "annual_cost":cost, "currency":currency, "cost_basis":basis,
        "renewal_date":renewal, "renewal_basis":renewal_basis,
        "total_users":null,"active_users_30d":null,"sign_ins_30d":null,"scim":null,
        "provisioning_status":null,"governed":null,"service_principal_ids":[],"match_status":"Unmatched",
        "source_row":record["SourceRowNumber"],"source_record_id":record["SourceRecordId"],
        "source_asset_id":asset["SoftwareAssetId"],"tenant":tenant,"source_fields":fields,
        "source_warnings":[IDENTITY_WARNING], "source_imported_at":record["ImportedUtc"],
        "business_purpose":optional_text(fields,"UsageDescription")?,
        "security_review_status":optional_text(fields,"SecurityVendorReview")?
    });
    if basis == "Baseline" {
        source["source_warnings"]
            .as_array_mut()
            .unwrap()
            .push(json!(
                "Annual cost uses baseline evidence; it is not current actual spend."
            ));
    }
    if basis == "Current" && source["currency"].is_null() {
        source["source_warnings"]
            .as_array_mut()
            .unwrap()
            .push(json!(
                "Current cost has no currency; baseline currency has not been assumed."
            ));
    }
    score(&mut source);
    Ok(source)
}

fn principal_ids(row: &Value) -> Result<Vec<String>> {
    let raw = match row.get("ServicePrincipalIds") {
        None | Some(Value::Null) => Vec::new(),
        Some(Value::String(s)) => s
            .split(';')
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned)
            .collect(),
        Some(Value::Array(items)) => items
            .iter()
            .map(|v| {
                v.as_str()
                    .map(str::trim)
                    .filter(|s| !s.is_empty())
                    .map(str::to_owned)
                    .context("ServicePrincipalIds must contain nonblank strings")
            })
            .collect::<Result<Vec<_>>>()?,
        _ => bail!("ServicePrincipalIds must be semicolon-separated text or an array"),
    };
    let mut seen = HashSet::new();
    for id in &raw {
        ensure!(
            Uuid::parse_str(id).is_ok(),
            "ServicePrincipalIds contains an invalid Entra object ID"
        );
        ensure!(
            seen.insert(id.to_lowercase()),
            "Duplicate service principal ID in dashboard row"
        );
    }
    Ok(raw)
}

fn enrich(source: &mut Value, row: &Value) -> Result<()> {
    let ids = principal_ids(row)?;
    let match_method = required_text(row, "Match")?;
    ensure!(
        matches!(
            match_method.as_str(),
            "Unmatched" | "Ambiguous name" | "Exact normalized name" | "Explicit mapping"
        ),
        "Unknown dashboard Match value"
    );
    ensure!(
        ids.is_empty() == matches!(match_method.as_str(), "Unmatched" | "Ambiguous name"),
        "Dashboard mapping evidence is inconsistent"
    );
    source["service_principal_ids"] = json!(ids);
    source["match_status"] = json!(match match_method.as_str() {
        "Exact normalized name" => "Candidate — exact normalized name",
        "Explicit mapping" => "Candidate — explicit source mapping",
        other => other,
    });
    for (input, output) in [
        ("TotalUsers", "total_users"),
        ("ActiveUsers30Days", "active_users_30d"),
        ("SignIns30Days", "sign_ins_30d"),
    ] {
        let value = count(row, input)?;
        ensure!(
            !ids.is_empty() || value.is_null(),
            "Unmatched dashboard row contains {input} evidence"
        );
        source[output] = value;
    }
    for (input, output) in [
        ("SCIM", "scim"),
        ("ProvisioningStatus", "provisioning_status"),
        ("Governed", "governed"),
    ] {
        source[output] = control(row, input)?;
    }
    let mut warnings = vec![json!(EVIDENCE_WARNING)];
    if ids.len() > 1 && !source["active_users_30d"].is_null() {
        source["active_users_30d"] = Value::Null;
        warnings.push(json!("Distinct active users across multiple application instances are unavailable without identity sets."));
    }
    if !ids.is_empty() {
        warnings.push(json!("Application metrics are app-wide candidate evidence, not BU allocations or an accepted mapping. Sign-ins are events; package coverage does not prove every user is governed."));
    }
    let owner_source = optional_text(row, "OwnerSource")?;
    let owner = optional_text(row, "Owner")?;
    if owner_source.as_str() == Some("Entra owner fallback") && populated(&owner) {
        // Preserve the historical dashboard's owner completeness field, but not as accepted business ownership.
        if !populated(&source["business_owner"]) {
            source["score_owner"] = owner.clone();
            source["owner_source"] = owner_source;
        }
        if !populated(&source["technical_owner"]) {
            source["technical_owner"] = owner;
        }
        warnings.push(json!("Entra owner fallback is technical ownership evidence; business ownership remains unverified."));
    }
    source["source_warnings"]
        .as_array_mut()
        .unwrap()
        .extend(warnings);
    score(source);
    Ok(())
}

fn prepare(sam: &Value, dashboard: Option<&Value>) -> Result<PreparedImport> {
    ensure!(
        text(sam, "ArtifactType") == "SoftwareAssetManagementInventory",
        "Unsupported SAM ArtifactType"
    );
    ensure!(
        text(sam, "SchemaVersion") == "1.0",
        "Unsupported SAM schema; expected 1.0"
    );
    let tenant = portfolio_tenant_code(&required_text(sam, "TenantCode")?);
    let workbook = workbook_hash(sam, "SourceWorkbookSha256")?;
    ensure!(
        text(sam, "SourceSheet") == "Inventory",
        "Expected SAM Inventory source sheet"
    );
    let records = index(sam, "SourceRecords", "SourceRecordId")?;
    let products = index(sam, "SoftwareProducts", "SoftwareProductId")?;
    let units = index(sam, "BusinessUnits", "BusinessUnitId")?;
    let source_assets = index(sam, "SoftwareAssets", "SoftwareAssetId")?;
    ensure!(
        !source_assets.is_empty(),
        "SAM contains no assets; empty imports are not published"
    );
    ensure!(
        sam["RecordCount"].as_u64() == Some(records.len() as u64),
        "SAM RecordCount does not match SourceRecords"
    );
    ensure!(
        source_assets.len() == records.len(),
        "SAM assets and source records must have one-to-one cardinality"
    );
    let mut row_numbers = HashMap::new();
    for (id, record) in &records {
        let row = record["SourceRowNumber"]
            .as_u64()
            .filter(|n| *n >= 3)
            .context("Invalid SourceRowNumber")?;
        ensure!(
            row_numbers.insert(row, id).is_none(),
            "Duplicate SAM source row {row}"
        );
        ensure!(
            text(record, "SourceSheet") == "Inventory",
            "Unexpected source record sheet"
        );
        if record.get("SourceFingerprint").is_some() {
            ensure!(
                workbook_hash(record, "SourceFingerprint")? == workbook,
                "Source record workbook fingerprint mismatch"
            );
        }
    }
    let mut used_records = HashSet::new();
    let mut assets = Vec::new();
    for (upstream_id, asset) in source_assets {
        let record_id = required_text(asset, "SourceRecordId")?;
        let record = records
            .get(&record_id)
            .context("Dangling asset SourceRecordId")?;
        ensure!(
            used_records.insert(record_id),
            "Several assets reference the same SourceRecordId"
        );
        let product = required_text(asset, "SoftwareProductId")?;
        let unit = required_text(asset, "BusinessUnitId")?;
        ensure!(
            products.contains_key(&product),
            "Dangling SoftwareProductId"
        );
        ensure!(units.contains_key(&unit), "Dangling BusinessUnitId");
        let source = normalize(&record["SourceFields"], record, asset, &tenant)?;
        assets.push(PreparedAsset {
            key: format!("sam:{tenant}:{upstream_id}"),
            source,
        });
    }
    assets.sort_by_key(|a| a.source["source_row"].as_u64().unwrap_or_default());
    let mut metadata = json!({"tenant":tenant,"workbook_sha256":workbook,"schema_version":sam["SchemaVersion"],
        "source_exported_at":sam["ExportedUtc"],"source_completed_at":sam["CompletedUtc"],
        "source_workbook":sam["SourceWorkbookFile"],"source_workbook_last_write_at":sam["SourceWorkbookLastWriteUtc"],
        "asset_count":assets.len(),"warnings":[IDENTITY_WARNING,EVIDENCE_WARNING],"collection_status":"Unknown"});
    if let Some(dashboard) = dashboard {
        ensure!(
            text(dashboard, "SchemaVersion") == "1.1",
            "Unsupported dashboard schema; expected 1.1"
        );
        ensure!(
            workbook_hash(dashboard, "WorkbookSha256")? == workbook,
            "Dashboard and SAM workbook hashes differ; refusing enrichment"
        );
        let mut dashboard_rows = HashMap::new();
        for row in array(dashboard, "Rows")? {
            let row_id = row["SourceRow"]
                .as_u64()
                .context("Dashboard SourceRow must be a positive integer")?;
            ensure!(
                row_numbers.contains_key(&row_id),
                "Dashboard row {row_id} has no SAM source record"
            );
            ensure!(
                dashboard_rows.insert(row_id, row).is_none(),
                "Duplicate dashboard SourceRow {row_id}"
            );
        }
        for asset in &mut assets {
            let row_id = asset.source["source_row"].as_u64().unwrap();
            if let Some(row) = dashboard_rows.get(&row_id) {
                ensure!(
                    optional_text(row, "Application")? == asset.source["name"]
                        && optional_text(row, "BusinessUnit")? == asset.source["business_unit"],
                    "Dashboard label/business unit differs at source row {row_id}"
                );
                enrich(&mut asset.source, row)
                    .with_context(|| format!("Dashboard row {row_id}"))?;
            } else {
                asset.source["source_warnings"]
                    .as_array_mut()
                    .unwrap()
                    .push(json!("No dashboard evidence for this source row."));
            }
        }
        metadata["dashboard_generated_at"] = optional_text(dashboard, "GeneratedUtc")?;
        metadata["dashboard_sources"] = dashboard["Sources"].clone();
        metadata["activity_window_start"] = dashboard["WindowStart"].clone();
        metadata["access_status"] = dashboard["AccessStatus"].clone();
    }
    let completed_value = optional_text(sam, "CompletedUtc")?;
    let completed = completed_value.as_str().map(str::to_owned);
    validate_freshness(
        completed.as_deref(),
        metadata["dashboard_generated_at"].as_str(),
        &[],
    )?;
    if completed.is_none() {
        metadata["warnings"].as_array_mut().unwrap().push(json!(
            "Source completion time is unknown; this initial import cannot establish freshness."
        ));
    }
    Ok(PreparedImport {
        tenant,
        assets,
        metadata,
        completed_at: completed,
    })
}

/// Compare source times, not filenames or the time this tool happened to import them.
fn validate_freshness(
    completed: Option<&str>,
    dashboard_generated: Option<&str>,
    previous: &[(Option<String>, Option<String>)],
) -> Result<()> {
    let parse = |value: Option<&str>| -> Result<Option<chrono::DateTime<chrono::FixedOffset>>> {
        value
            .map(|s| {
                chrono::DateTime::parse_from_rfc3339(s).context("Source timestamps must be RFC3339")
            })
            .transpose()
    };
    let incoming = parse(completed)?;
    let dashboard = parse(dashboard_generated)?;
    ensure!(
        previous.is_empty() || incoming.is_some(),
        "Source completion time is unknown; refusing to refresh an existing tenant"
    );
    for (old_completed, old_dashboard_generated) in previous {
        let old = parse(old_completed.as_deref())?;
        if let (Some(new_time), Some(old_time)) = (incoming, old) {
            ensure!(new_time >= old_time, "Source completion time is older than previously imported evidence; refusing stale refresh");
            if new_time == old_time {
                if let (Some(new_dashboard), Some(old_dashboard)) =
                    (dashboard, parse(old_dashboard_generated.as_deref())?)
                {
                    ensure!(new_dashboard >= old_dashboard, "Dashboard generation time is older than previously imported evidence; refusing stale enrichment");
                }
            }
        }
    }
    Ok(())
}

fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

fn decode(bytes: &[u8]) -> Result<Value> {
    // Windows PowerShell exports may contain a UTF-8 BOM.
    serde_json::from_slice(bytes.strip_prefix(&[0xef, 0xbb, 0xbf]).unwrap_or(bytes))
        .context("Invalid UTF-8 JSON")
}

fn identity_pair(source: &Value) -> (String, String) {
    (
        text(source, "name").to_lowercase(),
        text(source, "business_unit").to_lowercase(),
    )
}

fn root_tenant(tenant: &str) -> bool {
    ROOT_TENANT_ALIASES.contains(&tenant.trim().to_ascii_lowercase().as_str())
}

/// The original root export accidentally stored the Entra directory object ID
/// (and, later, an `UnknownTenant` placeholder) in `TenantCode`. Neither value
/// identifies a tenant workspace. Canonicalize both to the root workspace code;
/// explicitly provisioned target codes remain untouched.
fn portfolio_tenant_code(value: &str) -> String {
    let value = value.trim();
    if Uuid::parse_str(value).is_ok() || value.eq_ignore_ascii_case("UnknownTenant") {
        "DSUS".to_owned()
    } else {
        value.to_owned()
    }
}

fn source_asset_id(source: &Value) -> String {
    text(source, "source_asset_id")
}

fn tenant_label(source: &Value) -> String {
    text(source, "tenant").to_ascii_lowercase()
}

/// Prefer the record with reviewed management over a newly staged default.
/// This is only a tie-breaker after the immutable upstream asset ID has matched.
fn management_score(management: &Value) -> usize {
    let mut score = 0;
    for field in [
        "business_owner",
        "technical_owner",
        "purpose",
        "decision_reason",
        "evidence_ref",
    ] {
        if populated(&management[field]) {
            score += 1;
        }
    }
    if management["lifecycle"]
        .as_str()
        .is_some_and(|v| v != "Unknown")
    {
        score += 1;
    }
    if management["criticality"]
        .as_str()
        .is_some_and(|v| v != "Unknown")
    {
        score += 1;
    }
    if management["mapping_status"]
        .as_str()
        .is_some_and(|v| v != "Unreviewed")
    {
        score += 1;
    }
    if management["service_principal_ids"]
        .as_array()
        .is_some_and(|v| !v.is_empty())
    {
        score += 1;
    }
    score
}

/// Reconcile only historical root-workspace aliases by their immutable upstream
/// SoftwareAssetId. The caller already holds the portfolio publisher lock.
async fn reconcile_root_aliases(
    tx: &mut Transaction<'_, Postgres>,
    incoming: &[PreparedAsset],
    existing: &mut HashMap<String, ExistingAsset>,
    root_import: bool,
) -> Result<usize> {
    if !root_import {
        return Ok(0);
    }
    let mut reconciled = 0;
    let mut incoming_by_upstream: HashMap<String, &PreparedAsset> = HashMap::new();
    for asset in incoming {
        let upstream = source_asset_id(&asset.source);
        ensure!(!upstream.is_empty(), "SAM source asset identity is missing");
        ensure!(
            incoming_by_upstream
                .insert(upstream.clone(), asset)
                .is_none(),
            "Duplicate SAM source asset identity {upstream}"
        );
    }
    let mut by_upstream: HashMap<String, Vec<ReconciliationCandidate>> = HashMap::new();
    for (key, (id, source)) in existing.iter() {
        let upstream = source_asset_id(source);
        if !upstream.is_empty() {
            by_upstream.entry(upstream).or_default().push((
                key.clone(),
                id.clone(),
                source.clone(),
            ));
        }
    }
    for (upstream, asset) in &incoming_by_upstream {
        let Some(candidates) = by_upstream.get(upstream) else {
            continue;
        };
        if candidates.len() == 1 && candidates[0].0 == asset.key {
            continue;
        }
        reconciled += reconcile_candidates(tx, asset, candidates, existing).await?;
    }

    // Legacy SAM generators changed their upstream row IDs. Match those root
    // aliases only when the normalized name/business-unit identity is one row
    // in the incoming document and one row in each of two root generations.
    // Repeated product/BU rows remain intentionally unmerged for review.
    let mut incoming_pairs: HashMap<(String, String), Vec<&PreparedAsset>> = HashMap::new();
    for asset in incoming {
        incoming_pairs
            .entry(identity_pair(&asset.source))
            .or_default()
            .push(asset);
    }
    let mut existing_pairs: HashMap<(String, String), Vec<ReconciliationCandidate>> =
        HashMap::new();
    for (key, (id, source)) in existing.iter() {
        existing_pairs
            .entry(identity_pair(source))
            .or_default()
            .push((key.clone(), id.clone(), source.clone()));
    }
    for (pair, assets) in incoming_pairs {
        if assets.len() != 1 {
            continue;
        }
        let Some(candidates) = existing_pairs.get(&pair) else {
            continue;
        };
        if candidates.len() == 1 && candidates[0].0 == assets[0].key {
            continue;
        }
        let labels: HashSet<_> = candidates
            .iter()
            .map(|(_, _, source)| tenant_label(source))
            .collect();
        if candidates.len() <= 2 && labels.len() == candidates.len() {
            reconciled += reconcile_candidates(tx, assets[0], candidates, existing).await?;
        }
    }

    // The old directory GUID and the provisional UnknownTenant label are
    // provenance defects, not tenant workspaces. Canonicalize the retained
    // root records after matching so repeated product/BU rows remain visible
    // for review without continuing to surface an Entra directory ID as a
    // tenant.
    for (id, source) in existing.values_mut() {
        if text(source, "tenant") == "DSUS" {
            continue;
        }
        let before = source.clone();
        source["tenant"] = json!("DSUS");
        sqlx::query(&crate::tenants::sql(
            "UPDATE assets SET source=$1,version=assets.version+1,updated_at=now() WHERE id=$2",
        ))
        .bind(&*source)
        .bind(&*id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('asset',$1,'importer','root-tenant-canonicalized',$2,$3)",
        ))
        .bind(&*id)
        .bind(before)
        .bind(&*source)
        .execute(&mut **tx)
        .await?;
        reconciled += 1;
    }
    Ok(reconciled)
}

async fn reconcile_candidates(
    tx: &mut Transaction<'_, Postgres>,
    asset: &PreparedAsset,
    candidates: &[ReconciliationCandidate],
    existing: &mut HashMap<String, ExistingAsset>,
) -> Result<usize> {
    let candidate_ids: Vec<String> = candidates.iter().map(|(_, id, _)| id.clone()).collect();
    let rows = sqlx::query(&crate::tenants::sql(
        "SELECT id,source_key,source,management FROM assets WHERE id=ANY($1) FOR UPDATE",
    ))
    .bind(&candidate_ids)
    .fetch_all(&mut **tx)
    .await?;
    ensure!(
        rows.len() == candidate_ids.len(),
        "A root asset changed during reconciliation; retry the import"
    );
    let mut rows: Vec<(String, String, Value, Value)> = rows
        .into_iter()
        .map(|row| {
            (
                row.get("id"),
                row.get("source_key"),
                row.get("source"),
                row.get("management"),
            )
        })
        .collect();
    rows.sort_by(|a, b| {
        management_score(&b.3)
            .cmp(&management_score(&a.3))
            .then_with(|| a.1.cmp(&b.1))
    });
    let (survivor_id, survivor_key, survivor_source, _) = rows.remove(0);
    // A source-key rekey is itself a material correction: the existing hash
    // must not short-circuit the import before the canonical DSUS source is
    // written back to the survivor.
    let mut merged = usize::from(survivor_key != asset.key);
    for (loser_id, _loser_key, loser_source, _) in rows {
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM findings WHERE asset_id=$1 AND rule IN (SELECT rule FROM findings WHERE asset_id=$2)",
        ))
        .bind(&loser_id)
        .bind(&survivor_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(&crate::tenants::sql(
            "UPDATE findings SET asset_id=$1 WHERE asset_id=$2",
        ))
        .bind(&survivor_id)
        .bind(&loser_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(&crate::tenants::sql(
            "UPDATE audit SET entity_id=$1 WHERE entity_type='asset' AND entity_id=$2",
        ))
        .bind(&survivor_id)
        .bind(&loser_id)
        .execute(&mut **tx)
        .await?;
        sqlx::query(&crate::tenants::sql("DELETE FROM assets WHERE id=$1"))
            .bind(&loser_id)
            .execute(&mut **tx)
            .await?;
        sqlx::query(&crate::tenants::sql(
            "INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('asset',$1,'importer','root-alias-merged',$2,$3)",
        ))
        .bind(&survivor_id)
        .bind(&loser_source)
        .bind(&survivor_source)
        .execute(&mut **tx)
        .await?;
        merged += 1;
    }
    // The database still exposes its historical source keys until the import
    // upsert below writes the canonical DSUS source. Remove every in-memory
    // alias for the candidate IDs, rather than only those historical keys, so
    // an already-rekeyed alias cannot point to a deleted loser or make two
    // incoming records reuse one survivor ID.
    existing.retain(|_, (id, _)| !candidate_ids.contains(id));
    existing.insert(asset.key.clone(), (survivor_id, survivor_source));
    Ok(merged)
}

/// Fail closed rather than transfer curated ownership/lifecycle to another worksheet row.
fn validate_identity(
    assets: &[PreparedAsset],
    existing: &HashMap<String, ExistingAsset>,
) -> Result<()> {
    let mut old_pairs: HashMap<(String, String), Vec<&str>> = HashMap::new();
    let mut new_pairs: HashMap<(String, String), usize> = HashMap::new();
    for (key, (_, source)) in existing {
        old_pairs
            .entry(identity_pair(source))
            .or_default()
            .push(key);
    }
    for asset in assets {
        *new_pairs.entry(identity_pair(&asset.source)).or_default() += 1;
    }
    for asset in assets {
        let pair = identity_pair(&asset.source);
        if let Some((_, old)) = existing.get(&asset.key) {
            ensure!(identity_pair(old) == pair, "Source identity changed for {}; row-based IDs require reconciliation before reimport", asset.key);
            let ambiguous = old_pairs.get(&pair).map_or(0, Vec::len) > 1
                || new_pairs.get(&pair).copied().unwrap_or(0) > 1;
            ensure!(!ambiguous || old["source_fields"] == asset.source["source_fields"],
                "Repeated product/BU rows changed for {}; cannot safely distinguish row moves from edits",asset.key);
        } else {
            ensure!(!old_pairs.contains_key(&pair), "New upstream key overlaps an existing product/BU; reconcile moved or duplicated rows before reimport");
        }
    }
    Ok(())
}

fn finding_rules(source: &Value) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut findings = vec![(
        "mapping-review",
        "Review and accept the application mapping",
        "Medium",
    )];
    if !populated(&source["business_owner"]) {
        findings.push((
            "missing-business-owner",
            "Confirm an accountable business owner",
            "High",
        ));
    }
    if populated(&source["annual_cost"]) && !populated(&source["currency"]) {
        findings.push((
            "missing-currency",
            "Confirm currency for the recorded annual cost",
            "High",
        ));
    }
    if !populated(&source["active_users_30d"]) {
        findings.push((
            "activity-unavailable",
            "Distinct active-user evidence is unavailable",
            "Medium",
        ));
    }
    findings
}

async fn findings(tx: &mut Transaction<'_, Postgres>, id: &str, source: &Value) -> Result<()> {
    for (rule, title, severity) in finding_rules(source) {
        sqlx::query(&crate::tenants::sql("INSERT INTO findings(id,asset_id,rule,title,severity) VALUES($1,$2,$3,$4,$5) ON CONFLICT(asset_id,rule) DO NOTHING"))
            .bind(format!("{id}:{rule}")).bind(id).bind(rule).bind(title).bind(severity).execute(&mut **tx).await?;
    }
    // Historical findings are deliberately not auto-closed or reset by collection.
    Ok(())
}

pub async fn import(pool: &PgPool, sam: &Path, dashboard: Option<&Path>) -> Result<()> {
    import_checked(pool, sam, dashboard, None).await
}
pub async fn import_checked(
    pool: &PgPool,
    sam: &Path,
    dashboard: Option<&Path>,
    expected_baseline: Option<(&str, Uuid, &str)>,
) -> Result<()> {
    let sam_bytes = tokio::fs::read(sam)
        .await
        .context("Cannot read SAM source")?;
    let dashboard_bytes = match dashboard {
        Some(path) => Some(
            tokio::fs::read(path)
                .await
                .context("Cannot read dashboard source")?,
        ),
        None => None,
    };
    let sam_document = decode(&sam_bytes)?;
    let dashboard_document = dashboard_bytes
        .as_ref()
        .map(|bytes| decode(bytes))
        .transpose()?;
    let mut prepared = prepare(&sam_document, dashboard_document.as_ref())?;
    let sam_hash = digest(&sam_bytes);
    let dashboard_hash = dashboard_bytes.as_ref().map(|bytes| digest(bytes));
    let combined_hash = digest(
        format!(
            "sam-v1:{sam_hash}:dashboard:{}",
            dashboard_hash.as_deref().unwrap_or("none")
        )
        .as_bytes(),
    );
    prepared.metadata["sam_sha256"] = json!(sam_hash);
    prepared.metadata["dashboard_sha256"] = json!(dashboard_hash);
    prepared.metadata["dashboard_filename"] = json!(dashboard
        .and_then(Path::file_name)
        .map(|s| s.to_string_lossy().into_owned()));
    let mut tx = pool.begin().await?;
    // Serialize publishers, including demo seeding, while normal reads remain available.
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(724631908)",
    ))
    .execute(&mut *tx)
    .await?;
    if let Some((expected, assessment, _)) = expected_baseline {
        let state: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT status FROM platform_portfolio_assessments WHERE id=$1 FOR UPDATE",
        ))
        .bind(assessment)
        .fetch_optional(&mut *tx)
        .await?;
        ensure!(
            state.as_deref() == Some("Ready"),
            "Assessment is no longer ready"
        );
        sqlx::query(&crate::tenants::sql(
            "LOCK TABLE assets IN SHARE ROW EXCLUSIVE MODE",
        ))
        .execute(&mut *tx)
        .await?;
        let actual: String = sqlx::query_scalar(&crate::tenants::sql(
            crate::portfolio_intake::FINGERPRINT_SQL,
        ))
        .fetch_one(&mut *tx)
        .await?;
        ensure!(
            actual == expected,
            "Portfolio baseline changed since assessment"
        );
    }
    ensure!(!sqlx::query_scalar::<_,bool>(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM snapshots WHERE kind='Demo')")).fetch_one(&mut *tx).await?,
        "Real imports require a database without demo data; use a separate database to avoid mixed fictional and operational reporting");
    let existing_snapshot: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT id FROM snapshots WHERE sha256=$1",
    ))
    .bind(&combined_hash)
    .fetch_optional(&mut *tx)
    .await?;
    let prior_snapshots = sqlx::query(&crate::tenants::sql("SELECT completed_at,metadata->>'dashboard_generated_at' AS dashboard_generated_at FROM snapshots WHERE kind='SAM' AND metadata->>'tenant'=$1"))
        .bind(&prepared.tenant).fetch_all(&mut *tx).await?;
    let mut prior_times = Vec::new();
    for snapshot in prior_snapshots {
        prior_times.push((
            snapshot.try_get::<Option<String>, _>("completed_at")?,
            snapshot.try_get::<Option<String>, _>("dashboard_generated_at")?,
        ));
    }
    validate_freshness(
        prepared.completed_at.as_deref(),
        prepared.metadata["dashboard_generated_at"].as_str(),
        &prior_times,
    )?;
    let root_import = root_tenant(&prepared.tenant);
    let tenant_scope = if root_import {
        ROOT_TENANT_ALIASES
            .iter()
            .map(|value| value.to_string())
            .collect()
    } else {
        vec![prepared.tenant.to_ascii_lowercase()]
    };
    let rows = sqlx::query(&crate::tenants::sql(
        "SELECT id,source_key,source FROM assets WHERE lower(coalesce(source->>'tenant',''))=ANY($1) FOR UPDATE",
    ))
    .bind(&tenant_scope)
    .fetch_all(&mut *tx)
    .await?;
    let mut existing = HashMap::new();
    for row in rows {
        existing.insert(
            row.try_get::<String, _>("source_key")?,
            (
                row.try_get::<String, _>("id")?,
                row.try_get::<Value, _>("source")?,
            ),
        );
    }
    let reconciled =
        reconcile_root_aliases(&mut tx, &prepared.assets, &mut existing, root_import).await?;
    validate_identity(&prepared.assets, &existing)?;
    if existing_snapshot.is_some() && reconciled == 0 {
        if let Some((_, id, actor)) = expected_baseline {
            crate::portfolio_intake::finish_publish(&mut tx, id, actor).await?;
        }
        tx.commit().await?;
        println!("Import already published; source hashes unchanged.");
        return Ok(());
    }
    let incoming_keys: HashSet<&str> = prepared
        .assets
        .iter()
        .map(|asset| asset.key.as_str())
        .collect();
    prepared.metadata["retained_absent_asset_count"] = json!(existing
        .keys()
        .filter(|key| !incoming_keys.contains(key.as_str()))
        .count());
    let snapshot_id = match existing_snapshot {
        Some(id) => id,
        None => {
            let id = Uuid::new_v4().to_string();
            sqlx::query(&crate::tenants::sql("INSERT INTO snapshots(id,kind,filename,sha256,completed_at,status,metadata,imported_at) VALUES($1,'SAM',$2,$3,$4,'Imported',$5,clock_timestamp())"))
                .bind(&id).bind(sam.file_name().unwrap_or_default().to_string_lossy().as_ref()).bind(&combined_hash)
                .bind(&prepared.completed_at).bind(&prepared.metadata).execute(&mut *tx).await?;
            id
        }
    };
    for asset in &prepared.assets {
        let (id, before) = match existing.get(&asset.key) {
            Some((id, source)) => {
                // A canonical tenant correction changes source_key. Update the
                // stable asset record by ID; an INSERT with the reused ID can
                // only arbitrate source_key and would violate assets_pkey.
                sqlx::query(&crate::tenants::sql(
                    "UPDATE assets SET source_key=$2,source=$3,snapshot_id=$4,version=assets.version+1,updated_at=now() WHERE id=$1",
                ))
                .bind(id)
                .bind(&asset.key)
                .bind(&asset.source)
                .bind(&snapshot_id)
                .execute(&mut *tx)
                .await?;
                (id.clone(), Some(source.clone()))
            }
            None => {
                let id = Uuid::new_v4().to_string();
                sqlx::query(&crate::tenants::sql(
                    "INSERT INTO assets(id,source_key,source,management,snapshot_id) VALUES($1,$2,$3,$4,$5)",
                ))
                .bind(&id)
                .bind(&asset.key)
                .bind(&asset.source)
                .bind(empty_management())
                .bind(&snapshot_id)
                .execute(&mut *tx)
                .await?;
                (id, None)
            }
        };
        findings(&mut tx, &id, &asset.source).await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('asset',$1,'importer',$2,$3,$4)"))
            .bind(&id).bind(if before.is_some() { "source-refreshed" } else { "source-imported" })
            .bind(before).bind(&asset.source).execute(&mut *tx).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('snapshot',$1,'importer','published',$2)"))
        .bind(&snapshot_id).bind(&prepared.metadata).execute(&mut *tx).await?;
    if let Some((_, id, actor)) = expected_baseline {
        crate::portfolio_intake::finish_publish(&mut tx, id, actor).await?;
    }
    tx.commit().await?;
    if reconciled > 0 {
        println!("Reconciled {reconciled} historical root portfolio duplicates.");
    }
    println!("Imported {} assets atomically. Snapshot {snapshot_id}. Source collection status remains Unknown.",prepared.assets.len());
    Ok(())
}

pub async fn demo(pool: &PgPool) -> Result<()> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(724631908)",
    ))
    .execute(&mut *tx)
    .await?;
    ensure!(
        !sqlx::query_scalar::<_, bool>(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM assets)"))
            .fetch_one(&mut *tx)
            .await?,
        "Demo requires an empty database; it never changes imported or existing demo records"
    );
    let snapshot_id = Uuid::new_v4().to_string();
    let metadata = json!({"fictional":true,"asset_count":8,"warnings":["Entirely fictional demonstration data. Never use for business decisions."],"collection_status":"NotApplicable"});
    sqlx::query(&crate::tenants::sql("INSERT INTO snapshots(id,kind,filename,sha256,status,metadata,imported_at) VALUES($1,'Demo','fictional-demo-v1',$2,'Imported',$3,clock_timestamp())"))
        .bind(&snapshot_id).bind(digest(b"software-asset-manager-fictional-demo-v1")).bind(&metadata).execute(&mut *tx).await?;
    let names = [
        "Aurora Collaboration",
        "Cedar Analytics",
        "Orchid Design",
        "Nimbus Support",
        "Harbor Finance",
        "Juniper Planning",
        "Maple Archive",
        "Willow Research",
    ];
    let units = [
        "Operations",
        "Engineering",
        "Marketing",
        "Customer Success",
        "Finance",
        "Operations",
        "Legal",
        "Research",
    ];
    let lifecycles = [
        "Active", "Active", "Proposed", "Active", "Active", "Retiring", "Retired", "Unknown",
    ];
    let today = chrono::Utc::now().date_naive();
    for i in 0..names.len() {
        let fields = json!({"VendorName":names[i],"BusinessUnit":units[i],"OverallStatus":if i%2==0 {"In Progress"} else {"Complete"},
            "BusinessOwner":if i==2 || i==7 {Value::Null} else {json!(format!("Fictional owner {}",i+1))},
            "CurrentAnnualCost":if i==7 {Value::Null} else {json!((i+1)*12000)},
            "CurrentCurrency":if i==3 {Value::Null} else {json!(if i==4 {"EUR"} else {"USD"})},
            "CurrentRenewalDate":(today+chrono::Duration::days(20+i as i64*24)).to_string(),"UsageDescription":"Fictional demonstration asset"});
        let record = json!({"SourceRowNumber":i+3,"SourceRecordId":format!("fictional-row-{i}")});
        let asset = json!({"SoftwareAssetId":format!("fictional-asset-{i}")});
        let mut source = normalize(&fields, &record, &asset, "fictional-demo")?;
        source["source_warnings"] = json!(["Fictional demo data only."]);
        if i % 2 == 0 {
            source["total_users"] = json!(if i == 6 { 0 } else { 40 + i * 10 });
            source["sign_ins_30d"] = json!(if i == 6 { 0 } else { 200 + i * 40 });
            source["scim"] = json!("Yes (SCIM template)");
            source["governed"] = json!("Yes — package coverage");
            source["provisioning_status"] = json!("Enabled");
            source["service_principal_ids"] = json!([Uuid::new_v4().to_string()]);
            source["match_status"] = json!("Candidate — explicit source mapping");
        }
        score(&mut source);
        let mut management = empty_management();
        management["lifecycle"] = json!(lifecycles[i]);
        management["purpose"] = json!("Fictional example for evaluating management workflows");
        management["criticality"] = json!(if i == 4 { "High" } else { "Medium" });
        management["next_review_date"] =
            json!((today + chrono::Duration::days(7 + i as i64 * 4)).to_string());
        if lifecycles[i] == "Retired" {
            management["business_owner"] = source["business_owner"].clone();
            management["owner_attestation"] = json!("Accepted");
            management["mapping_status"] = json!("Accepted");
            management["service_principal_ids"] = source["service_principal_ids"].clone();
            management["decision_reason"] =
                json!("Fictional retirement accepted for this demo scenario");
            management["evidence_ref"] = json!("demo:fictional-retirement-example");
        }
        let id = Uuid::new_v4().to_string();
        sqlx::query(&crate::tenants::sql("INSERT INTO assets(id,source_key,source,management,snapshot_id) VALUES($1,$2,$3,$4,$5)"))
            .bind(&id).bind(format!("demo:{i}")).bind(&source).bind(&management).bind(&snapshot_id).execute(&mut *tx).await?;
        findings(&mut tx, &id, &source).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,after_data) VALUES('snapshot',$1,'demo-seeder','published',$2)"))
        .bind(&snapshot_id).bind(&metadata).execute(&mut *tx).await?;
    tx.commit().await?;
    println!("Created 8 explicitly fictional demo assets.");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn sam() -> Value {
        json!({"ArtifactType":"SoftwareAssetManagementInventory","SchemaVersion":"1.0","TenantCode":"test-tenant",
            "SourceWorkbookSha256":"a".repeat(64),"SourceSheet":"Inventory","RecordCount":1,
            "SourceRecords":[{"SourceRecordId":"row-3","SourceSheet":"Inventory","SourceRowNumber":3,
                "SourceFields":{"VendorName":"Test Product","BusinessUnit":"Finance","BusinessOwner":"TBD","OverallStatus":"Complete",
                    "CurrentAnnualCost":null,"BaselineAnnualCost":"0.00","BaselineCurrency":"USD","BaselineRenewalDate":"2027-01-01",
                    "SecurityVendorReview":"Active"}}],
            "SoftwareProducts":[{"SoftwareProductId":"product"}],"BusinessUnits":[{"BusinessUnitId":"unit"}],
            "SoftwareAssets":[{"SoftwareAssetId":"asset-3","SourceRecordId":"row-3","SoftwareProductId":"product","BusinessUnitId":"unit","AssetStatus":"Active"}],
            "ContractVersions":[]})
    }
    fn dashboard() -> Value {
        json!({"SchemaVersion":"1.1","WorkbookSha256":"A".repeat(64),"Rows":[{"SourceRow":3,"Application":"Test Product","BusinessUnit":"Finance",
            "Match":"Exact normalized name","ServicePrincipalIds":"00000000-0000-4000-8000-000000000001",
            "TotalUsers":0,"ActiveUsers30Days":null,"SignIns30Days":0,"SCIM":"Provisioning configured; protocol unconfirmed",
            "ProvisioningStatus":"Enabled","Governed":false,"Owner":"Technical Example","OwnerSource":"Entra owner fallback"}]})
    }
    #[test]
    fn imported_owner_lists_preserve_raw_inventory_cells() {
        let mut data = sam();
        data["SourceRecords"][0]["SourceFields"]["BusinessOwner"] =
            json!("Venkata Vadapalli \nJames Clysdale; Doe, Jane");
        data["SourceRecords"][0]["SourceFields"]["Admin"] = json!("Technical Person; CC-100");
        let prepared = prepare(&data, None).unwrap();
        let source = &prepared.assets[0].source;
        assert_eq!(
            source["business_owner_labels"],
            json!(["Venkata Vadapalli", "James Clysdale", "Doe, Jane"])
        );
        assert_eq!(
            source["technical_owner_labels"],
            json!(["Technical Person", "CC-100"])
        );
        assert_eq!(
            source["source_fields"]["BusinessOwner"],
            data["SourceRecords"][0]["SourceFields"]["BusinessOwner"]
        );
    }
    #[test]
    fn preserved_fields_recover_cost_and_unknown_lifecycle() {
        let prepared = prepare(&sam(), None).unwrap();
        let source = &prepared.assets[0].source;
        assert_eq!(source["annual_cost"], "0.00");
        assert_eq!(source["cost_basis"], "Baseline");
        assert_eq!(source["renewal_date"], "2027-01-01");
        assert_eq!(source["sam_status"], "Complete");
        assert_eq!(empty_management()["lifecycle"], "Unknown");
        assert!(source["active_users_30d"].is_null());
        assert_eq!(source["completeness"], 41.7);
    }
    #[test]
    fn placeholders_zero_false_and_unconfirmed_have_exact_score_semantics() {
        for v in [
            Value::Null,
            json!("N/A"),
            json!(" Unknown "),
            json!("TBD"),
            json!("protocol unconfirmed"),
        ] {
            assert!(!populated(&v));
        }
        assert!(populated(&json!(0)));
        assert!(populated(&json!(false)));
        assert!(populated(&json!("No provisioning job")));
        let prepared = prepare(&sam(), Some(&dashboard())).unwrap();
        let source = &prepared.assets[0].source;
        assert_eq!(source["completeness"], 83.3);
        assert_eq!(
            source["missing_fields"],
            json!(["ActiveUsers30Days", "SCIM"])
        );
        assert_eq!(source["total_users"], 0);
        assert_eq!(source["governed"], "No");
        assert!(source["business_owner"].is_null());
        assert_eq!(source["technical_owner"], "Technical Example");
        assert!(source["match_status"]
            .as_str()
            .unwrap()
            .starts_with("Candidate"));
    }
    #[test]
    fn current_cost_never_borrows_baseline_currency() {
        let mut input = sam();
        input["SourceRecords"][0]["SourceFields"]["CurrentAnnualCost"] = json!(0);
        let prepared = prepare(&input, None).unwrap();
        let source = &prepared.assets[0].source;
        assert_eq!(source["annual_cost"], "0");
        assert_eq!(source["cost_basis"], "Current");
        assert!(source["currency"].is_null());
        assert!(finding_rules(source)
            .iter()
            .any(|(rule, _, _)| *rule == "missing-currency"));
    }
    #[test]
    fn malformed_ids_references_and_cardinality_are_rejected() {
        let mut input = sam();
        input["SoftwareAssets"][0]["SoftwareAssetId"] = json!("");
        assert!(prepare(&input, None).is_err());
        let mut input = sam();
        let duplicate = input["SoftwareAssets"][0].clone();
        input["SoftwareAssets"]
            .as_array_mut()
            .unwrap()
            .push(duplicate);
        assert!(prepare(&input, None).is_err());
        let mut input = sam();
        input["SoftwareAssets"][0]["SourceRecordId"] = json!("missing");
        assert!(prepare(&input, None).is_err());
        let mut input = sam();
        input["SoftwareAssets"][0]["SoftwareProductId"] = json!("missing");
        assert!(prepare(&input, None).is_err());
        let mut input = sam();
        input["RecordCount"] = json!(2);
        assert!(prepare(&input, None).is_err());
    }
    #[test]
    fn dashboard_hash_row_and_label_gates_are_mandatory() {
        let mut input = dashboard();
        input["WorkbookSha256"] = json!("b".repeat(64));
        assert!(prepare(&sam(), Some(&input)).is_err());
        let mut input = dashboard();
        input["Rows"][0]["SourceRow"] = json!(4);
        assert!(prepare(&sam(), Some(&input)).is_err());
        let mut input = dashboard();
        input["Rows"][0]["Application"] = json!("Different Product");
        assert!(prepare(&sam(), Some(&input)).is_err());
        let mut input = dashboard();
        let duplicate = input["Rows"][0].clone();
        input["Rows"].as_array_mut().unwrap().push(duplicate);
        assert!(prepare(&sam(), Some(&input)).is_err());
        let mut input = dashboard();
        input["Rows"][0]["TotalUsers"] = json!(-1);
        assert!(prepare(&sam(), Some(&input)).is_err());
    }
    #[test]
    fn stable_identity_rejects_row_moves_instead_of_transferring_management() {
        let prepared = prepare(&sam(), None).unwrap();
        let asset = &prepared.assets[0];
        let existing = HashMap::from([(
            asset.key.clone(),
            ("app-uuid".to_owned(), asset.source.clone()),
        )]);
        assert!(validate_identity(&prepared.assets, &existing).is_ok());
        let mut moved = prepare(&sam(), None).unwrap();
        moved.assets[0].key = "new-row-key".into();
        assert!(validate_identity(&moved.assets, &existing).is_err());
        let mut changed = prepare(&sam(), None).unwrap();
        changed.assets[0].source["name"] = json!("Another Product");
        assert!(validate_identity(&changed.assets, &existing).is_err());
    }
    #[test]
    fn monetary_decimals_are_preserved_and_invalid_dates_rejected() {
        let mut input = sam();
        input["SourceRecords"][0]["SourceFields"]["CurrentAnnualCost"] =
            json!("12345678901234567890.12");
        assert_eq!(
            prepare(&input, None).unwrap().assets[0].source["annual_cost"],
            "12345678901234567890.12"
        );
        input["SourceRecords"][0]["SourceFields"]["CurrentRenewalDate"] = json!("2027-02-30");
        assert!(prepare(&input, None).is_err());
    }
    #[test]
    fn multiple_instances_never_sum_distinct_active_users() {
        let mut input = dashboard();
        input["Rows"][0]["ServicePrincipalIds"] =
            json!("00000000-0000-4000-8000-000000000001; 00000000-0000-4000-8000-000000000002");
        input["Rows"][0]["ActiveUsers30Days"] = json!(8);
        assert!(
            prepare(&sam(), Some(&input)).unwrap().assets[0].source["active_users_30d"].is_null()
        );
    }
    #[test]
    fn malformed_optional_values_are_not_silently_converted_to_absence() {
        let mut input = sam();
        input["SourceRecords"][0]["SourceFields"]["CurrentAnnualCost"] = json!({"unexpected":12});
        assert!(prepare(&input, None).is_err());
        let mut input = dashboard();
        input["Rows"][0]["TotalUsers"] = json!([]);
        assert!(prepare(&sam(), Some(&input)).is_err());
    }
    #[test]
    fn duplicate_product_rows_require_reconciliation_if_their_evidence_changes() {
        let mut prepared = prepare(&sam(), None).unwrap();
        let source = prepared.assets[0].source.clone();
        let existing = HashMap::from([
            (
                prepared.assets[0].key.clone(),
                ("uuid-1".into(), source.clone()),
            ),
            ("sam:test-tenant:asset-4".into(), ("uuid-2".into(), source)),
        ]);
        assert!(validate_identity(&prepared.assets, &existing).is_ok());
        prepared.assets[0].source["source_fields"]["BusinessOwner"] = json!("Different Owner");
        assert!(validate_identity(&prepared.assets, &existing).is_err());
    }
    #[test]
    fn source_refresh_rejects_older_or_unknown_completion_times() {
        let prior = vec![(
            Some("2026-09-20T12:00:00Z".to_owned()),
            Some("2026-09-20T12:05:00Z".to_owned()),
        )];
        assert!(validate_freshness(Some("2026-09-19T12:00:00Z"), None, &prior).is_err());
        assert!(validate_freshness(None, None, &prior).is_err());
        assert!(validate_freshness(Some("not-a-time"), None, &[]).is_err());
        assert!(validate_freshness(Some("2026-09-20T07:00:00-05:00"), None, &prior).is_ok());
        assert!(validate_freshness(Some("2026-09-21T00:00:00Z"), None, &prior).is_ok());
        assert!(validate_freshness(None, None, &[]).is_ok());
        assert!(validate_freshness(
            Some("2026-09-20T12:00:00Z"),
            Some("2026-09-20T12:04:59Z"),
            &prior
        )
        .is_err());
        assert!(validate_freshness(
            Some("2026-09-20T12:00:00Z"),
            Some("2026-09-20T12:05:00Z"),
            &prior
        )
        .is_ok());
    }

    #[test]
    fn root_aliases_are_reconciled_without_widening_target_tenant_scope() {
        for root in [
            "DSUS",
            "Datasite",
            "UnknownTenant",
            "617c6097-e5ba-42f8-b131-11b4d05a73ca",
        ] {
            assert!(root_tenant(root));
        }
        for target in ["VALU8", "ACME", "tenant-a"] {
            assert!(!root_tenant(target));
        }
        assert!(
            management_score(&json!({"lifecycle":"Active","business_owner":"Owner"}))
                > management_score(&empty_management())
        );
    }

    #[test]
    fn root_directory_ids_and_placeholder_tenants_canonicalize_to_dsus() {
        assert_eq!(
            portfolio_tenant_code("617c6097-e5ba-42f8-b131-11b4d05a73ca"),
            "DSUS"
        );
        assert_eq!(portfolio_tenant_code(" UnknownTenant "), "DSUS");
        assert_eq!(portfolio_tenant_code("VALU8"), "VALU8");
    }
}
