//! Entra device inventory and explicit registration associations, independent of Jamf.
use crate::{
    collection_contract::{array, text},
    graph::Graph,
};
use anyhow::{ensure, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};
pub const SOURCE: &str = "entra_devices";

pub async fn collect(
    graph: &mut Graph,
    id: &str,
    previous: Option<&Value>,
    changed: bool,
) -> Result<Value> {
    let mut record = previous.cloned().unwrap_or_else(|| json!({}));
    if changed || previous.is_none() {
        let raw=graph.get(&format!("devices/{id}?$select=id,deviceId,displayName,manufacturer,model,accountEnabled,operatingSystem,operatingSystemVersion,trustType,profileType,isCompliant,isManaged,managementType,mdmAppId,registrationDateTime,approximateLastSignInDateTime,onPremisesSyncEnabled,onPremisesLastSyncDateTime,extensionAttributes,physicalIds,systemLabels")).await?;
        ensure!(
            text(&raw, "id").eq_ignore_ascii_case(id),
            "Device response identity mismatch"
        );
        for (key, value) in raw
            .as_object()
            .ok_or_else(|| anyhow::anyhow!("Invalid device record"))?
        {
            if !key.starts_with('@') {
                let mut chars = key.chars();
                if let Some(first) = chars.next() {
                    record[format!("{}{}", first.to_uppercase(), chars.as_str())] = value.clone();
                }
            }
        }
    }
    let owners = graph
        .pages(&format!(
            "devices/{id}/registeredOwners?$select=id,displayName,userPrincipalName"
        ))
        .await?
        .0;
    let users = graph
        .pages(&format!(
            "devices/{id}/registeredUsers?$select=id,displayName,userPrincipalName"
        ))
        .await?
        .0;
    crate::collection_enrichment::relationships::project_complete_owners(
        &mut record,
        "registeredOwners",
        Some(&owners),
    );
    record["RegisteredOwners"] = json!(owners);
    record["RegisteredUsers"] = json!(users);
    validate(&record)?;
    Ok(record)
}
pub fn validate(record: &Value) -> Result<()> {
    uuid::Uuid::parse_str(text(record, "Id"))?;
    uuid::Uuid::parse_str(text(record, "DeviceId"))?;
    for field in ["RegisteredOwners", "RegisteredUsers"] {
        let rows = record[field]
            .as_array()
            .ok_or_else(|| anyhow::anyhow!("Device {field} missing"))?;
        let mut seen = BTreeSet::new();
        for row in rows {
            let id = uuid::Uuid::parse_str(text(row, "id"))?;
            ensure!(seen.insert(id), "Duplicate device relationship");
        }
    }
    Ok(())
}
pub fn associated_users(device: &Value) -> BTreeSet<String> {
    ["RegisteredUsers", "RegisteredOwners"]
        .iter()
        .flat_map(|field| array(device, field))
        .filter(|u| text(u, "@odata.type") == "#microsoft.graph.user")
        .filter_map(|u| uuid::Uuid::parse_str(text(u, "id")).ok())
        .map(|id| id.to_string())
        .collect()
}
/// Never substitute names, serial numbers, MDE IDs or an owner for a reported actor.
pub struct DeviceIndex<'a> {
    rows: BTreeMap<uuid::Uuid, Vec<&'a Value>>,
}
impl<'a> DeviceIndex<'a> {
    pub fn new(devices: &'a [Value]) -> Self {
        let mut rows: BTreeMap<uuid::Uuid, Vec<&Value>> = BTreeMap::new();
        for device in devices {
            if let Ok(id) = uuid::Uuid::parse_str(text(device, "DeviceId")) {
                if !id.is_nil() {
                    rows.entry(id).or_default().push(device);
                }
            }
        }
        Self { rows }
    }
    #[cfg(test)]
    pub fn link(&self, endpoint: &Value) -> Value {
        let mut result = endpoint.clone();
        self.link_in_place(&mut result);
        result
    }
    pub fn link_in_place(&self, result: &mut Value) {
        let id = uuid::Uuid::parse_str(text(result, "AadDeviceId")).ok();
        let matches = id
            .and_then(|id| self.rows.get(&id))
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        result["DeviceMatch"] = json!(match matches.len() {
            0 => "Unmatched",
            1 => "Entra device ID",
            _ => "Ambiguous",
        });
        if let [device] = matches {
            result["EntraDevice"] = json!({"object_id":device["Id"],"device_id":device["DeviceId"],"name":device["DisplayName"],"operating_system":device["OperatingSystem"],"trust_type":device["TrustType"],"is_managed":device["IsManaged"],"is_compliant":device["IsCompliant"]});
            let users = associated_users(device);
            let shared = text(device, "ProfileType").eq_ignore_ascii_case("Shared");
            result["DeviceAssociationStatus"] = json!(if shared {
                "Shared device; actor unknown"
            } else if users.len() == 1 {
                "Unique registration association"
            } else if users.is_empty() {
                "No registered user or owner"
            } else {
                "Ambiguous registered users/owners"
            });
            if text(result, "AccountObjectId").trim().is_empty()
                && text(result, "AccountUpn").trim().is_empty()
                && users.len() == 1
                && !shared
            {
                result["AssociatedUserId"] = json!(users.first());
                result["UserAssociationBasis"] =
                    json!("Device registration association; actor not reported");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    fn link(endpoint: &Value, devices: &[Value]) -> Value {
        DeviceIndex::new(devices).link(endpoint)
    }
    #[test]
    fn device_association_preserves_actor_uncertainty() {
        let user = "22222222-2222-4222-8222-222222222222";
        let device = "33333333-3333-4333-8333-333333333333";
        let d = json!({"Id":"44444444-4444-4444-8444-444444444444","DeviceId":device,"RegisteredUsers":[{"id":user,"@odata.type":"#microsoft.graph.user"}],"RegisteredOwners":[]});
        let e = json!({"AadDeviceId":device,"DeviceId":"mde-opaque-id"});
        assert_eq!(link(&e, std::slice::from_ref(&d))["AssociatedUserId"], user);
        let mut direct = e.clone();
        direct["AccountUpn"] = json!("unresolved@example.com");
        assert!(link(&direct, std::slice::from_ref(&d))["AssociatedUserId"].is_null());
        assert!(link(&e, &[d.clone(), d.clone()])["AssociatedUserId"].is_null());
        let mut shared_profile = d.clone();
        shared_profile["ProfileType"] = json!("Shared");
        assert!(link(&e, &[shared_profile])["AssociatedUserId"].is_null());
        let mut shared = d;
        shared["RegisteredOwners"] = json!([{"id":"55555555-5555-4555-8555-555555555555","@odata.type":"#microsoft.graph.user"}]);
        assert!(link(&e, &[shared])["AssociatedUserId"].is_null());
    }
}
