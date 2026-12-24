//! Source-preserving releases, device installations and supporting evidence.
use crate::{collection_contract::text, graph::Graph};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, BTreeSet};

pub const COLLECTIONS: &[&str] = &[
    "SoftwareReleases",
    "SoftwareInstallations",
    "SoftwareEvidence",
];
pub fn key(value: &Value) -> String {
    format!("{:x}", Sha256::digest(value.to_string().as_bytes()))
}
fn clean(value: &str) -> String {
    value.trim().to_lowercase()
}
fn nullable(value: &str) -> Value {
    if value.trim().is_empty() {
        Value::Null
    } else {
        json!(value.trim())
    }
}

/// Product IDs are not unique rows: retain different evidence, collapse exact replays.
pub fn accept(rows: &[Value], seen: &mut BTreeSet<String>, output: &mut Vec<Value>) -> Result<()> {
    for row in rows {
        ensure!(
            row.is_object() && !text(row, "id").is_empty(),
            "Software record missing upstream identity"
        );
        if seen.insert(key(row)) {
            ensure!(
                output.len() < 50000,
                "Device software partition exceeds 50,000 records"
            );
            output.push(row.clone());
        }
    }
    Ok(())
}

/// Current inventory is an object snapshot, not historical file telemetry.
pub async fn defender_snapshot(graph: &mut Graph, id: &str) -> Result<Vec<Value>> {
    crate::device_inventory::valid_id(crate::device_inventory::DEFENDER, id)?;
    let query = format!(
        r#"let inventory = DeviceTvmSoftwareInventory
| where DeviceId == '{id}'
| project DeviceId,SoftwareVendor,SoftwareName,SoftwareVersion,OSPlatform,OSArchitecture,ProductCodeCpe;
let evidence = DeviceTvmSoftwareEvidenceBeta
| where DeviceId == '{id}'
| project DeviceId,SoftwareVendor,SoftwareName,SoftwareVersion,RegistryPaths,DiskPaths,LastSeenTime;
inventory | join kind=leftouter evidence on DeviceId,SoftwareVendor,SoftwareName,SoftwareVersion
| project DeviceId,SoftwareVendor,SoftwareName,SoftwareVersion,OSPlatform,OSArchitecture,ProductCodeCpe,RegistryPaths,DiskPaths,LastSeenTime"#
    );
    let result = graph.hunt(&query, "P1D").await?;
    let rows = result["results"]
        .as_array()
        .context("Software inventory hunting results missing")?;
    ensure!(
        rows.len() < 50000 && result.get("@odata.nextLink").is_none(),
        "Software snapshot may be truncated"
    );
    for row in rows {
        ensure!(
            text(row, "DeviceId") == id && !text(row, "SoftwareName").is_empty(),
            "Software snapshot device/name mismatch"
        );
        for field in ["DiskPaths", "RegistryPaths"] {
            ensure!(
                row[field].is_null()
                    || row[field]
                        .as_array()
                        .is_some_and(|a| a.iter().all(Value::is_string)),
                "Invalid software evidence paths"
            );
        }
    }
    Ok(rows.clone())
}

