//! Optional hardware/security inventories using the shared object-partition worker.
use crate::{
    collection_contract::{text, Inputs},
    graph::Graph,
};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::BTreeSet;

pub const INTUNE: &str = "intune_devices";
pub const DEFENDER: &str = "defender_devices";
pub const SOURCES: &[&str] = &[INTUNE, DEFENDER, crate::jamf::SOURCE];
const INTUNE_FIELDS: &str = "id,deviceName,deviceCategoryDisplayName,azureADDeviceId,manufacturer,model,serialNumber,userId,userPrincipalName,userDisplayName,emailAddress,managedDeviceOwnerType,enrolledDateTime,lastSyncDateTime,operatingSystem,osVersion,complianceState,managementAgent,isEncrypted,totalStorageSpaceInBytes,freeStorageSpaceInBytes,physicalMemoryInBytes";

pub fn is_source(source: &str) -> bool {
    SOURCES.contains(&source)
}
pub fn valid_id(source: &str, id: &str) -> Result<()> {
    if source == crate::jamf::SOURCE {
        let (connection, native) = id
            .rsplit_once('-')
            .context("Invalid Jamf inventory identity")?;
        ensure!(
            !uuid::Uuid::parse_str(connection)?.is_nil() && crate::jamf::native_id(native),
            "Invalid Jamf inventory identity"
        );
    } else if source == INTUNE {
        ensure!(
            !uuid::Uuid::parse_str(id)?.is_nil(),
            "Empty Intune device ID"
        );
    } else {
        ensure!(
            source == DEFENDER
                && !id.is_empty()
                && id.len() <= 128
                && id.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'),
            "Invalid Defender device ID"
        );
    }
    Ok(())
}

/// Drop each enumeration response after retaining only IDs. Never cache full inventory payloads.
pub async fn inventory(graph: &mut Graph, source: &str) -> Result<Vec<Value>> {
    let mut client = if source == DEFENDER {
        graph.defender_device_client()
    } else {
        graph.clone()
    };
    let mut next = if source == DEFENDER {
        "machines?$top=1000".to_owned()
    } else {
        "deviceManagement/managedDevices?$select=id&$top=1000".to_owned()
    };
    let mut pages = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut offset = 0;
    loop {
        ensure!(
            pages.insert(next.clone()),
            "Device inventory repeated a pagination cursor"
        );
        let body = client.get(&next).await?;
        let rows = body["value"]
            .as_array()
            .context("Device inventory page missing value array")?;
        for row in rows {
            let id = row["id"].as_str().context("Device inventory ID missing")?;
            valid_id(source, id)?;
            ensure!(ids.insert(id.to_owned()), "Duplicate device inventory ID");
        }
        offset += rows.len();
        if let Some(link) = body.get("@odata.nextLink") {
            next = link
                .as_str()
                .filter(|v| !v.is_empty())
                .context("Invalid device nextLink")?
                .to_owned();
        } else if source == DEFENDER && rows.len() == 1000 {
            // MDE documents $top/$skip; not every response supplies nextLink.
            next = format!("machines?$top=1000&$skip={offset}");
        } else {
            break;
        }
    }
    Ok(ids.into_iter().map(|id| json!({"id":id})).collect())
}

