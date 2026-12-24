//! USB observations, checkpointed as bounded daily partitions.
use crate::{collection_contract::text, defender, graph::Graph};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::PgPool;
use std::collections::BTreeMap;

pub const SOURCE: &str = "defender_peripherals";
pub async fn plan(pool: &PgPool, run: uuid::Uuid, tenant: &str) -> Result<Value> {
    let end = Utc::now();
    let accepted = crate::interval_reuse::accepted(pool, SOURCE, tenant).await?;
    let profile = crate::collector_scope::run_scope(pool, run, SOURCE).await?;
    let window = crate::collector_window::frozen(&profile)?;
    plan_records(tenant, end, &accepted, window.as_ref())
}

fn plan_records(
    tenant: &str,
    end: DateTime<Utc>,
    accepted: &[Value],
    window: Option<&crate::collector_window::QueryWindow>,
) -> Result<Value> {
    if let Some(window) = window {
        let plan = window.partitions(SOURCE, end, &json!([]), accepted)?;
        let mut records = plan.records;
        let mut manifest = json!({"Id":defender::MANIFEST,"Kind":"Manifest","Source":SOURCE,"Selection":{},
            "RetentionDays":180,"CoverageGaps":plan.gaps,"ObservedAt":end.to_rfc3339(),
            "CollectionNote":"USB connection observations: query uncovered intervals in the frozen JSON range; keep accepted history. Not a complete or currently attached peripheral inventory."});
        crate::collector_window::add_metadata(&mut manifest, window, plan.from, plan.to, &records)?;
        records.insert(defender::MANIFEST.into(), manifest);
        return Ok(json!({"Records":records,"TenantId":tenant}));
    }
    let start = end - Duration::days(30);
    let gaps = defender::unavailable_gaps(start, &json!([]), accepted)?;
    let mut records = defender::retained_intervals(start, end, &json!([]), accepted.to_vec())?;
    let actual_start = records
        .values()
        .map(|r| text(r, "WindowStart"))
        .min()
        .unwrap_or("")
        .to_owned();
    for row in records.values_mut() {
        row["Source"] = json!(SOURCE);
    }
    records.insert(defender::MANIFEST.into(),json!({"Id":defender::MANIFEST,"Kind":"Manifest","Source":SOURCE,"Selection":{},"WindowStart":actual_start,"QueryWindowStart":start.to_rfc3339(),"RetentionDays":180,"CoverageGaps":gaps,"WindowEnd":end.to_rfc3339(),"ObservedAt":end.to_rfc3339(),"CollectionNote":"USB connection observations in the retained 180-day history; new queries cover only gaps in the latest 30 days (boundary day retained whole). Accepted intervals are reused; no automatic historical replay. Not a complete or currently attached peripheral inventory."}));
    Ok(json!({"Records":records,"TenantId":tenant}))
}
pub async fn partition(graph: &mut Graph, pool: &PgPool, id: &str, plan: &Value) -> Result<Value> {
    let mut row = plan["Records"][id].clone();
    ensure!(row.is_object(), "USB partition missing from plan");
    if let Some(hash) = row.get("_ReuseHash").and_then(Value::as_str) {
        let retained:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT r.data FROM source_current_records r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='defender_peripherals' AND r.collection='Resources' AND r.object_id=$1 AND r.tenant_id=$2 AND md5(r.data::text)=$3 AND d.imported_at::text=$4 AND d.metadata->>'collection_status'='Complete'")).bind(id).bind(text(plan,"TenantId")).bind(hash).bind(text(&row,"_ReuseGeneration")).fetch_optional(pool).await?;
        let retained = retained.context("Accepted USB interval changed; start a new run")?;
        validate(&retained)?;
        return Ok(retained);
    }
    if row["Kind"] == "Day" {
        let from = text(&row, "WindowStart");
        let to = text(&row, "WindowEnd");
        let query = format!(
            r#"DeviceEvents
| where Timestamp >= datetime({from}) and Timestamp < datetime({to})
| where ActionType in ('PnpDeviceConnected','RemovableStoragePolicyTriggered')
| extend p=parse_json(AdditionalFields)
| extend PeripheralId=coalesce(tostring(p.DeviceInstanceId),tostring(p.DeviceId))
| where PeripheralId startswith @'USB\' or PeripheralId startswith @'USBSTOR\' or tostring(p.BusType) =~ 'USB'
| summarize FirstSeen=min(Timestamp),LastSeen=max(Timestamp),ObservationCount=count() by DeviceId,DeviceName,ActionType,AdditionalFields"#
        );
        let result = graph.hunt(&query, &format!("{from}/{to}")).await?;
        let rows = result["results"]
            .as_array()
            .context("USB hunting results missing")?;
        ensure!(
            rows.len() < 100000 && result.get("@odata.nextLink").is_none(),
            "USB daily results may be truncated; completed partitions retained"
        );
        row["Peripherals"] = json!(normalize(rows)?);
    }
    validate(&row)?;
    Ok(row)
}