pub fn model(source: &str, device: &Value) -> Result<Value> {
    let defender = source == crate::device_inventory::DEFENDER;
    let jamf = source == crate::jamf::SOURCE;
    let inventory_id = text(device, "Id");
    let collected = &device["SoftwareCollectedAt"];
    let snapshot = device["SoftwareInventory"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    let mut releases = BTreeMap::new();
    let mut installations = BTreeMap::new();
    let mut evidence = BTreeMap::new();
    let mut observations = Vec::new();
    for row in &snapshot {
        observations.push(json!({"native":row,"name":row["SoftwareName"],"publisher":row["SoftwareVendor"],"version":row["SoftwareVersion"],"platform":row["OSPlatform"],"architecture":row["OSArchitecture"],"upstream_id":row["ProductCodeCpe"],"kind":"Defender software inventory"}));
    }
    for row in device["InstalledSoftware"]
        .as_array()
        .context("Installed software missing")?
    {
        let (name, publisher) = if defender {
            (text(row, "name"), text(row, "vendor"))
        } else {
            (text(row, "displayName"), text(row, "publisher"))
        };
        // Product API metadata cannot select one version when TVM reports several.
        let matched_product = if defender {
            snapshot.iter().find(|s| {
                clean(text(s, "SoftwareName")) == clean(name)
                    && clean(text(s, "SoftwareVendor")) == clean(publisher)
            })
        } else {
            None
        };
        let product_only = matched_product.is_some();
        let source_platform = if defender {
            matched_product
                .map(|s| &s["OSPlatform"])
                .unwrap_or(&device["OsPlatform"])
        } else {
            &row["platform"]
        };
        observations.push(json!({"native":row,"name":name,"publisher":publisher,"version":row["version"],"platform":source_platform,"architecture":if jamf {&device["Architecture"]}else{&Value::Null},"upstream_id":if jamf {&row["productIdentity"]}else{&row["id"]},"installation_key":row["id"],"build":if jamf {&row["cfBundleVersion"]}else{&Value::Null},"kind":if jamf {"Jamf installed application"}else if defender {"Defender product metadata"}else{"Intune detected application"},"product_only":product_only}));
    }
    for obs in observations {
        let native = &obs["native"];
        let name = text(&obs, "name");
        let publisher = text(&obs, "publisher");
        let version = nullable(text(&obs, "version"));
        let platform = nullable(text(&obs, "platform"));
        let architecture = nullable(text(&obs, "architecture"));
        // Cross-source matching is conservative: exact normalized publisher/name/platform
        // and an explicit version. Unknown releases remain source-specific.
        let product_id = key(&json!([
            clean(publisher),
            clean(name),
            platform.as_str().map(clean),
            if publisher.is_empty() || name.is_empty() {
                json!([source, obs["upstream_id"]])
            } else {
                Value::Null
            }
        ]));
        let release_id = key(&json!([
            product_id,
            if jamf {
                json!([version, obs["build"]])
            } else {
                version.clone()
            },
            architecture,
            if version.is_null() || publisher.is_empty() || name.is_empty() {
                json!([source, obs["upstream_id"]])
            } else {
                Value::Null
            }
        ]));
        let mut common = json!({"product_id":product_id,"release_id":release_id,"name":nullable(name),"publisher":nullable(publisher),"version":version,"platform":platform,"architecture":architecture,"source":source,"source_priority":if defender {1}else{2},"inventory_id":inventory_id,"device_id":device["EntraObjectId"],"device_name":if defender {&device["ComputerDnsName"]}else{&device["DeviceName"]},"collected_at":collected});
        if jamf {
            common["bundle_id"] = obs["native"]["bundleId"].clone();
            common["build_version"] = obs["build"].clone();
        }
        let product_only = obs["product_only"] == true;
        let installation_id = key(&json!([
            source,
            inventory_id,
            release_id,
            if jamf {
                &obs["installation_key"]
            } else {
                &obs["upstream_id"]
            }
        ]));
        if !product_only {
            let mut release = common.clone();
            release["id"] = json!(release_id);
            releases.insert(release_id.clone(), release);
            let mut installation = common.clone();
            installation["id"] = json!(installation_id);
            installation["upstream_id"] = obs["upstream_id"].clone();
            installation["identity_basis"]=json!("Source-reported device/product/release association; separate physical installations are not inferred");
            installations.insert(installation_id.clone(), installation);
        }
        let mut add = |kind: &str, location: Value, raw: Value| -> Result<()> {
            let id = key(&json!([source, inventory_id, kind, location, raw]));
            let mut item = common.clone();
            item["id"] = json!(id);
            item["kind"] = json!(kind);
            item["path"] = location;
            item["installation_id"] = if product_only {
                Value::Null
            } else {
                json!(installation_id)
            };
            if product_only {
                item["release_id"] = Value::Null;
            }
            item["raw"] = raw;
            item["sha1"] = Value::Null;
            item["sha256"] = Value::Null;
            item["observed_at"] = native
                .get("LastSeenTime")
                .cloned()
                .filter(|v| v.as_str().is_some_and(|s| !s.is_empty()))
                .unwrap_or_else(|| collected.clone());
            item["basis"] = json!(if product_only {
                "Product-level metadata; no version inferred"
            } else {
                "Reported installation evidence"
            });
            ensure!(
                evidence.len() < 100000,
                "Device software evidence exceeds 100,000 observations"
            );
            evidence.insert(id, item);
            Ok(())
        };
        add(
            text(&obs, "kind"),
            if jamf {
                native["path"].clone()
            } else {
                Value::Null
            },
            native.clone(),
        )?;
        for (field, kind) in [
            ("RegistryPaths", "Registry installation evidence"),
            ("DiskPaths", "Disk installation evidence"),
        ] {
            for path in native[field].as_array().into_iter().flatten() {
                if path.as_str().is_some_and(|p| !p.is_empty()) {
                    add(
                        kind,
                        path.clone(),
                        json!({"path":path,"source_record":native}),
                    )?;
                }
            }
        }
    }
    Ok(
        json!({"SoftwareReleases":releases.into_values().collect::<Vec<_>>(),"SoftwareInstallations":installations.into_values().collect::<Vec<_>>(),"SoftwareEvidence":evidence.into_values().collect::<Vec<_>>()}),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn same_product_id_retains_metadata_variants_and_exact_replays_collapse() {
        let a = json!({"id":"edge","name":"edge","isNormalized":true});
        let b = json!({"id":"edge","name":"edge","isNormalized":false});
        let mut seen = BTreeSet::new();
        let mut out = vec![];
        accept(&[a.clone(), a, b], &mut seen, &mut out).unwrap();
        assert_eq!(out.len(), 2);
        assert!(accept(&[json!({"name":"missing"})], &mut seen, &mut out).is_err());
    }
    #[test]
    fn mac_without_intune_has_versions_paths_and_product_level_metadata() {
        let device = json!({"Id":"mde","EntraObjectId":"entra","OsPlatform":"macOS","SoftwareCollectedAt":"2026-11-10T00:00:00Z","InstalledSoftware":[{"id":"edge","name":"edge","vendor":"microsoft","isNormalized":true},{"id":"edge","name":"edge","vendor":"microsoft","isNormalized":false}],"SoftwareInventory":[{"SoftwareName":"edge","SoftwareVendor":"microsoft","SoftwareVersion":"1","OSPlatform":"macOS","DiskPaths":["/Applications/Edge.app"]},{"SoftwareName":"edge","SoftwareVendor":"microsoft","SoftwareVersion":"2","OSPlatform":"macOS","DiskPaths":["/Applications/Edge Beta.app"]}]});
        let m = model(crate::device_inventory::DEFENDER, &device).unwrap();
        assert_eq!(m["SoftwareReleases"].as_array().unwrap().len(), 2);
        assert_eq!(m["SoftwareInstallations"].as_array().unwrap().len(), 2);
        let e = m["SoftwareEvidence"].as_array().unwrap();
        assert_eq!(e.len(), 6);
        assert_eq!(
            e.iter().filter(|v| v["installation_id"].is_null()).count(),
            2
        );
        assert!(e.iter().all(|v| v["sha256"].is_null()));
        let mut changed = device.clone();
        changed["InstalledSoftware"][0]["weaknesses"] = json!(99);
        assert_eq!(
            model(crate::device_inventory::DEFENDER, &changed).unwrap()["SoftwareInstallations"],
            m["SoftwareInstallations"]
        );
    }
    #[test]
    fn intune_releases_and_unknown_versions_are_distinct() {
        let d = json!({"Id":"intune","InstalledSoftware":[{"id":"a","displayName":"App","publisher":"Vendor","version":"1"},{"id":"b","displayName":"App","publisher":"Vendor","version":"2"},{"id":"c","displayName":"App","publisher":"Vendor"}]});
        let m = model(crate::device_inventory::INTUNE, &d).unwrap();
        assert_eq!(m["SoftwareReleases"].as_array().unwrap().len(), 3);
        assert_eq!(m["SoftwareEvidence"].as_array().unwrap().len(), 3);
    }
}