pub async fn collect(graph: &mut Graph, source: &str, id: &str) -> Result<Option<Value>> {
    valid_id(source, id)?;
    let raw = if source == INTUNE {
        match graph
            .get(&format!(
                "deviceManagement/managedDevices/{id}?$select={INTUNE_FIELDS}"
            ))
            .await
        {
            Ok(raw) => raw,
            Err(error) if crate::delta::graph_object_not_found(&error) => return Ok(None),
            Err(error) => return Err(error),
        }
    } else {
        // The filtered list contract explicitly supports application Machine.Read.All.
        let body = graph
            .defender_device_client()
            .get(&format!("machines?$filter=id%20eq%20'{id}'&$top=2"))
            .await?;
        let rows = body["value"]
            .as_array()
            .context("Defender device response missing value")?;
        ensure!(
            rows.len() <= 1 && body.get("@odata.nextLink").is_none(),
            "Ambiguous Defender device response; accepted evidence retained"
        );
        // An empty exact-ID lookup is the list API's equivalent of an object
        // 404. Use the shared hydration removal/checkpoint path, as Graph does.
        if rows.is_empty() {
            return Ok(None);
        }
        rows[0].clone()
    };
    ensure!(text(&raw, "id") == id, "Device response identity mismatch");
    let mut record = json!({});
    for (key, value) in raw.as_object().context("Invalid device response")? {
        if !key.starts_with('@') {
            let mut chars = key.chars();
            if let Some(first) = chars.next() {
                record[format!("{}{}", first.to_uppercase(), chars.as_str())] = value.clone();
            }
        }
    }
    if source == INTUNE {
        let users = graph.pages(&format!("deviceManagement/managedDevices/{id}/users?$select=id,displayName,userPrincipalName")).await?.0;
        record["PrimaryUsers"] = json!(users);
        record["OwnerBasis"] = json!("Intune primary users; distinct from Entra registered owners");
        record["UsedStorageSpaceInBytes"] = record["TotalStorageSpaceInBytes"]
            .as_u64()
            .filter(|total| *total > 0)
            .zip(record["FreeStorageSpaceInBytes"].as_u64())
            .and_then(|(total, free)| total.checked_sub(free))
            .map_or(Value::Null, |v| json!(v));
    }
    let (mut client, path) = if source == INTUNE {
        (graph.discovery_client(), format!("deviceManagement/managedDevices/{id}/detectedApps?$select=id,displayName,version,publisher,platform"))
    } else {
        (
            graph.defender_device_client(),
            format!("machines/{id}/software"),
        )
    };
    record["InstalledSoftware"] = json!(software(&mut client, &path).await?);
    if source == DEFENDER {
        record["SoftwareInventory"] =
            json!(crate::software_inventory::defender_snapshot(graph, id).await?);
    }
    record["SoftwareCollectedAt"] = json!(chrono::Utc::now().to_rfc3339());
    validate(source, &record)?;
    Ok(Some(record))
}

/// These collections are sets. Ordering from paging/hunting is not a change.
/// Preserve every distinct payload and every path; only order is normalized.
pub fn canonicalize(record: &mut Value) {
    if let Some(rows) = record
        .get_mut("SoftwareInventory")
        .and_then(Value::as_array_mut)
    {
        for row in rows {
            for field in ["DiskPaths", "RegistryPaths"] {
                if let Some(paths) = row.get_mut(field).and_then(Value::as_array_mut) {
                    paths.sort_by_cached_key(Value::to_string);
                }
            }
        }
    }
    for field in [
        "InstalledSoftware",
        "SoftwareInventory",
        "PrimaryUsers",
        "RegisteredOwners",
        "RegisteredUsers",
    ] {
        if let Some(rows) = record.get_mut(field).and_then(Value::as_array_mut) {
            rows.sort_by_cached_key(crate::software_inventory::key);
        }
    }
}

// Version this digest if the normalized software model's inputs change.
// Hardware/heartbeat properties and local refresh time cannot change software.
fn software_digest(record: &Value) -> String {
    crate::software_inventory::key(&json!([
        1,
        record["Id"],
        record["InstalledSoftware"],
        record["SoftwareInventory"],
        record["EntraObjectId"],
        record["AzureADDeviceId"],
        record["AadDeviceId"],
        record["DeviceName"],
        record["ComputerDnsName"],
        record["OsPlatform"]
    ]))
}

