//! Canonical projections ported from the existing PowerShell collectors.
use crate::collection_contract::{array, text};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::{PgPool, Row};
use std::collections::BTreeMap;
use uuid::Uuid;

#[path = "graph_relationships.rs"]
pub(crate) mod relationships;

#[path = "directory_change_audit.rs"]
pub(crate) mod directory_audit;

/// Relationship reads don't advance the parent cursor. Materialize the outcome
/// (including unknowns) so interrupted hydration projects identical evidence.
pub(crate) async fn relationship_snapshots(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    source: &str,
    root: &std::path::Path,
    recipes: &[relationships::Recipe],
) -> Result<relationships::Snapshot> {
    let collection =
        relationships::collection(source).context("Unsupported Graph relationship source")?;
    let path = root.join(format!("{source}-graph-relationships-v1.json"));
    let saved: Option<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id=$2 AND partition_key='graph-relationships-v1'",
    ))
    .bind(run)
    .bind(source)
    .fetch_optional(pool)
    .await?;
    if let Some(hash) = saved {
        let bytes = std::fs::read(&path)?;
        ensure!(
            format!("{:x}", Sha256::digest(&bytes)) == hash,
            "Graph relationship snapshot hash mismatch"
        );
        return Ok(serde_json::from_slice(&bytes)?);
    }
    let mut snapshots = relationships::Snapshot::new();
    for recipe in recipes {
        let evidence = tokio::time::timeout(
            std::time::Duration::from_secs(240),
            graph.relationship_presence(collection, recipe),
        )
        .await;
        let evidence = match evidence {
            Ok(Ok(index)) => Some(index),
            _ => {
                eprintln!(
                    "[{source}] Graph relationship snapshot {} incomplete; publishing Unknown",
                    recipe.key()
                );
                None
            }
        };
        snapshots.insert(recipe.key().to_owned(), evidence);
    }
    let bytes = serde_json::to_vec(&snapshots)?;
    let temporary = path.with_extension("partial");
    {
        use std::io::Write;
        let mut file = std::fs::File::create(&temporary)?;
        file.write_all(&bytes)?;
        file.sync_all()?;
    }
    std::fs::rename(temporary, &path)?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,$2,'graph-relationships-v1',$3)",
    ))
    .bind(run)
    .bind(source)
    .bind(format!("{:x}", Sha256::digest(&bytes)))
    .execute(pool)
    .await?;
    Ok(snapshots)
}