/// Canonicalize complete event payloads and combine repeated observations without
/// inventing a serial/model or confusing USB hardware IDs with vendor names.
fn normalize(rows: &[Value]) -> Result<Vec<Value>> {
    let mut groups: BTreeMap<String, Value> = BTreeMap::new();
    for input in rows {
        let payload = match &input["AdditionalFields"] {
            Value::String(raw) => serde_json::from_str::<Value>(raw)?,
            value => value.clone(),
        };
        ensure!(
            payload.is_object(),
            "USB AdditionalFields must be an object"
        );
        let pick = |keys: &[&str]| {
            keys.iter()
                .map(|key| text(&payload, key))
                .find(|v| !v.is_empty())
                .unwrap_or("")
                .to_owned()
        };
        let mut row = json!({"DeviceId":input["DeviceId"],"DeviceName":input["DeviceName"],"ActionType":input["ActionType"],
            "PeripheralId":pick(&["DeviceInstanceId","DeviceId"]),"Model":pick(&["Model","ProductName"]),
            "MediaName":pick(&["MediaName"]),"Description":pick(&["DeviceDescription"]),"SerialNumber":pick(&["SerialNumber"]),
            "Class":pick(&["ClassName"]),"ClassGuid":pick(&["ClassGuid","ClassId"]),"BusType":pick(&["BusType"]),
            "VendorId":pick(&["VendorId"]),"ProductId":pick(&["ProductId"]),"Manufacturer":pick(&["Manufacturer"]),
            "VendorIds":payload.get("VendorIds").cloned().unwrap_or(Value::Null),
            "AdditionalFields":payload});
        let key = serde_json::to_string(&row)?;
        let count = input["ObservationCount"]
            .as_u64()
            .filter(|v| *v > 0)
            .context("Invalid USB event count")?;
        if let Some(saved) = groups.get_mut(&key) {
            saved["ObservationCount"] = json!(saved["ObservationCount"]
                .as_u64()
                .unwrap()
                .checked_add(count)
                .context("USB count overflow")?);
            for (field, earlier) in [("FirstSeen", true), ("LastSeen", false)] {
                let new = DateTime::parse_from_rfc3339(text(input, field))?;
                let old = DateTime::parse_from_rfc3339(text(saved, field))?;
                if (earlier && new < old) || (!earlier && new > old) {
                    saved[field] = input[field].clone();
                }
            }
        } else {
            row["ObservationCount"] = json!(count);
            row["FirstSeen"] = input["FirstSeen"].clone();
            row["LastSeen"] = input["LastSeen"].clone();
            groups.insert(key, row);
        }
    }
    Ok(groups.into_values().collect())
}

