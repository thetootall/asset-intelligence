//! One dependency/shape contract for execution, validation and operator views.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use uuid::Uuid;

pub const VERSION: i32 = 2;
pub const SOURCES: &[&str] = &[
    "enterprise",
    "users",
    "groups",
    "assignments",
    "provisioning",
    "packages",
    "governance",
    "access",
    "m365",
];
pub fn dependencies(source: &str) -> &'static [&'static str] {
    match source {
        "groups" | "sdhc_guests" => &["users"],
        "assignments" => &["enterprise", "users", "groups"],
        "provisioning" => &["enterprise", "users", "groups", "assignments"],
        "packages" => &["enterprise", "users", "groups", "assignments"],
        "governance" => &["enterprise", "users", "groups", "assignments", "packages"],
        "access" => &["enterprise", "users"],
        // Usage reports are reconciled against the accepted directory user and
        // enterprise application generations.  The report endpoints themselves
        // are independent, but the relationship projection is not.
        "m365" | "shadow_ai" | "defender_cloud_apps" => &["users", "enterprise"],
        "defender_peripherals" | "defender_software_evidence" => {
            &["entra_devices", "defender_devices"]
        }
        "defender_endpoint" => &["defender_cloud_apps", "entra_devices"],
        "intune_devices" | "defender_devices" | "jamf_devices" => &["entra_devices"],
        "entra_soa" => &["users", "groups"],
        "exchange_soa" => &["users"],
        _ => &[],
    }
}
pub fn collection(source: &str) -> &'static str {
    match source {
        "users" => "Users",
        "assignments" | "access" | "svr" | "sdhc_guests" => "Records",
        "packages" => "Packages",
        "m365" => "Resources",
        _ => "Resources",
    }
}
pub fn mode(source: &str) -> &'static str {
    match source {
        "defender_software_evidence" => "Observed binary execution evidence; bounded UTC days and device buckets; Entra and Defender prerequisites",
        "defender_identity_logons" | "defender_identity_queries" => "Defender identity authentication / directory queries; independent reconciled UTC partitions, retained history, Graph ThreatHunting.Read.All",
        "defender_peripherals" => "Observed USB peripherals; bounded daily hunting partitions; Entra and Defender device prerequisites",
        "jamf_devices" => "Jamf Pro v4 full current inventory reconciliation; per-device net changes; Entra identity prerequisite; no historical backfill",
        "intune_devices" => "Intune managed-device inventory and primary users; object partitions; Entra device prerequisite",
        "defender_devices" => "Defender machine inventory within upstream retention; object partitions; Entra device prerequisite",
        "entra_devices" => "Entra device delta; independent registered-user and owner snapshots; retained evidence on failure",
        "defender_cloud_apps" => "Rolling P30D snapshot; selected app user partitions with independent checkpoints (no upstream delta cursor)",
        "defender_endpoint" => "Accepted coverage reused for matching domains; only uncovered intervals queried in slices of at most one day",
        "shadow_ai" => "Legacy combined collector. Optional Cloud Apps discovery and Endpoint evidence, rolling 30 days; separate Defender read consent required",
        "sdhc_guests" => "SDHC guest access tickets and submitted forms; exact-email report links to enabled guests, requested access and account creation",
        "svr" => "Jira updated-since issue reads and filter-membership comparison; retained out-of-filter evidence and durable checkpoints",
        "entra_soa" => "Optional Entra authority: independent onPremisesSyncBehavior reads for accepted users and groups; separate consent required",
        "exchange_soa" => "Optional Exchange authority: complete Get-Mailbox read joined by Entra object ID; separate Exchange consent and read RBAC required",
        "enterprise" => {
            "Directory and application-registration deltas; independent owner/authentication snapshots and uncovered audit intervals"
        }
        "users" => "Directory delta; independent enabled-user custom-attribute and manager enrichment",
        "groups" => "Group delta; transitive membership and configured Graph relationship presence snapshots",
        "assignments" => "Service-principal discovery; app-role relationship reconciliation",
        "provisioning" => {
            "Service-principal discovery; job/schema reconciliation and accepted-input enrichment"
        }
        "packages" => "Package discovery; catalog, policy, role and entitlement reconciliation",
        "governance" => "Derived from accepted package entitlements and resource membership",
        "access" => "Uncovered UTC sign-in intervals; new/revised event identities, retained history and user/app aggregates",
        "m365" => "Daily D7 snapshots for Teams user/team/device, SharePoint user/site, OneDrive and mailbox usage; explicit runs may request D30/D90/D180; D7 dashboard and subscription changes; unavailable workloads retain accepted evidence",
        _ => "Initial or external evidence",
    }
}
pub fn contracts() -> Vec<Value> {
    SOURCES
        .iter()
        .chain([crate::entra_devices::SOURCE].iter())
        .chain(crate::device_inventory::SOURCES.iter())
        .chain(crate::defender::SOURCES.iter())
        .chain(crate::authority::SOURCES.iter())
        .map(|s| json!({"id":s,"dependencies":dependencies(s),"mode":mode(s),"version":VERSION}))
        .collect()
}
pub async fn retained_status(pool: &PgPool) -> Result<Vec<Value>, sqlx::Error> {
    let mut tx = pool.begin().await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='10s'"))
        .execute(&mut *tx)
        .await?;
    let mut rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',c.id,'enabled',c.enabled,'source_completed_at',d.source_completed_at,'record_count',(SELECT count FROM source_collections WHERE source_id=c.id AND name=CASE c.id WHEN 'users' THEN 'Users' WHEN 'packages' THEN 'Packages' WHEN 'assignments' THEN 'Records' WHEN 'access' THEN 'Records' WHEN 'svr' THEN 'Records' WHEN 'sdhc_guests' THEN 'Records' ELSE 'Resources' END),'contract_version',d.metadata->'collection_contract_version','status',d.metadata->'collection_status','last_error',c.last_error,'live_checkpoint',(SELECT committed_at FROM collection.checkpoints WHERE source_id=c.id)) FROM source_connections c LEFT JOIN source_documents d ON d.id=c.id ORDER BY c.id")).fetch_all(&mut *tx).await?;
    rows.retain(|r| crate::sources::collector_source(text(r, "id")));
    if let Some(row) = rows.iter_mut().find(|row| row["id"] == "m365") {
        // Count accepted report rows inside the atomic resource bundle. Never
        // present an unavailable workload as an empty successful report.
        let summary: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT summary - 'kind' - 'selected' - 'observations' - 'records' FROM source_resource_summaries r JOIN source_documents d ON d.id=r.source_id WHERE r.retired_at IS NULL AND r.source_id='m365' AND r.object_id='m365' AND d.metadata->>'collection_status'='Complete'"
        )).fetch_optional(&mut *tx).await?;
        row["report_summary"] = summary.unwrap_or(Value::Null);
        // A user can occur in several workloads. Count the shaped user and
        // subscription records once, rather than their transport wrapper.
        row["record_count"] = json!(row["report_summary"]["user_profiles"]
            .as_u64()
            .zip(row["report_summary"]["subscriptions"].as_u64())
            .and_then(|(users, subscriptions)| users.checked_add(subscriptions)));
    }
    for row in rows
        .iter_mut()
        .filter(|r| crate::defender::is_source(text(r, "id")))
    {
        let source = text(row, "id").to_owned();
        if [
            crate::identity_logons::SOURCE,
            crate::identity_logons::QUERIES,
        ]
        .contains(&source.as_str())
        {
            let summary:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('observations',(SELECT count FROM source_collections WHERE source_id=$1 AND name='IdentityEvents'),'occurrences',sum((metadata->>'Occurrences')::numeric),'days',count(*)) FROM source_interval_index WHERE source_id=$1 AND retired_at IS NULL")).bind(&source).fetch_one(&mut *tx).await?;
            row["record_count"] = summary["observations"].clone();
            row["report_summary"] = summary;
            continue;
        }
        if source == crate::binary_evidence::SOURCE {
            // Count committed searchable evidence, including partial publication.
            // Avoid decompressing every staged parent payload on each status poll.
            let summary:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('observations',coalesce((SELECT count FROM source_collections WHERE source_id=$1 AND name='BinaryEvidence'),0),'partitions',coalesce((SELECT count FROM source_collections WHERE source_id=$1 AND name='Resources'),0)-(SELECT count(*) FROM source_current_records WHERE source_id=$1 AND collection='Resources' AND object_id=$2))"))
                .bind(&source).bind(crate::defender::MANIFEST).fetch_one(&mut *tx).await?;
            row["record_count"] = summary["observations"].clone();
            row["report_summary"] = summary;
            continue;
        }

        let summary:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('apps',count(*) FILTER (WHERE summary->>'kind'='App'),'selected_apps',count(*) FILTER (WHERE summary->>'kind'='App' AND summary->>'selected'='true'),'days',count(*) FILTER (WHERE summary->>'kind'='Day'),'observations',coalesce(sum((summary->>'observations')::bigint),0)) FROM source_resource_summaries WHERE retired_at IS NULL AND source_id=$1"))
            .bind(&source).fetch_one(&mut *tx).await?;
        row["record_count"] = if source == crate::defender::CLOUD {
            summary["apps"].clone()
        } else {
            summary["observations"].clone()
        };
        row["report_summary"] = summary;
    }
    for row in rows
        .iter_mut()
        .filter(|r| crate::authority::is_source(r["id"].as_str().unwrap_or_default()))
    {
        let count: Option<i32> = sqlx::query_scalar(&crate::tenants::sql("SELECT (summary->>'records')::int FROM source_resource_summaries WHERE retired_at IS NULL AND source_id=$1 AND object_id=$1"))
            .bind(row["id"].as_str().unwrap()).fetch_optional(&mut *tx).await?;
        row["record_count"] = json!(count);
    }
    tx.commit().await?;
    Ok(rows)
}
pub async fn plan(pool: &PgPool, requested: &[String]) -> Result<Vec<String>> {
    let (mut primary, extra) = crate::enhancements::split(requested)?;
    if extra.iter().any(|s| s == crate::defender::ENDPOINT)
        && !primary.iter().any(|s| s == crate::entra_devices::SOURCE)
    {
        primary.push(crate::entra_devices::SOURCE.into());
    }
    let requested = &primary;
    ensure!(
        !requested.is_empty(),
        "Select at least one supported source"
    );
    let mut selected = BTreeSet::new();
    for s in requested {
        ensure!(
            (SOURCES.contains(&s.as_str())
                || crate::defender::is_source(s)
                || s == crate::entra_devices::SOURCE
                || crate::device_inventory::is_source(s)
                || (["svr", "sdhc_guests"].contains(&s.as_str())
                    && crate::tenants::current().is_none()))
                && selected.insert(s.clone()),
            "Unknown or duplicate source: {s}"
        );
    }
    // First SDHC run refreshes pre-feature users so creation dates are collected.
    if selected.contains("sdhc_guests") {
        let creation:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_collections WHERE source_id='users' AND name='Users' AND columns ? 'CreatedDateTime')")).fetch_one(pool).await?;
        if !creation {
            selected.insert("users".into());
        }
    }
    // Fresh, accepted canonical inputs can be reused for individual source runs.
    // Legacy seeds and old contracts require an ordered live reconciliation first.
    loop {
        let mut add = Vec::new();
        for source in &selected {
            let unresolved: Vec<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT i->>'DependencySource' FROM source_documents d CROSS JOIN LATERAL jsonb_array_elements(coalesce(d.metadata->'UnresolvedReferences','[]')) i WHERE d.id=$1")).bind(source).fetch_all(pool).await?;
            for dependency in unresolved {
                if dependencies(source).contains(&dependency.as_str()) {
                    add.push(dependency);
                }
            }
            // Also applies when this source was added as another source's
            // prerequisite: late parents must be collected enterprise-first.
            if ["assignments", "provisioning"].contains(&source.as_str()) {
                let pending: bool = sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_documents WHERE id=$1 AND coalesce(jsonb_array_length(metadata->'DeferredParentIds'),0)>0)")).bind(source).fetch_one(pool).await?;
                if pending {
                    add.push("enterprise".into());
                }
            }
            for dep in dependencies(source) {
                if selected.contains(*dep) {
                    continue;
                }
                let usable:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_documents d JOIN source_connections c ON c.id=d.id WHERE d.id=$1 AND c.enabled AND d.metadata->>'collection_contract_version'=$2 AND d.metadata->>'collection_status'='Complete' AND coalesce(jsonb_array_length(d.metadata->'DeferredParentIds'),0)=0 AND d.imported_at > now()-c.freshness_hours * interval '1 hour')")).bind(dep).bind(VERSION.to_string()).fetch_one(pool).await?;
                if !usable
                    || dependencies(dep)
                        .iter()
                        .any(|upstream| selected.contains(*upstream))
                {
                    add.push(dep.to_string());
                }
            }
        }
        let before = selected.len();
        selected.extend(add);
        if before == selected.len() {
            break;
        }
    }
    Ok(SOURCES
        .iter()
        .chain(["svr", "sdhc_guests"].iter())
        .chain([crate::entra_devices::SOURCE].iter())
        .chain(crate::device_inventory::SOURCES.iter())
        .chain(crate::defender::SOURCES.iter())
        .filter(|s| selected.contains(**s))
        .map(|s| s.to_string())
        .collect())
}

pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}

/// Scope dependent parent work to the accepted enterprise generation. A live
/// directory can grow between stages; unseen parents belong to the next delta.
/// Existing downstream evidence remains in scope and is flagged during enrichment.
pub fn late_parents(
    ids: &BTreeSet<String>,
    inputs: &Inputs,
    saved: &BTreeMap<String, Value>,
) -> Result<Vec<String>> {
    let missing: Vec<String> = ids
        .iter()
        .filter(|id| inputs.get("enterprise", id).is_none())
        .cloned()
        .collect();
    Ok(missing
        .into_iter()
        .filter(|id| !saved.values().any(|v| text(v, "ServicePrincipalId") == id))
        .collect())
}

#[cfg(test)]
mod parent_scope_tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable PostgreSQL"]
    async fn assignment_snapshot_excludes_memberships_preserves_role_validation() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let app="aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
            let group="bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
            let role="cccccccc-cccc-4ccc-8ccc-cccccccccccc";
            for (source,id,data) in [
                ("enterprise",app,json!({"ServicePrincipalId":app,"AppId":app,"DisplayName":"Fixture","AppRoles":[{"id":role}],"UnneededPayload":"x".repeat(10000)})),
                ("users",group,json!({"Id":group,"UnneededPayload":"x".repeat(10000)})),
                ("groups",group,json!({"Id":group,"Members":[{"Id":group,"UnneededPayload":"x".repeat(10000)}]}))
            ] {
                sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'fixture',$2)"))
                    .bind(source).bind(json!({"tenant_id":"fixture","collection_status":"Complete","collection_contract_version":VERSION})).execute(&pool).await?;
                sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,tenant_id,object_id,ordinal,data) VALUES($1,$2,'fixture',$3,1,$4)"))
                    .bind(source).bind(collection(source)).bind(id).bind(data).execute(&pool).await?;
            }
            let inputs=Inputs::load(&pool,"assignments","fixture").await?;
            assert!(serde_json::to_vec(&inputs)?.len()<2000,"Snapshot must not duplicate member/raw payload arrays");
            let mut assignment=json!({"ServicePrincipalId":app,"AppRoleId":role,"PrincipalType":"Group","PrincipalId":group});
            inputs.enrich("assignments",&mut assignment)?;
            assert_eq!(assignment["EnrichmentStatus"],"Complete");
            assignment["AppRoleId"]=json!(group);
            inputs.enrich("assignments",&mut assignment)?;
            assert_eq!(assignment["EnrichmentStatus"],"Partial","Compact snapshot must still detect unknown roles");
            Ok(())
        }).await
    }
    #[test]
    fn missing_related_objects_are_flagged_without_inventing_counts() {
        let app = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let missing = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let mut inputs = Inputs::default();
        inputs.rows.insert(
            "enterprise".into(),
            BTreeMap::from([(app.into(), json!({"ServicePrincipalId":app,"AppRoles":[]}))]),
        );
        inputs.rows.insert(
            "assignments".into(),
            BTreeMap::from([(
                "edge".into(),
                json!({"ServicePrincipalId":app,"PrincipalType":"Group","PrincipalId":missing}),
            )]),
        );
        let reach = inputs.app_users(app).unwrap();
        assert!(reach["EffectiveUserAssignmentCount"].is_null());
        assert_eq!(reach["Status"], "Partial");
        let mut package = json!({"Id":app,"AssignmentPolicies":[],"Assignments":[],"ResourceRoles":[{"ResourceOriginSystem":"AadGroup","ResourceOriginId":missing},{"ResourceOriginSystem":"AadApplication","ResourceOriginId":missing}]});
        inputs.enrich("packages", &mut package).unwrap();
        assert_eq!(array(&package, "UnresolvedReferences").len(), 2);
        assert_eq!(
            package["ResourceRoles"][0]["DependencyEnrichment"]["Status"],
            "Unresolved"
        );
        let mut assignment = json!({"ServicePrincipalId":app,"PrincipalType":"Group","PrincipalId":missing,"AppRoleId":missing});
        inputs.enrich("assignments", &mut assignment).unwrap();
        assert_eq!(array(&assignment, "UnresolvedReferences").len(), 2);
        // Known empty groups are a real zero; a missing group is not.
        inputs.rows.insert(
            "groups".into(),
            BTreeMap::from([(
                missing.into(),
                json!({"ResourceId":missing,"MemberCount":0,"Members":[]}),
            )]),
        );
        assert_eq!(
            inputs.app_users(app).unwrap()["EffectiveUserAssignmentCount"],
            0
        );
    }
    #[test]
    fn unresolved_governance_is_typed_and_cannot_hide_invalid_shapes() {
        let id = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let mut inputs = Inputs::default();
        inputs.rows.insert("packages".into(),BTreeMap::from([("package".into(),json!({"Id":id,"Assignments":[],"ResourceRoles":[{"ResourceOriginSystem":"AadGroup","ResourceOriginId":id}]}))]));
        let mut value = crate::collection_enrichment::governance(id, &inputs).unwrap();
        validate("governance", &value).unwrap();
        assert!(value["Members"].is_null() && value["GovernedCount"].is_null());
        value["MemberCount"] = json!(0);
        assert!(validate("governance", &value).is_err());
        value["MemberCount"] = Value::Null;
        value["UnresolvedReferences"][0]["DependencyObjectId"] = json!("not-a-guid");
        assert!(validate("governance", &value).is_err());
    }
    #[test]
    fn only_new_parents_can_be_deferred() {
        let a = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
        let b = "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb";
        let mut inputs = Inputs::default();
        inputs.rows.insert(
            "enterprise".into(),
            BTreeMap::from([(a.into(), json!({"ServicePrincipalId":a}))]),
        );
        let ids = BTreeSet::from([a.into(), b.into()]);
        assert_eq!(
            late_parents(&ids, &inputs, &BTreeMap::new()).unwrap(),
            vec![b]
        );
        for key in [b, "opaque-assignment-key"] {
            let saved = BTreeMap::from([(key.into(), json!({"ServicePrincipalId":b}))]);
            assert!(late_parents(&ids, &inputs, &saved).unwrap().is_empty());
        }
    }
}
pub fn unresolved(source: &str, id: &str, reason: &str) -> Value {
    json!({"DependencySource":source,"DependencyObjectId":id,"Reason":reason})
}
pub fn unresolved_projection(source: &str, id: &str) -> Value {
    json!({"Status":"Unresolved","SourceId":source,"ResourceId":id,"MemberCount":null,"EffectiveUserAssignmentCount":null,"UnresolvedReferences":[unresolved(source,id,"Referenced object is absent from the accepted prerequisite generation")]})
}
pub fn array<'a>(v: &'a Value, k: &str) -> &'a [Value] {
    v[k].as_array().map(Vec::as_slice).unwrap_or(&[])
}
pub fn guid(v: &Value, k: &str) -> Result<String> {
    Ok(Uuid::parse_str(v[k].as_str().with_context(|| format!("Missing {k}"))?)?.to_string())
}
fn key(v: &Value, k: &str) -> Result<String> {
    let s = text(v, k);
    ensure!(!s.is_empty() && s.len() < 1024, "Invalid {k}");
    Ok(s.to_owned())
}
pub fn validate(source: &str, v: &Value) -> Result<()> {
    if let Some(issues) = v.get("UnresolvedReferences") {
        for issue in issues
            .as_array()
            .context("Unresolved references must be an array")?
        {
            ensure!(
                dependencies(source).contains(&text(issue, "DependencySource")),
                "Invalid unresolved dependency source"
            );
            guid(issue, "DependencyObjectId")?;
            ensure!(
                !text(issue, "Reason").is_empty(),
                "Unresolved dependency reason missing"
            );
        }
    }
    if source == "governance" && ["Unresolved", "Partial"].contains(&text(v, "EnrichmentStatus")) {
        guid(v, "ResourceId")?;
        ensure!(
            !array(v, "UnresolvedReferences").is_empty(),
            "Unknown governance requires explicit unresolved references"
        );
        ensure!(
            ["Members", "MemberCount", "GovernedCount", "UngovernedCount"]
                .iter()
                .all(|k| v[*k].is_null()),
            "Unresolved governance must not claim complete membership or counts"
        );
        return Ok(());
    }
    match source {
        "svr" => crate::jira::validate(v)?,
        "sdhc_guests" => crate::sdhc_guests::validate(v)?,
        "m365" => crate::m365::validate(v)?,
        "entra_devices" => crate::entra_devices::validate(v)?,
        "intune_devices" | "defender_devices" | "jamf_devices" => {
            crate::device_inventory::validate(source, v)?
        }
        "shadow_ai" => crate::shadow_ai::validate(v)?,
        "defender_cloud_apps"
        | "defender_endpoint"
        | "defender_identity_logons"
        | "defender_identity_queries"
        | "defender_peripherals"
        | "defender_software_evidence" => crate::defender::validate(source, v)?,
        "entra_soa" | "exchange_soa" => crate::authority::validate(v)?,
        "users" => {
            guid(v, "Id")?;
            ensure!(v["Manager"].is_string(), "User Manager projection missing");
        }
        "enterprise" => {
            guid(v, "ServicePrincipalId")?;
            guid(v, "AppId")?;
            ensure!(v["Owners"].is_array(), "Owner evidence missing");
        }
        "groups" | "governance" => {
            let id = guid(v, "ResourceId")?;
            let rows = v["Members"].as_array().context("Members missing")?;
            ensure!(
                v["MemberCount"].as_u64() == Some(rows.len() as u64),
                "Member count mismatch"
            );
            let mut ids = BTreeSet::new();
            for m in rows {
                ensure!(ids.insert(guid(m, "Id")?), "Duplicate member");
                if source == "groups" {
                    ensure!(text(m, "GroupId") == id, "Member parent mismatch");
                }
            }
        }
        "assignments" => {
            key(v, "AppRoleAssignmentId")?;
            guid(v, "PrincipalId")?;
            ensure!(
                guid(v, "ResourceId")? == guid(v, "ServicePrincipalId")?,
                "Assignment scope mismatch"
            );
            ensure!(
                ["User", "Group", "ServicePrincipal"].contains(&text(v, "PrincipalType")),
                "Unknown assignment principal type"
            );
            guid(v, "AppRoleId")?;
            if v["PrincipalType"] == "Group" {
                ensure!(
                    guid(v, "GroupObjectId")? == guid(v, "PrincipalId")?,
                    "Assignment group scope mismatch"
                );
            }
        }
        "provisioning" => {
            let sp = guid(v, "ServicePrincipalId")?;
            let p = &v["Provisioning"];
            ensure!(
                text(p, "ServicePrincipalId") == sp,
                "Provisioning parent missing"
            );
            let jobs = p["Jobs"].as_array().context("Jobs missing")?;
            ensure!(
                p["JobCount"].as_u64() == Some(jobs.len() as u64)
                    && p["HasProvisioningJob"] == json!(!jobs.is_empty()),
                "Job counts mismatch"
            );
            ensure!(
                p["UserDataEnrichment"].is_object(),
                "Provisioning user enrichment missing"
            );
            let mut keys = BTreeSet::new();
            for j in jobs {
                ensure!(
                    keys.insert(key(j, "JobId")?),
                    "Duplicate job within application"
                );
                for k in [
                    "SynchronizationRuleCount",
                    "ObjectMappingCount",
                    "AttributeMappingCount",
                ] {
                    ensure!(j[k].is_u64(), "Missing job projection {k}");
                }
            }
        }
        "packages" => {
            let id = guid(v, "Id")?;
            guid(v, "CatalogId")?;
            let mut keys = BTreeSet::new();
            for r in v["ResourceRoles"]
                .as_array()
                .context("Resource roles missing")?
            {
                ensure!(keys.insert(key(r, "Id")?), "Duplicate package role scope");
                let origin = text(r, "ResourceOriginSystem");
                ensure!(!origin.is_empty(), "Resource origin system missing");
                if ["AadGroup", "AadApplication"].contains(&origin) {
                    guid(r, "ResourceOriginId")?;
                } else {
                    key(r, "ResourceOriginId")?;
                }
                for k in ["RoleOriginId", "ResourceId"] {
                    key(r, k)?;
                }
                ensure!(
                    r["DependencyEnrichment"].is_object(),
                    "Resource dependency enrichment missing"
                );
            }
            keys.clear();
            let mut policy_ids = BTreeSet::new();
            for p in v["AssignmentPolicies"]
                .as_array()
                .context("Policies missing")?
            {
                let pid = guid(p, "Id")?;
                ensure!(keys.insert(pid.clone()), "Duplicate policy");
                policy_ids.insert(pid);
                ensure!(
                    text(p, "AccessPackageId") == id,
                    "Policy belongs to another package"
                );
                ensure!(
                    p["ApprovalRequired"].is_boolean()
                        && p["ReviewEnabled"].is_boolean()
                        && p["ApprovalStages"].is_array()
                        && p["ActiveAssignments"].is_u64(),
                    "Normalized policy fields missing"
                );
            }
            keys.clear();
            for a in v["Assignments"]
                .as_array()
                .context("Package assignments missing")?
            {
                ensure!(keys.insert(key(a, "Id")?), "Duplicate package assignment");
                ensure!(
                    guid(a, "AccessPackageId")? == id,
                    "Entitlement package scope mismatch"
                );
                if !a["TargetObjectId"].is_null() {
                    guid(a, "TargetObjectId")?;
                }
                let policy = guid(a, "AssignmentPolicyId")?;
                ensure!(
                    a["Active"] != true || policy_ids.contains(&policy),
                    "Active entitlement policy is not in its package"
                );
                key(a, "State")?;
            }
        }
        "access" => {
            guid(v, "ServicePrincipalId")?;
            let app = guid(v, "AppId")?;
            let daily = v["DailyActivity"]
                .as_array()
                .context("Daily activity missing")?;
            let users = v["UserActivity"]
                .as_array()
                .context("User activity missing")?;
            let mut total = 0;
            let mut keys = BTreeSet::new();
            let mut active = BTreeSet::new();
            for row in daily {
                ensure!(guid(row, "AppId")? == app, "Activity app scope mismatch");
                key(row, "Date")?;
                ensure!(
                    keys.insert(text(row, "Date").to_owned()),
                    "Duplicate activity day"
                );
                let n = row["Count"].as_u64().context("Activity count missing")?;
                ensure!(
                    row["SuccessfulCount"].as_u64().is_some_and(|s| s <= n),
                    "Activity outcomes exceed total"
                );
                total += n;
            }
            ensure!(
                v["ThirtyDayInteractiveSignInCount"].as_u64() == Some(total),
                "App/day count mismatch"
            );
            keys.clear();
            for row in users {
                ensure!(
                    guid(row, "AppId")? == app,
                    "User activity app scope mismatch"
                );
                let id = guid(row, "UserId")?;
                ensure!(
                    keys.insert(format!("{}:{id}", text(row, "Date"))),
                    "Duplicate user/day"
                );
                let n = row["Count"].as_u64().context("User event count missing")?;
                let success = row["SuccessfulCount"]
                    .as_u64()
                    .context("User success count missing")?;
                ensure!(success <= n, "User outcomes exceed total");
                if success > 0 {
                    active.insert(id);
                }
            }
            ensure!(
                v["ThirtyDayDistinctActiveUserCount"].as_u64() == Some(active.len() as u64),
                "Distinct active-user count mismatch"
            );
        }
        _ => anyhow::bail!("Unknown collection contract"),
    }
    Ok(())
}