pub async fn enterprise_inputs(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    run: Uuid,
    root: &std::path::Path,
) -> Result<Value> {
    let path = root.join("enterprise-enrichment.jsonl");
    if let Some(hash)=sqlx::query_scalar::<_,String>(&crate::tenants::sql("SELECT sha256 FROM collection.enrichment_partitions WHERE run_id=$1 AND source_id='enterprise' AND partition_key='authentication-audit'")).bind(run).fetch_optional(pool).await? {
        let bytes=std::fs::read(path)?;ensure!(format!("{:x}",Sha256::digest(&bytes))==hash,"Enterprise enrichment hash mismatch");return Ok(serde_json::from_slice(&bytes)?);
    }
    let accepted = sqlx::query(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='enterprise' AND collection='ApplicationRegistrations'"))
        .fetch_all(pool).await?;
    let mut registrations: BTreeMap<String, Value> = accepted
        .into_iter()
        .map(|row| {
            let data: Value = row.get("data");
            (text(&data, "id").to_owned(), data)
        })
        .collect();
    let cursor: Option<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT metadata->>'ApplicationRegistrationCursor' FROM source_documents WHERE id='enterprise'"))
        .fetch_one(pool).await?;
    let first = "applications/delta?$select=id,appId,displayName,signInAudience,web,spa,publicClient,identifierUris";
    let (delta, next) = match graph.pages(cursor.as_deref().unwrap_or(first)).await {
        Err(error)
            if cursor.is_some()
                && error
                    .downcast_ref::<crate::graph::GraphStatus>()
                    .is_some_and(|e| e.0 == 410) =>
        {
            registrations.clear();
            graph.pages(first).await?
        }
        result => result?,
    };
    ensure!(
        next.is_some(),
        "Application registration delta has no completed cursor"
    );
    if cursor.is_none() {
        registrations.clear();
    }
    let mut changed = std::collections::BTreeSet::new();
    let mut removed = std::collections::BTreeSet::new();
    for item in delta {
        let id = crate::collection_contract::guid(&item, "id")?;
        if item.get("@removed").is_some() {
            registrations.remove(&id);
            changed.remove(&id);
            removed.insert(id);
        } else {
            removed.remove(&id);
            changed.insert(id);
        }
    }
    for id in changed {
        let record = graph.get(&format!("applications/{id}?$select=id,appId,displayName,signInAudience,web,spa,publicClient,identifierUris")).await?;
        ensure!(
            crate::collection_contract::guid(&record, "id")? == id,
            "Registration identity mismatch"
        );
        registrations.insert(id, record);
    }
    // Never add bundled reads to an older frozen run. A completed enterprise
    // snapshot above wins on resume, including Unknown outcomes.
    let recipes = graph.registration_relationships.clone();
    let mut registration_snapshots = relationships::Snapshot::new();
    for recipe in recipes.iter().flatten() {
        let rows = tokio::time::timeout(
            std::time::Duration::from_secs(240),
            graph.relationship_presence("applications", recipe),
        )
        .await;
        let rows = match rows {
            Ok(Ok(rows)) => Some(rows),
            _ => {
                eprintln!(
                    "[enterprise] Registration relationship {} unavailable; publishing Unknown",
                    recipe.key()
                );
                None
            }
        };
        registration_snapshots.insert(recipe.key().to_owned(), rows);
    }
    let mut apps = BTreeMap::new();
    for (object_id, record) in &mut registrations {
        if let Some(recipes) = &recipes {
            relationships::project(record, object_id, &[], &Default::default());
            for recipe in recipes {
                relationships::project_named_snapshot(
                    record,
                    recipe.key(),
                    registration_snapshots
                        .get(recipe.key())
                        .and_then(Option::as_ref)
                        .and_then(|rows| rows.get(object_id)),
                    true,
                );
            }
        }
        let id = crate::collection_contract::guid(record, "appId")?;
        ensure!(
            apps.insert(id, record.clone()).is_none(),
            "Duplicate registration AppId"
        );
    }
    let end: chrono::DateTime<Utc> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT created_at FROM collection.runs WHERE id=$1",
    ))
    .bind(run)
    .fetch_one(pool)
    .await?;
    let covered:Option<chrono::DateTime<Utc>>=sqlx::query_scalar(&crate::tenants::sql("SELECT max(window_end) FROM collection.coverage WHERE source_id='enterprise' AND scope='audit'")).fetch_one(pool).await?;
    let start = covered
        .unwrap_or(end - chrono::Duration::days(30))
        .max(end - chrono::Duration::days(30));
    // Reuse the sign-in collector's whole-second UTC envelope. Graph query
    // timestamps must not contain an unescaped '+' or nanosecond precision.
    let (query_start, query_end) = crate::collection_activity::graph_bounds(start, end);
    let mut query =
        reqwest::Url::parse("https://graph.microsoft.com/v1.0/auditLogs/directoryAudits")?;
    query.query_pairs_mut().append_pair("$filter", &format!("category eq 'ApplicationManagement' and activityDateTime ge {} and activityDateTime le {}",query_start.to_rfc3339_opts(chrono::SecondsFormat::Secs,true),query_end.to_rfc3339_opts(chrono::SecondsFormat::Secs,true))).append_pair("$orderby", "activityDateTime desc");
    let events = graph
        .pages(&format!(
            "auditLogs/directoryAudits?{}",
            query.query().unwrap()
        ))
        .await?
        .0;
    let mut audit: BTreeMap<String, Value> = BTreeMap::new();
    for event in events {
        let at = DateTime::parse_from_rfc3339(text(&event, "activityDateTime"))
            .context("Audit timestamp missing")?;
        ensure!(
            at >= query_start && at <= query_end,
            "Audit timestamp outside requested interval"
        );
        if at < start || at >= end {
            continue;
        }
        for target in array(&event, "targetResources") {
            let id = text(target, "id").to_lowercase();
            if id.is_empty() {
                continue;
            }
            if audit
                .get(&id)
                .and_then(|v| v.as_str())
                .and_then(|v| DateTime::parse_from_rfc3339(v).ok())
                .is_none_or(|old| at > old)
            {
                audit.insert(id, event["activityDateTime"].clone());
            }
        }
    }
    let value = json!({"registrations":apps,"RegistrationCursor":next,"RegistrationRemovals":removed,"audit":audit,"AuditWindowStart":start,"AuditWindowEnd":end,"AuditGap":covered.filter(|at| *at < start).map(|at| json!({"start":at,"end":start,"reason":"Outside upstream audit availability; not accepted as empty"}))});
    let mut bytes = serde_json::to_vec(&value)?;
    bytes.push(b'\n');
    use std::io::Write;
    let mut file = std::fs::File::create(&path)?;
    file.write_all(&bytes)?;
    file.sync_all()?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,'enterprise','authentication-audit',$2)")).bind(run).bind(format!("{:x}",Sha256::digest(&bytes))).execute(pool).await?;
    Ok(value)
}
pub fn enterprise(data: &mut Value, inputs: &Value) -> Result<()> {
    let appid = text(data, "AppId").to_owned();
    let spid = text(data, "ServicePrincipalId").to_owned();
    let registration = &inputs["registrations"][&appid];
    let mut uris = std::collections::BTreeSet::new();
    for field in ["web", "spa", "publicClient"] {
        for uri in array(&registration[field], "redirectUris") {
            if let Some(s) = uri.as_str() {
                uris.insert(s.to_owned());
            }
        }
    }
    data["OidcRedirectUris"] = json!(uris.iter().cloned().collect::<Vec<_>>().join(";"));
    data["OidcConfigurationSource"] = json!(if registration.is_null() {
        "No owned application registration in this tenant"
    } else {
        "Microsoft Graph application registration redirect URIs"
    });
    data["ApplicationRegistrationId"] = registration["id"].clone();
    data["SsoType"] = json!(match text(data, "PreferredSingleSignOnMode") {
        "saml" => "SAML",
        "password" => "Password",
        "oidc" => "OpenID Connect / OAuth 2.0",
        _ =>
            if data["ServicePrincipalType"] == "ManagedIdentity" {
                "Managed identity"
            } else if !uris.is_empty() {
                "OpenID Connect / OAuth 2.0"
            } else {
                "Not configured / unknown"
            },
    });
    let latest = [
        inputs["audit"][&spid].as_str(),
        inputs["audit"][text(registration, "id")].as_str(),
        data["LastChangedDateTime"].as_str(),
    ]
    .into_iter()
    .flatten()
    .filter_map(|s| {
        DateTime::parse_from_rfc3339(s)
            .ok()
            .map(|at| (at, s.to_owned()))
    })
    .max_by_key(|(at, _)| *at)
    .map(|(_, s)| json!(s))
    .unwrap_or(Value::Null);
    data["LastChangedDateTime"] = latest;
    data["LastChangedTimestampSource"]=json!("Last observed ApplicationManagement audit event for service principal or owned registration; bounded by Graph retention");
    data["AuthenticationCollectionStatus"] = json!("Complete");
    data["AuditCollectionStatus"] = json!("Complete within Graph retention");
    Ok(())
}
fn thumbprint(encoded: &str) -> Value {
    // Certificate customKeyIdentifier is base64, not the DER certificate itself.
    let alphabet = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut bits = 0u32;
    let mut count = 0;
    let mut bytes = Vec::new();
    for c in encoded.bytes().take_while(|c| *c != b'=') {
        let Some(n) = alphabet.iter().position(|x| *x == c) else {
            return Value::Null;
        };
        bits = (bits << 6) | n as u32;
        count += 6;
        if count >= 8 {
            count -= 8;
            bytes.push((bits >> count) as u8);
            bits &= (1 << count) - 1;
        }
    }
    if bytes.is_empty() {
        Value::Null
    } else {
        json!(bytes.iter().map(|b| format!("{b:02X}")).collect::<String>())
    }
}
pub fn saml(data: &mut Value, raw: &Value) -> Result<()> {
    let certs=raw["keyCredentials"].as_array().context("SAML certificate metadata missing")?.iter().map(|c|json!({"KeyId":c["keyId"],"DisplayName":c["displayName"],"CustomKeyIdentifier":c["customKeyIdentifier"],"Thumbprint":thumbprint(text(c,"customKeyIdentifier")),"Type":c["type"],"Usage":c["usage"],"StartDateTime":c["startDateTime"],"EndDateTime":c["endDateTime"]})).collect::<Vec<_>>();
    let earliest = certs
        .iter()
        .filter_map(|c| c["EndDateTime"].as_str())
        .map(|s| DateTime::parse_from_rfc3339(s).map(|d| (d, s)))
        .collect::<std::result::Result<Vec<_>, _>>()?
        .into_iter()
        .min_by_key(|(d, _)| *d)
        .map(|(_, s)| json!(s))
        .unwrap_or(Value::Null);
    data["SamlEntityIds"] = json!(array(raw, "servicePrincipalNames")
        .iter()
        .filter_map(Value::as_str)
        .filter(|s| *s != text(data, "AppId"))
        .collect::<Vec<_>>()
        .join(";"));
    data["SamlReplyUrls"] = json!(array(raw, "replyUrls")
        .iter()
        .filter_map(Value::as_str)
        .collect::<Vec<_>>()
        .join(";"));
    for (dest, src) in [
        ("SamlSignOnUrl", "loginUrl"),
        ("SamlLogoutUrl", "logoutUrl"),
        ("SamlMetadataUrl", "samlMetadataUrl"),
    ] {
        data[dest] = raw[src].clone();
    }
    data["SamlRelayState"] = raw["samlSingleSignOnSettings"]["relayState"].clone();
    data["SamlCertificateCount"] = json!(certs.len());
    data["SamlCertificates"] = json!(certs);
    data["SamlCertificateEarliestExpiryDateTime"] = earliest.clone();
    data["SamlCertificateStatus"] = json!(if certs.is_empty() {
        "No certificate credentials returned"
    } else if earliest
        .as_str()
        .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        .is_some_and(|at| at < Utc::now())
    {
        "Contains expired certificate credential(s)"
    } else {
        "Certificate credential metadata retrieved"
    });
    data["SamlConfigurationSource"] = json!("Microsoft Graph servicePrincipal");
    data["SamlConfigurationError"] = Value::Null;
    Ok(())
}