/// Store full payloads once in the same transaction as evidence and checkpoint
/// publication. Parent/child/history rows retain only the immutable hash.
pub async fn store_payloads(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    data: &Value,
) -> Result<Value> {
    let mut data = data.clone();
    let mut payloads = BTreeMap::new();
    if let Some(rows) = data.get_mut("Peripherals").and_then(Value::as_array_mut) {
        for row in rows {
            if let Some(payload) = row
                .as_object_mut()
                .context("Invalid USB row")?
                .remove("AdditionalFields")
            {
                ensure!(payload.is_object(), "USB payload must be an object");
                let hash = format!("{:x}", Sha256::digest(serde_json::to_vec(&payload)?));
                payloads.insert(hash.clone(), payload);
                row["PayloadHash"] = json!(hash);
            }
        }
    }
    let rows: Vec<_> = payloads
        .into_iter()
        .map(|(hash, payload)| json!({"hash":hash,"payload":payload}))
        .collect();
    for chunk in rows.chunks(200) {
        sqlx::query(&crate::tenants::sql("INSERT INTO source_usb_payloads(tenant_id,hash,payload) SELECT $1,hash,payload FROM jsonb_to_recordset($2) AS r(hash text,payload jsonb) ON CONFLICT(tenant_id,hash) DO NOTHING"))
            .bind(tenant).bind(json!(chunk)).execute(&mut **tx).await?;
    }
    Ok(data)
}
pub fn validate(row: &Value) -> Result<()> {
    ensure!(row["Source"] == SOURCE, "USB source mismatch");
    let from = DateTime::parse_from_rfc3339(text(row, "WindowStart"))?;
    let to = DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?;
    ensure!(from < to, "Invalid USB observation window");
    if row["Kind"] == "Manifest" {
        ensure!(row["Id"] == defender::MANIFEST, "Invalid USB manifest");
        return Ok(());
    }
    ensure!(
        row["Kind"] == "Day" && to - from <= Duration::days(1),
        "Invalid USB daily partition"
    );
    ensure!(
        text(row, "Id")
            == defender::interval_id(from.with_timezone(&Utc), to.with_timezone(&Utc), &json!([])),
        "USB interval identity mismatch"
    );
    for r in row["Peripherals"]
        .as_array()
        .context("USB observations missing")?
    {
        if let Some(payload) = r.get("AdditionalFields") {
            ensure!(payload.is_object(), "Invalid USB payload");
        }
        if let Some(hash) = r.get("PayloadHash") {
            ensure!(
                hash.as_str()
                    .is_some_and(|h| h.len() == 64 && h.bytes().all(|b| b.is_ascii_hexdigit())),
                "Invalid USB payload reference"
            );
        }
        ensure!(
            !text(r, "DeviceId").is_empty()
                && r["ObservationCount"].as_u64().is_some_and(|v| v > 0),
            "Invalid USB device/count"
        );
        let first = DateTime::parse_from_rfc3339(text(r, "FirstSeen"))?;
        let last = DateTime::parse_from_rfc3339(text(r, "LastSeen"))?;
        ensure!(
            from <= first && first <= last && last < to,
            "USB observation outside its daily partition"
        );
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn preserves_and_deduplicates_complete_usb_payloads() {
        let payload = json!({"DeviceId":"IOUSB:/Hub/Storage","BusType":"USB","MediaName":"SSD Media","SerialNumber":"serial-1","VendorId":"174c","ProductId":"235c","VendorIds":["USB\\VID_174C&PID_235C"],"UnknownNestedField":{"values":[1,true,"retained"]}});
        let input = json!({"DeviceId":"endpoint","DeviceName":"Mac","ActionType":"RemovableStoragePolicyTriggered","AdditionalFields":payload.to_string(),"FirstSeen":"2026-11-26T00:00:00Z","LastSeen":"2026-11-26T00:01:00Z","ObservationCount":10});
        let mut second = input.clone();
        second["AdditionalFields"] = payload.clone();
        second["LastSeen"] = json!("2026-11-26T00:02:00Z");
        let rows = normalize(&[input.clone(), second]).unwrap();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0]["AdditionalFields"], payload);
        assert_eq!(rows[0]["ObservationCount"], 20);
        assert_eq!(rows[0]["LastSeen"], "2026-11-26T00:02:00Z");
        assert_eq!(rows[0]["PeripheralId"], "IOUSB:/Hub/Storage");
        assert_eq!(rows[0]["SerialNumber"], "serial-1");
        assert_eq!(rows[0]["Model"], "");
        assert_eq!(rows[0]["Manufacturer"], "");
        let mut other = input.clone();
        other["ActionType"] = json!("PnpDeviceConnected");
        assert_eq!(normalize(&[input.clone(), other]).unwrap().len(), 2);
        let mut invalid = input;
        invalid["AdditionalFields"] = json!("[]");
        assert!(normalize(&[invalid]).is_err());
    }
    #[test]
    fn validates_usb_partition_bounds_and_missing_serials() {
        let from = DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let to = from + Duration::days(1);
        let mut row = json!({"Id":defender::interval_id(from,to,&json!([])),"Kind":"Day","Source":SOURCE,"WindowStart":from.to_rfc3339(),"WindowEnd":to.to_rfc3339(),"Domains":[],"Peripherals":[{"DeviceId":"mde1","ObservationCount":1,"FirstSeen":from.to_rfc3339(),"LastSeen":from.to_rfc3339(),"SerialNumber":"","Model":""}]});
        validate(&row).unwrap();
        row["Peripherals"][0]["LastSeen"] = json!(to.to_rfc3339());
        assert!(validate(&row).is_err());
        row["Peripherals"] = json!([]);
        validate(&row).unwrap();
        row["Id"] = json!("interval-forged");
        assert!(validate(&row).is_err());
    }
}