#[derive(Default, Clone, serde::Serialize, serde::Deserialize)]
pub struct Inputs {
    pub rows: BTreeMap<String, BTreeMap<String, Value>>,
    pub versions: Value,
    pub device_ids: BTreeMap<String, Vec<String>>,
}
impl Inputs {
    pub async fn load(pool: &PgPool, source: &str, tenant: &str) -> Result<Self> {
        let mut result = Self {
            versions: json!({}),
            ..Self::default()
        };
        for dep in dependencies(source) {
            let row = sqlx::query(&crate::tenants::sql(
                "SELECT imported_at::text AS generation,metadata FROM source_documents WHERE id=$1",
            ))
            .bind(dep)
            .fetch_one(pool)
            .await
            .with_context(|| format!("Missing prerequisite {dep}"))?;
            let m: Value = row.get("metadata");
            ensure!(m["collection_contract_version"]==VERSION && m["collection_status"]=="Complete", "Prerequisite {dep} has no accepted canonical generation; start a new run to repair prerequisites");
            ensure!(
                text(&m, "tenant_id").eq_ignore_ascii_case(tenant),
                "Dependency {dep} tenant mismatch"
            );
            result.versions[*dep] = json!(row.get::<String, _>("generation"));
            let projection = if source == "assignments" {
                match *dep {
                    "enterprise" => "SELECT object_id,jsonb_build_object('ServicePrincipalId',data->'ServicePrincipalId','AppId',data->'AppId','DisplayName',data->'DisplayName','AppRoles',data->'AppRoles') AS data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND tenant_id=$3",
                    _ => "SELECT object_id,jsonb_build_object('Id',data->'Id') AS data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND tenant_id=$3",
                }
            } else if source == crate::peripherals::SOURCE
                || source == crate::binary_evidence::SOURCE
            {
                "SELECT object_id,jsonb_build_object('Id',data->'Id','DeviceId',data->'DeviceId','AadDeviceId',data->'AadDeviceId') AS data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND tenant_id=$3"
            } else if crate::device_inventory::is_source(source) {
                "SELECT object_id,jsonb_build_object('Id',data->'Id','DeviceId',data->'DeviceId') AS data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND tenant_id=$3"
            } else {
                "SELECT object_id,data FROM source_current_records WHERE source_id=$1 AND collection=$2 AND tenant_id=$3"
            };
            let rows = sqlx::query(&crate::tenants::sql(projection))
                .bind(dep)
                .bind(collection(dep))
                .bind(tenant)
                .fetch_all(pool)
                .await?;
            result.rows.insert(
                dep.to_string(),
                rows.into_iter()
                    .map(|r| (r.get("object_id"), r.get("data")))
                    .collect(),
            );
        }
        if crate::device_inventory::is_source(source) {
            for row in result
                .rows
                .get(crate::entra_devices::SOURCE)
                .into_iter()
                .flat_map(|m| m.values())
            {
                if let Ok(id) = uuid::Uuid::parse_str(text(row, "DeviceId")) {
                    if !id.is_nil() {
                        result
                            .device_ids
                            .entry(id.to_string())
                            .or_default()
                            .push(text(row, "Id").to_owned());
                    }
                }
            }
        }
        Ok(result)
    }
    pub fn get(&self, source: &str, id: &str) -> Option<&Value> {
        self.rows.get(source)?.get(&id.to_lowercase())
    }
    pub fn values(&self, source: &str) -> impl Iterator<Item = &Value> {
        self.rows.get(source).into_iter().flat_map(|m| m.values())
    }
    pub fn app_users(&self, id: &str) -> Result<Value> {
        let mut direct = BTreeSet::new();
        let mut groups = BTreeSet::new();
        let mut users = BTreeSet::new();
        let mut unresolved_groups = Vec::new();
        for a in self
            .values("assignments")
            .filter(|r| text(r, "ServicePrincipalId") == id)
        {
            match text(a, "PrincipalType") {
                "User" => {
                    let uid = guid(a, "PrincipalId")?;
                    direct.insert(uid.clone());
                    users.insert(uid);
                }
                "Group" => {
                    let gid = guid(a, "PrincipalId")?;
                    groups.insert(gid.clone());
                    let Some(g) = self.get("groups", &gid) else {
                        unresolved_groups.push(unresolved(
                            "groups",
                            &gid,
                            "Assigned group is absent; effective user reach is unknown",
                        ));
                        continue;
                    };
                    for m in array(g, "Members") {
                        users.insert(guid(m, "Id")?);
                    }
                }
                _ => {}
            }
        }
        let covered = users
            .iter()
            .filter(|u| self.get("users", u).is_some())
            .count();
        let complete = unresolved_groups.is_empty();
        let custom_attributes = crate::tenants::custom_attributes_enabled();
        Ok(
            json!({"Status":if complete{"Complete"}else{"Partial"},"DirectUserAssignmentCount":direct.len(),"GroupAssignmentCount":groups.len(),"EffectiveUserAssignmentCount":if complete{json!(users.len())}else{Value::Null},"KnownEffectiveUserCount":users.len(),"CustomSecurityAttributeCollectionStatus":if custom_attributes{"Applicable"}else{"NotApplicable: DSUS-only enrichment"},"CustomSecurityAttributeCoverageCount":if complete && custom_attributes{json!(covered)}else{Value::Null},"CustomSecurityAttributeCoveragePercent":if !custom_attributes || !complete || users.is_empty(){Value::Null}else{json!((covered as f64*1000.0/users.len() as f64).round()/10.0)},"OutOfEnabledUserScopeCount":if complete{json!(users.len()-covered)}else{Value::Null},"UserIds":users,"UnresolvedReferences":unresolved_groups}),
        )
    }