pub fn manager(user: &mut Value) {
    let value = user
        .as_object()
        .into_iter()
        .flatten()
        .filter_map(|(k, v)| {
            let level = k
                .strip_prefix("WorkdayManagementChain")?
                .parse::<u32>()
                .ok()?;
            let text = v.as_str()?.trim();
            if text.is_empty() || text == "no-mgmt-chain" {
                None
            } else {
                Some((level, text.to_owned()))
            }
        })
        .max_by_key(|(level, _)| *level)
        .map(|(_, s)| s)
        .unwrap_or_default();
    user["Manager"] = json!(value);
}
pub fn governance(id: &str, inputs: &crate::collection_contract::Inputs) -> Result<Value> {
    let mut linked = Vec::new();
    let mut entitled = std::collections::BTreeSet::new();
    let mut kind = None;
    for p in inputs.values("packages") {
        let roles = array(p, "ResourceRoles")
            .iter()
            .filter(|r| text(r, "ResourceOriginId") == id)
            .collect::<Vec<_>>();
        if roles.is_empty() {
            continue;
        }
        for r in roles {
            let origin = text(r, "ResourceOriginSystem");
            ensure!(
                kind.is_none_or(|k| k == origin),
                "Conflicting resource origin systems"
            );
            kind = Some(origin);
        }
        linked.push(json!({"Id":p["Id"],"DisplayName":p["DisplayName"]}));
        for a in array(p, "Assignments") {
            if active_assignment(a)? && !a["TargetObjectId"].is_null() {
                entitled.insert(text(a, "TargetObjectId").to_lowercase());
            }
        }
    }
    let group = kind == Some("AadGroup");
    let dependency = if group { "groups" } else { "enterprise" };
    let raw = inputs.get(dependency, id);
    let reach = if !group && raw.is_some() {
        inputs.app_users(id)?
    } else {
        json!({})
    };
    let issues = if raw.is_none() {
        vec![crate::collection_contract::unresolved(
            dependency,
            id,
            "Governance resource is absent from the accepted prerequisite generation",
        )]
    } else {
        array(&reach, "UnresolvedReferences").to_vec()
    };
    if !issues.is_empty() {
        return Ok(
            json!({"ResourceId":id,"DisplayName":raw.map(|r|r["DisplayName"].clone()).unwrap_or(json!(id)),"ResourceType":if group{"Group"}else{"Application"},"OriginSystem":kind,"Members":null,"MemberCount":null,"GovernedCount":null,"UngovernedCount":null,"MemberFetchNote":"Unresolved prerequisite: membership and governance counts are unknown","EnrichmentStatus":"Unresolved","UnresolvedReferences":issues,"AccessPackages":linked.iter().map(|p|p["DisplayName"].clone()).collect::<Vec<_>>(),"AccessPackageIds":linked.iter().map(|p|p["Id"].clone()).collect::<Vec<_>>(),"PackageLinks":linked}),
        );
    }
    let raw = raw.context("Governance prerequisite classification failed")?;
    let mut members = if group {
        array(raw, "Members").to_vec()
    } else {
        array(&reach,"UserIds").iter().filter_map(Value::as_str).map(|uid|inputs.get("users",uid).cloned().unwrap_or_else(||json!({"Id":uid,"DisplayName":uid,"UserPrincipalName":null,"DirectoryScope":"Outside enabled user inventory"}))).collect::<Vec<_>>()
    };
    for m in &mut members {
        m["Governed"] = json!(entitled.contains(&text(m, "Id").to_lowercase()));
    }
    members.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
    linked.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
    let governed = members.iter().filter(|m| m["Governed"] == true).count();
    Ok(
        json!({"ResourceId":id,"DisplayName":raw["DisplayName"],"Description":raw["Description"],"ResourceType":if group{"Group"}else{"Application"},"SubType":raw["SubType"],"OriginSystem":kind,"MemberCount":members.len(),"GovernedCount":governed,"UngovernedCount":members.len()-governed,"MemberFetchNote":"","AccessPackages":linked.iter().map(|p|p["DisplayName"].clone()).collect::<Vec<_>>(),"AccessPackageIds":linked.iter().map(|p|p["Id"].clone()).collect::<Vec<_>>(),"PackageLinks":linked,"Members":members,"EnrichmentStatus":"Complete","UnresolvedReferences":[],"GovernanceBasis":"Delivered, currently valid package assignments matched by target object ID and package resource ID"}),
    )
}
pub fn job_schema(job: &mut Value) -> Result<()> {
    let rules = job["Schema"]["synchronizationRules"]
        .as_array()
        .context("Synchronization schema missing rules")?;
    let mut objects = 0;
    let mut attributes = 0;
    for rule in rules {
        for object in rule["objectMappings"]
            .as_array()
            .context("Synchronization rule missing object mappings")?
        {
            objects += 1;
            attributes += object["attributeMappings"]
                .as_array()
                .context("Object mapping missing attribute mappings")?
                .len();
        }
    }
    job["SynchronizationRuleCount"] = json!(rules.len());
    job["ObjectMappingCount"] = json!(objects);
    job["AttributeMappingCount"] = json!(attributes);
    job["SchemaReadError"] = Value::Null;
    Ok(())
}
pub fn days(v: &Value) -> Value {
    v.as_str()
        .and_then(|s| s.strip_prefix('P'))
        .and_then(|s| s.strip_suffix('D'))
        .and_then(|s| s.parse::<i64>().ok())
        .map(|n| json!(n))
        .unwrap_or(Value::Null)
}
pub fn active_assignment(a: &Value) -> Result<bool> {
    if !text(a, "State").eq_ignore_ascii_case("delivered") {
        return Ok(false);
    }
    let now = Utc::now();
    for (path, start) in [
        ("/Schedule/startDateTime", true),
        ("/Schedule/expiration/endDateTime", false),
        ("/ExpiredDateTime", false),
    ] {
        if let Some(s) = a
            .pointer(path)
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
        {
            let at = DateTime::parse_from_rfc3339(s)
                .context("Invalid entitlement validity timestamp")?;
            if (start && at > now) || (!start && at <= now) {
                return Ok(false);
            }
        }
    }
    Ok(true)
}
pub async fn package(graph: &mut crate::graph::Graph, id: &str, data: &mut Value) -> Result<()> {
    let root = "identityGovernance/entitlementManagement";
    let profile = graph
        .get(&format!("{root}/accessPackages/{id}?$expand=catalog"))
        .await?;
    ensure!(text(&profile, "id") == id, "Package identity mismatch");
    for (to, from) in [
        ("DisplayName", "displayName"),
        ("Description", "description"),
        ("IsHidden", "isHidden"),
    ] {
        data[to] = profile[from].clone();
    }
    data["CatalogId"] = profile["catalog"]["id"].clone();
    data["CatalogDisplayName"] = profile["catalog"]["displayName"].clone();
    let roles = graph
        .pages(&format!(
            "{root}/accessPackages/{id}/resourceRoleScopes?$expand=role($expand=resource),scope"
        ))
        .await?
        .0;
    let mut roles:Vec<Value>=roles.into_iter().map(|r|json!({"Id":r["id"],"RoleDisplayName":r["role"]["displayName"],"RoleDescription":r["role"]["description"],"RoleOriginId":r["role"]["originId"],"ResourceDisplayName":r["role"]["resource"]["displayName"],"ResourceDescription":r["role"]["resource"]["description"],"ResourceType":r["role"]["resource"]["resourceType"],"ResourceSubType":null,"ResourceOriginId":r["role"]["resource"]["originId"],"ResourceOriginSystem":r["role"]["resource"]["originSystem"],"ResourceId":r["role"]["resource"]["id"],"Scope":r["scope"],"Raw":r})).collect();
    roles.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
    data["ResourceRoles"] = json!(roles);
    let assignments=graph.pages(&format!("{root}/assignments?$filter=accessPackage/id eq '{id}'&$expand=target,accessPackage,assignmentPolicy")).await?.0;
    let mut shaped = Vec::new();
    for raw in assignments {
        ensure!(
            raw["target"].is_object(),
            "Entitlement target expansion missing"
        );
        ensure!(
            raw["target"].get("objectId").is_some(),
            "Entitlement target objectId not returned"
        );
        let mut a = json!({"Id":raw["id"],"AccessPackageId":raw["accessPackage"]["id"],"AssignmentPolicyId":raw["assignmentPolicy"]["id"],"TargetObjectId":raw["target"]["objectId"],"TargetType":raw["target"]["subjectType"],"DisplayName":raw["target"]["displayName"],"UserPrincipalName":raw["target"]["principalName"],"State":raw["state"],"Status":raw["status"],"Schedule":raw["schedule"],"ExpiredDateTime":raw["expiredDateTime"],"Raw":raw});
        a["Active"] = json!(active_assignment(&a)?);
        a["TargetResolution"] = json!(if a["TargetObjectId"].is_null() {
            "Not yet a directory object"
        } else {
            "Directory object ID"
        });
        shaped.push(a);
    }
    shaped.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
    let policies = graph
        .pages(&format!(
            "{root}/assignmentPolicies?$filter=accessPackage/id eq '{id}'&$expand=accessPackage"
        ))
        .await?
        .0;
    let mut normalized = Vec::new();
    for p in policies {
        let stages = p["requestApprovalSettings"]["stages"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let active = shaped
            .iter()
            .filter(|a| a["AssignmentPolicyId"] == p["id"] && a["Active"] == true)
            .count();
        normalized.push(json!({"Id":p["id"],"AccessPackageId":p["accessPackage"]["id"],"DisplayName":p["displayName"],"Description":p["description"],"CreatedDateTime":p["createdDateTime"],"ModifiedDateTime":p["modifiedDateTime"],"ActiveAssignments":active,"AllowedTargetScope":p["allowedTargetScope"],"RequestorsCanSelfRequest":p["requestorSettings"]["enableTargetsToSelfAddAccess"]==true || p["requestorSettings"]["enableTargetsCanSelfRequest"]==true,"RequireRequestorJustification":p["requestorSettings"]["isRequestorJustificationRequired"]==true,"ApprovalRequired":p["requestApprovalSettings"]["isApprovalRequiredForAdd"]==true,"ApprovalStageCount":stages.len(),"ApprovalStages":stages,"ReviewEnabled":p["reviewSettings"]["isEnabled"]==true,"ReviewFrequencyDays":p["reviewSettings"]["schedule"]["recurrence"]["pattern"]["interval"],"ExpirationBehavior":p["expiration"]["type"],"ExpirationDays":days(&p["expiration"]["duration"]),"ExpirationEndDate":p["expiration"]["endDateTime"],"Raw":p}));
    }
    normalized.sort_by(|a, b| text(a, "Id").cmp(text(b, "Id")));
    data["AssignmentPolicies"] = json!(normalized);
    data["Assignments"] = json!(shaped);
    data["AssignmentCount"] = json!(array(data, "Assignments")
        .iter()
        .filter(|a| a["Active"] == true)
        .count());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn certificates_and_entitlement_validity_preserve_original_meaning() {
        let mut data = json!({"AppId":"app"});
        saml(&mut data,&json!({"keyCredentials":[{"customKeyIdentifier":"AQID/w==","endDateTime":"2000-01-01T00:00:00Z"}],"servicePrincipalNames":["app","entity"],"replyUrls":["https://example.invalid/saml"]})).unwrap();
        assert_eq!(data["SamlCertificates"][0]["Thumbprint"], "010203FF");
        assert_eq!(
            data["SamlCertificateStatus"],
            "Contains expired certificate credential(s)"
        );
        assert_eq!(data["SamlEntityIds"], "entity");
        assert!(!active_assignment(
            &json!({"State":"delivered","ExpiredDateTime":"2000-01-01T00:00:00Z"})
        )
        .unwrap());
        assert!(!active_assignment(&json!({"State":"delivering"})).unwrap());
        assert!(active_assignment(&json!({"State":"delivered"})).unwrap());
        assert!(
            active_assignment(&json!({"State":"delivered","ExpiredDateTime":"invalid"})).is_err()
        );
    }
    #[test]
    fn manager_uses_last_populated_numeric_level_and_clears_old_value() {
        let mut u = json!({"Manager":"stale","WorkdayManagementChain2":"two","WorkdayManagementChain10":"ten","WorkdayManagementChain11":"no-mgmt-chain"});
        manager(&mut u);
        assert_eq!(u["Manager"], "ten");
        let mut u = json!({"Manager":"stale"});
        manager(&mut u);
        assert_eq!(u["Manager"], "");
    }
    #[test]
    fn schema_counts_nested_mappings_and_rejects_missing_shape() {
        let mut j = json!({"Schema":{"synchronizationRules":[{"objectMappings":[{"attributeMappings":[{},{}]}]}]}});
        job_schema(&mut j).unwrap();
        assert_eq!(j["AttributeMappingCount"], 2);
        assert!(job_schema(&mut json!({"Schema":{}})).is_err());
    }
}
