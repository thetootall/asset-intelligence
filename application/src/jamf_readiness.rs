//! Versioned Mac readiness policy, evaluated separately from collected facts.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
#[derive(Clone, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rules {
    #[serde(default)]
    pub version: u32,
    pub minimum_os: Option<String>,
    pub minimum_free_bytes: Option<u64>,
    pub maximum_inventory_age_hours: Option<u32>,
    #[serde(default)]
    pub require_managed: bool,
    #[serde(default)]
    pub require_filevault: bool,
    #[serde(default)]
    pub require_healthy_battery: bool,
    #[serde(default)]
    pub applications: BTreeMap<String, String>,
}
fn parts(v: &str) -> Option<Vec<u64>> {
    if v.is_empty() || v.len() > 80 {
        return None;
    }
    v.split('.')
        .map(|p| {
            if !p.is_empty() && p.bytes().all(|b| b.is_ascii_digit()) {
                p.parse().ok()
            } else {
                None
            }
        })
        .collect()
}
fn at_least(actual: &str, minimum: &str) -> Option<bool> {
    let mut a = parts(actual)?;
    let mut b = parts(minimum)?;
    let n = a.len().max(b.len());
    a.resize(n, 0);
    b.resize(n, 0);
    Some(a >= b)
}
impl Rules {
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.minimum_os.as_ref().is_none_or(|v| parts(v).is_some()),
            "OS baseline must be a numeric dotted version"
        );
        ensure!(
            self.maximum_inventory_age_hours
                .is_none_or(|v| (1..=8760).contains(&v))
                && self.applications.len() <= 100,
            "Invalid readiness bounds"
        );
        for (bundle, version) in &self.applications {
            ensure!(
                !bundle.is_empty() && bundle.len() <= 256 && parts(version).is_some(),
                "Application baseline requires a bundle ID and numeric dotted version"
            );
        }
        ensure!(
            self.version > 0
                || (self.minimum_os.is_none()
                    && self.minimum_free_bytes.is_none()
                    && self.maximum_inventory_age_hours.is_none()
                    && !self.require_managed
                    && !self.require_filevault
                    && !self.require_healthy_battery
                    && self.applications.is_empty()),
            "Readiness rules require an explicit nonzero version"
        );
        Ok(())
    }
    pub fn evaluate(&self, device: &Value, now: chrono::DateTime<chrono::Utc>) -> Value {
        let mut checks = Vec::new();
        let mut add = |name: &str, pass: Option<bool>| {
            checks.push(json!({"name":name,"status":match pass {Some(true)=>"Ready",Some(false)=>"Needs attention",None=>"Unknown"}}))
        };
        if let Some(v) = &self.minimum_os {
            add(
                "Operating system",
                device["OsVersion"].as_str().and_then(|a| at_least(a, v)),
            );
        }
        if let Some(v) = self.minimum_free_bytes {
            add(
                "Boot storage",
                device["FreeStorageSpaceInBytes"].as_u64().map(|a| a >= v),
            );
        }
        if let Some(v) = self.maximum_inventory_age_hours {
            add(
                "Inventory freshness",
                device["InventoryReportDate"]
                    .as_str()
                    .and_then(|s| chrono::DateTime::parse_from_rfc3339(s).ok())
                    .map(|t| {
                        let age = now - t.with_timezone(&chrono::Utc);
                        age.num_seconds() >= 0 && age <= chrono::Duration::hours(i64::from(v))
                    }),
            );
        }
        if self.require_managed {
            add("Jamf management", device["Managed"].as_bool());
        }
        if self.require_filevault {
            add("FileVault", device["IsEncrypted"].as_bool());
        }
        if self.require_healthy_battery {
            add(
                "Battery health",
                match device["BatteryHealth"].as_str() {
                    Some("NORMAL") => Some(true),
                    Some("SERVICE_RECOMMENDED" | "NON_GENUINE") => Some(false),
                    _ => None,
                },
            );
        }
        for (bundle, version) in &self.applications {
            let state = device["InstalledSoftware"].as_array().and_then(|apps| {
                let matches: Vec<_> = apps.iter().filter(|a| a["bundleId"] == *bundle).collect();
                if matches.is_empty() {
                    return Some(false);
                }
                let versions: Vec<_> = matches
                    .iter()
                    .map(|a| a["version"].as_str().and_then(|v| at_least(v, version)))
                    .collect();
                if versions.contains(&Some(true)) {
                    Some(true)
                } else if versions.contains(&None) {
                    None
                } else {
                    Some(false)
                }
            });
            add(&format!("Application {bundle}"), state);
        }
        if device["BatteryApplicability"] == "Not applicable" {
            for check in &mut checks {
                if check["name"] == "Battery health" {
                    check["status"] = json!("Not applicable");
                }
            }
        }
        let status = if checks.is_empty() {
            "Unknown"
        } else if checks.iter().any(|c| c["status"] == "Needs attention") {
            "Needs attention"
        } else if checks.iter().any(|c| c["status"] == "Unknown") {
            "Unknown"
        } else {
            "Ready"
        };
        json!({"status":status,"rule_version":self.version,"evaluated_at":now,"checks":checks,"basis":"Configured readiness policy; not a DEX or compliance score"})
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn numeric_versions_and_unknown_coverage() {
        assert_eq!(at_least("14.10", "14.9"), Some(true));
        assert_eq!(at_least("14.9", "14.10"), Some(false));
        assert_eq!(at_least("1.0.0", "1"), Some(true));
        assert_eq!(at_least("beta", "1"), None);
        let r = Rules {
            version: 1,
            require_filevault: true,
            require_managed: true,
            ..Default::default()
        };
        assert_eq!(
            r.evaluate(&json!({"Managed":false}), chrono::Utc::now())["status"],
            "Needs attention"
        );
        assert_eq!(
            r.evaluate(&json!({"Managed":true}), chrono::Utc::now())["status"],
            "Unknown"
        );
    }
}