/// Publish only this accepted device's changed software identities. Parent and
/// child evidence commit together; complete inventory absence retires the current
/// association while preserving its row and revision history.
pub async fn publish_device(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    run: uuid::Uuid,
    source: &str,
    tenant: &str,
    id: &str,
    data: &Value,
    ordinal: &mut i64,
) -> Result<()> {
    let mut canonical = data.clone();
    canonicalize(&mut canonical);
    let data = &canonical;
    let digest = software_digest(data);
    let saved:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT digest FROM source_device_software_state WHERE source_id=$1 AND tenant_id=$2 AND device_id=$3"))
        .bind(source).bind(tenant).bind(id).fetch_optional(&mut **tx).await?;
    if saved.as_deref() == Some(&digest) {
        return Ok(());
    }
    let mut collections = crate::software_inventory::model(source, data)?;
    let software: Vec<Value> = data["InstalledSoftware"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| {
            let mut row = entry.clone();
            for (name, value) in [
                ("SoftwareId", entry["id"].clone()),
                (
                    "Name",
                    entry
                        .get("displayName")
                        .or_else(|| entry.get("name"))
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                (
                    "Publisher",
                    entry
                        .get("publisher")
                        .or_else(|| entry.get("vendor"))
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                ("Version", entry["version"].clone()),
                ("InventoryDeviceId", json!(id)),
                ("EntraObjectId", data["EntraObjectId"].clone()),
                (
                    "EntraDeviceId",
                    data.get("AzureADDeviceId")
                        .or_else(|| data.get("AadDeviceId"))
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                (
                    "DeviceName",
                    data.get("DeviceName")
                        .or_else(|| data.get("ComputerDnsName"))
                        .cloned()
                        .unwrap_or(Value::Null),
                ),
                ("SoftwareCollectedAt", data["SoftwareCollectedAt"].clone()),
            ] {
                row[name] = value;
            }
            row
        })
        .collect();
    collections["Software"] = json!(software);
    for name in crate::software_inventory::COLLECTIONS
        .iter()
        .copied()
        .chain(["Software"])
    {
        let values = collections[name]
            .as_array()
            .context("Shaped software collection missing")?;
        let mut rows = Vec::new();
        let mut ids = Vec::new();
        for value in values {
            let software_key = crate::software_inventory::key(&software_payload(value));
            let key = if name == "Software" {
                &software_key
            } else {
                text(value, "id")
            };
            ensure!(!key.is_empty(), "Software publication identity missing");
            *ordinal += 1;
            rows.push(crate::collection_store::row(key, id, *ordinal, value));
            ids.push(key.to_owned());
        }
        crate::collection_store::put(tx, run, source, name, tenant, &rows).await?;
        crate::collection_store::retire_missing(tx, run, source, name, tenant, id, &ids).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO source_device_software_state(source_id,tenant_id,device_id,digest) VALUES($1,$2,$3,$4) ON CONFLICT(source_id,tenant_id,device_id) DO UPDATE SET digest=EXCLUDED.digest"))
        .bind(source).bind(tenant).bind(id).bind(digest).execute(&mut **tx).await?;
    Ok(())
}

// One device is the durable partition. Bound unusually large responses and fail closed.
async fn software(client: &mut Graph, path: &str) -> Result<Vec<Value>> {
    let mut next = path.to_owned();
    let mut seen = BTreeSet::new();
    let mut ids = BTreeSet::new();
    let mut rows = Vec::new();
    loop {
        ensure!(
            seen.insert(next.clone()),
            "Software pagination repeated a cursor"
        );
        let page = client.get(&next).await?;
        for row in page["value"]
            .as_array()
            .context("Software response missing value")?
        {
            crate::software_inventory::accept(std::slice::from_ref(row), &mut ids, &mut rows)?;
        }
        match page.get("@odata.nextLink") {
            Some(link) => {
                next = link
                    .as_str()
                    .filter(|s| !s.is_empty())
                    .context("Invalid software cursor")?
                    .to_owned()
            }
            None => return Ok(rows),
        }
    }
}

pub fn validate(source: &str, row: &Value) -> Result<()> {
    valid_id(source, text(row, "Id"))?;
    let key = if source == crate::jamf::SOURCE {
        "VerifiedEntraDeviceId"
    } else if source == INTUNE {
        "AzureADDeviceId"
    } else {
        "AadDeviceId"
    };
    if !text(row, key).is_empty() {
        uuid::Uuid::parse_str(text(row, key)).context("Invalid Entra device reference")?;
    }
    for field in if source == INTUNE {
        &["EnrolledDateTime", "LastSyncDateTime"][..]
    } else {
        &["FirstSeen", "LastSeen"][..]
    } {
        if !row[*field].is_null() && !text(row, field).is_empty() {
            chrono::DateTime::parse_from_rfc3339(text(row, field))
                .context("Invalid device timestamp")?;
        }
    }
    if source == INTUNE {
        let mut seen = BTreeSet::new();
        for field in [
            "TotalStorageSpaceInBytes",
            "FreeStorageSpaceInBytes",
            "PhysicalMemoryInBytes",
        ] {
            ensure!(
                row[field].is_null() || row[field].is_u64(),
                "Invalid device capacity: {field}"
            );
        }
        for user in row["PrimaryUsers"]
            .as_array()
            .context("Intune primary users missing")?
        {
            let id = uuid::Uuid::parse_str(text(user, "id"))?;
            ensure!(
                !id.is_nil() && seen.insert(id),
                "Invalid or duplicate Intune primary user"
            );
        }
    }
    Ok(())
}

pub fn enrich(source: &str, row: &mut Value, inputs: &Inputs) {
    let key = if source == crate::jamf::SOURCE {
        "VerifiedEntraDeviceId"
    } else if source == INTUNE {
        "AzureADDeviceId"
    } else {
        "AadDeviceId"
    };
    let id = uuid::Uuid::parse_str(text(row, key))
        .ok()
        .filter(|id| !id.is_nil())
        .map(|id| id.to_string());
    let matches = id
        .as_ref()
        .and_then(|id| inputs.device_ids.get(id))
        .map(Vec::as_slice)
        .unwrap_or(&[]);
    row["EntraObjectId"] = Value::Null;
    row["EntraDeviceMatch"] = json!(if id.is_none() {
        "No Entra device ID"
    } else if matches.is_empty() {
        "Unmatched"
    } else if matches.len() > 1 {
        "Ambiguous"
    } else {
        "Exact device ID"
    });
    if let [object_id] = matches {
        row["EntraObjectId"] = json!(object_id);
    }
}

fn software_payload(value: &Value) -> Value {
    let mut raw = value.clone();
    if let Some(fields) = raw.as_object_mut() {
        for name in [
            "SoftwareId",
            "Name",
            "Publisher",
            "Version",
            "InventoryDeviceId",
            "EntraObjectId",
            "EntraDeviceId",
            "DeviceName",
            "SoftwareCollectedAt",
        ] {
            fields.remove(name);
        }
    }
    raw
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unordered_inventory_is_not_a_delta() {
        let mut first = json!({"Id":"one","InstalledSoftware":[{"id":"a","version":"1"},{"id":"b","version":"2"}],"SoftwareInventory":[{"SoftwareName":"a","DiskPaths":["/b","/a"],"RegistryPaths":[]}],"RegisteredOwners":[{"id":"b"},{"id":"a"}]});
        let mut reordered = first.clone();
        reordered["InstalledSoftware"]
            .as_array_mut()
            .unwrap()
            .reverse();
        reordered["RegisteredOwners"]
            .as_array_mut()
            .unwrap()
            .reverse();
        reordered["SoftwareInventory"][0]["DiskPaths"]
            .as_array_mut()
            .unwrap()
            .reverse();
        canonicalize(&mut first);
        canonicalize(&mut reordered);
        assert_eq!(first, reordered);
        assert!(
            first.get("PrimaryUsers").is_none(),
            "Canonicalization must preserve absent fields"
        );
        let digest = software_digest(&first);
        reordered["LastSyncDateTime"] = json!("2026-11-25T00:00:00Z");
        reordered["SoftwareCollectedAt"] = json!("2026-11-25T00:00:00Z");
        reordered["PhysicalMemoryInBytes"] = json!(32768);
        assert_eq!(digest, software_digest(&reordered));
        reordered["InstalledSoftware"][0]["version"] = json!("new");
        assert_ne!(digest, software_digest(&reordered));
    }

    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn device_software_writes_only_net_changes() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let source=INTUNE;let tenant="device-delta";let id="fixture";let run=uuid::Uuid::new_v4();
            sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'fixture','fixture','fixture','{}')")).bind(source).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources) VALUES($1,'fixture',$2)")).bind(run).bind(json!([source])).execute(&pool).await?;
            let mut device=json!({"Id":id,"DeviceName":"fixture","SoftwareCollectedAt":"2026-11-20T00:00:00Z","InstalledSoftware":(0..100).map(|n|json!({"id":format!("app-{n}"),"displayName":format!("App {n}"),"publisher":"Fixture","platform":"Windows","version":"1"})).collect::<Vec<_>>()});
            canonicalize(&mut device);
            let mut ordinal=1;
            let mut tx=pool.begin().await?;
            crate::collection_store::put(&mut tx,run,source,"Resources",tenant,&[crate::collection_store::row(id,"",ordinal,&device)]).await?;
            publish_device(&mut tx,run,source,tenant,id,&device,&mut ordinal).await?;
            tx.commit().await?;
            ensure!(ordinal==401,"Expected 100 releases/installations/evidence/legacy rows");
            // Hardware-only update must skip software shaping and row publication,
            // not merely run UPDATE predicates against all 400 existing rows.
            device["PhysicalMemoryInBytes"]=json!(32768);
            device["LastSyncDateTime"]=json!("2026-11-25T00:00:00Z");
            device["SoftwareCollectedAt"]=json!("2026-11-25T00:00:00Z");
            let mut tx=pool.begin().await?;ordinal+=1;
            crate::collection_store::put(&mut tx,run,source,"Resources",tenant,&[crate::collection_store::row(id,"",ordinal,&device)]).await?;
            let before=ordinal;
            publish_device(&mut tx,run,source,tenant,id,&device,&mut ordinal).await?;
            ensure!(ordinal==before,"Hardware refresh replayed software publication");
            tx.commit().await?;
            let counts=|pool:sqlx::PgPool|async move {sqlx::query_as::<_,(i64,i64,i64)>(&crate::tenants::sql("SELECT (SELECT count(*) FROM source_records WHERE source_id=$1 AND collection<>'Resources'),(SELECT count(*) FROM source_current_records WHERE source_id=$1 AND collection<>'Resources'),(SELECT count(*) FROM collection.record_versions WHERE source_id=$1 AND collection<>'Resources')")).bind(source).fetch_one(&pool).await};
            ensure!(counts(pool.clone()).await?==(400,400,0),"Hardware refresh rewrote software history");
            // One application upgrade writes only its four net-new identities;
            // the other 99 applications retain their rows and observation dates.
            device["InstalledSoftware"][0]["version"]=json!("2");
            let mut tx=pool.begin().await?;ordinal+=1;
            crate::collection_store::put(&mut tx,run,source,"Resources",tenant,&[crate::collection_store::row(id,"",ordinal,&device)]).await?;
            publish_device(&mut tx,run,source,tenant,id,&device,&mut ordinal).await?;
            tx.commit().await?;
            ensure!(counts(pool.clone()).await?==(404,400,4),"One application change rewrote unrelated software: {:?}",counts(pool.clone()).await?);
            // A real evidence timestamp is preserved, despite ignoring locally
            // generated refresh timestamps for unchanged evidence identities.
            device["InstalledSoftware"][0]["LastSeenTime"]=json!("2026-11-24T12:00:00Z");
            device["SoftwareCollectedAt"]=json!("2026-11-26T00:00:00Z");
            let mut tx=pool.begin().await?;ordinal+=1;
            crate::collection_store::put(&mut tx,run,source,"Resources",tenant,&[crate::collection_store::row(id,"",ordinal,&device)]).await?;
            publish_device(&mut tx,run,source,tenant,id,&device,&mut ordinal).await?;
            tx.commit().await?;
            let observed:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_current_records WHERE source_id=$1 AND collection='SoftwareEvidence' AND data->>'observed_at'='2026-11-24T12:00:00Z')")).bind(source).fetch_one(&pool).await?;
            ensure!(observed,"Native evidence timestamp was lost");
            ensure!(counts(pool.clone()).await?==(406,400,6),"Evidence change rewrote release/installation metadata");
            // Rollback must restore the digest along with the prior device and
            // software. An interrupted attempt must not suppress resumed writes.
            let mut removed=device.clone();removed["InstalledSoftware"].as_array_mut().unwrap().remove(0);
            let mut tx=pool.begin().await?;ordinal+=1;
            crate::collection_store::put(&mut tx,run,source,"Resources",tenant,&[crate::collection_store::row(id,"",ordinal,&removed)]).await?;
            publish_device(&mut tx,run,source,tenant,id,&removed,&mut ordinal).await?;
            tx.rollback().await?;
            ensure!(counts(pool.clone()).await?==(406,400,6),"Rollback lost accepted software");
            let mut tx=pool.begin().await?;ordinal+=1;
            crate::collection_store::put(&mut tx,run,source,"Resources",tenant,&[crate::collection_store::row(id,"",ordinal,&removed)]).await?;
            publish_device(&mut tx,run,source,tenant,id,&removed,&mut ordinal).await?;
            tx.commit().await?;
            ensure!(counts(pool.clone()).await?==(406,396,10),"Net removal did not preserve history");
            // Changes outside this writer invalidate its compact acceptance marker.
            sqlx::query(&crate::tenants::sql("UPDATE source_records SET data=data||'{\"external\":true}'::jsonb WHERE source_id=$1 AND collection='SoftwareInstallations' AND retired_at IS NULL")).bind(source).execute(&pool).await?;
            let markers:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_device_software_state WHERE source_id=$1")).bind(source).fetch_one(&pool).await?;
            ensure!(markers==0,"External software changes left a stale digest");
            Ok(())
        }).await
    }

    #[test]
    fn exact_matching_preserves_missing_ambiguous_and_unmanaged_devices() {
        let device = "22222222-2222-4222-8222-222222222222";
        let mut inputs = Inputs::default();
        let mut row = json!({"AadDeviceId":device,"ComputerDnsName":"same-name"});
        enrich(DEFENDER, &mut row, &inputs);
        assert_eq!(row["EntraDeviceMatch"], "Unmatched");
        inputs
            .device_ids
            .insert(device.into(), vec!["object-1".into()]);
        enrich(DEFENDER, &mut row, &inputs);
        assert_eq!(row["EntraObjectId"], "object-1");
        inputs
            .device_ids
            .get_mut(device)
            .unwrap()
            .push("object-2".into());
        enrich(DEFENDER, &mut row, &inputs);
        assert_eq!(row["EntraDeviceMatch"], "Ambiguous");
        assert!(row["EntraObjectId"].is_null());
        row["AadDeviceId"] = Value::Null;
        enrich(DEFENDER, &mut row, &inputs);
        assert_eq!(row["EntraDeviceMatch"], "No Entra device ID");
    }
    #[test]
    fn validates_opaque_defender_ids_and_intune_owner_shapes() {
        assert!(valid_id(DEFENDER, "a0123456789def").is_ok());
        for id in ["../secrets", "x' or true", ""] {
            assert!(valid_id(DEFENDER, id).is_err());
        }
        let mut row = json!({"Id":"22222222-2222-4222-8222-222222222222","PrimaryUsers":[],"SerialNumber":null});
        validate(INTUNE, &row).unwrap();
        row["PrimaryUsers"] = Value::Null;
        assert!(validate(INTUNE, &row).is_err());
    }
}