    pub fn enrich(&self, source: &str, v: &mut Value) -> Result<()> {
        if crate::device_inventory::is_source(source) {
            crate::device_inventory::enrich(source, v, self);
        }
        let mut issues = Vec::new();
        match source {
            "assignments" => {
                let id = text(v, "ServicePrincipalId");
                if let Some(sp) = self.get("enterprise", id) {
                    let role = text(v, "AppRoleId");
                    if role != "00000000-0000-0000-0000-000000000000"
                        && !array(sp, "AppRoles").iter().any(|r| text(r, "id") == role)
                    {
                        issues.push(unresolved(
                            "enterprise",
                            id,
                            &format!(
                                "Assigned app role {role} is absent from the accepted application"
                            ),
                        ));
                    }
                } else {
                    issues.push(unresolved(
                        "enterprise",
                        id,
                        "Assignment application is absent from accepted enterprise evidence",
                    ));
                }
                if v["PrincipalType"] == "Group"
                    && self.get("groups", text(v, "PrincipalId")).is_none()
                {
                    issues.push(unresolved(
                        "groups",
                        text(v, "PrincipalId"),
                        "Assigned group is absent from the accepted group generation",
                    ));
                }
            }
            "provisioning" => {
                let id = text(v, "ServicePrincipalId").to_owned();
                if let Some(app) = self.get("enterprise", &id) {
                    for (k, value) in app.as_object().context("Enterprise shape invalid")? {
                        if ![
                            "Provisioning",
                            "LiveCollectionCoverage",
                            "UnresolvedReferences",
                            "EnrichmentStatus",
                        ]
                        .contains(&k.as_str())
                        {
                            v[k] = value.clone();
                        }
                    }
                    v["EnterpriseEnrichmentStatus"] = json!("Complete");
                } else {
                    issues.push(unresolved("enterprise",&id,"Application details are not in the accepted enterprise generation; retained details are historical"));
                    v["EnterpriseEnrichmentStatus"] =
                        json!("Unresolved; retained enterprise fields are historical");
                }
                let reach = if self.get("enterprise", &id).is_some() {
                    self.app_users(&id)?
                } else {
                    unresolved_projection("enterprise", &id)
                };
                issues.extend(array(&reach, "UnresolvedReferences").iter().cloned());
                v["Provisioning"]["UserDataEnrichment"] = reach;
            }
            "packages" => {
                for policy in v["AssignmentPolicies"]
                    .as_array_mut()
                    .context("Package policies missing")?
                {
                    let stages=array(&policy["Raw"]["requestApprovalSettings"],"stages").iter().map(|stage| {
                        let labels=|field|array(stage,field).iter().map(|a| {
                            let kind=text(a,"@odata.type").rsplit('.').next().unwrap_or("");
                            match kind {
                                "singleUser"=>self.get("users",text(a,"userId")).map(|u|format!("{} ({})",text(u,"DisplayName"),text(u,"UserPrincipalName"))).unwrap_or_else(||format!("User:{}",text(a,"userId"))),
                                "groupMembers"=>format!("Group:{}",self.get("groups",text(a,"groupId")).map(|g|text(g,"DisplayName")).unwrap_or(text(a,"groupId"))),
                                "requestorManager"=>"Requestor's Manager".into(),"internalSponsors"=>"Internal Sponsors".into(),"externalSponsors"=>"External Sponsors".into(),_=>kind.to_owned()
                            }
                        }).collect::<Vec<String>>();
                        json!({"StageNumber":stage["stageNumber"],"DaysToDecide":crate::collection_enrichment::days(&stage["durationBeforeAutomaticDenial"]),"RequireApproverJustification":stage["isApproverJustificationRequired"]==true,"EscalationEnabled":stage["isEscalationEnabled"]==true,"DaysBeforeEscalation":crate::collection_enrichment::days(&stage["durationBeforeEscalation"]),"PrimaryApprovers":labels("primaryApprovers"),"EscalationApprovers":labels("escalationApprovers")})
                    }).collect::<Vec<_>>();
                    policy["ApprovalStageCount"] = json!(stages.len());
                    policy["ApprovalStages"] = json!(stages);
                }
                for role in v["ResourceRoles"]
                    .as_array_mut()
                    .context("Package roles missing")?
                {
                    let id = text(role, "ResourceOriginId");
                    let facts = match text(role, "ResourceOriginSystem") {
                        "AadGroup" => {
                            if let Some(g) = self.get("groups", id) {
                                json!({"Status":"Complete","SourceId":"groups","ResourceId":id,"MemberCount":g["MemberCount"],"SubType":g["SubType"]})
                            } else {
                                unresolved_projection("groups", id)
                            }
                        }
                        "AadApplication" => {
                            if self.get("enterprise", id).is_some() {
                                self.app_users(id)?
                            } else {
                                unresolved_projection("enterprise", id)
                            }
                        }
                        _ => {
                            json!({"Status":"NotApplicable","Reason":"Non-directory resource; user reach not inferred"})
                        }
                    };
                    if role["ResourceOriginSystem"] == "AadGroup" {
                        role["ResourceSubType"] = facts["SubType"].clone();
                    }
                    issues.extend(array(&facts, "UnresolvedReferences").iter().cloned());
                    role["DependencyEnrichment"] = facts;
                }
            }
            _ => {}
        }
        if ["assignments", "provisioning", "packages"].contains(&source) {
            issues.sort_by_key(Value::to_string);
            issues.dedup();
            v["EnrichmentStatus"] = json!(if issues.is_empty() {
                "Complete"
            } else {
                "Partial"
            });
            v["UnresolvedReferences"] = json!(issues);
        }
        Ok(())
    }
}
