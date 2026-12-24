//! Binary execution observations, checkpointed as bounded daily partitions.
use crate::{collection_contract::text, defender, graph::Graph};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::PgPool;

pub const SOURCE: &str = "defender_software_evidence";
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
        let mut records = std::collections::BTreeMap::new();
        let mut gaps = Vec::new();
        let mut scopes = Vec::new();
        let (mut from, mut to) = (end, DateTime::<Utc>::MIN_UTC);
        for bucket in 0..16 {
            let plan = window.partitions(SOURCE, end, &json!([bucket.to_string()]), accepted)?;
            from = from.min(plan.from);
            to = to.max(plan.to);
            gaps.extend(plan.gaps);
            scopes.push(json!({"Bucket":bucket,"From":plan.from,"To":plan.to}));
            for (id, mut row) in plan.records {
                row["Bucket"] = json!(bucket);
                records.insert(id, row);
            }
        }
        let mut manifest = json!({"Id":defender::MANIFEST,"Kind":"Manifest","Source":SOURCE,"Selection":{},
            "RetentionDays":180,"CoverageGaps":gaps,"ObservedAt":end.to_rfc3339(),"QueryWindowScopes":scopes,
            "CollectionNote":"Binary execution observations. Query uncovered intervals within the frozen JSON window. Each device bucket uses its own accepted cutoff. Not a current filesystem or installation inventory."});
        crate::collector_window::add_metadata(&mut manifest, window, from, to, &records)?;
        records.insert(defender::MANIFEST.into(), manifest);
        return Ok(json!({"Records":records,"TenantId":tenant}));
    }
    let start = end - Duration::days(30);
    let mut records = std::collections::BTreeMap::new();
    let mut gaps = Vec::new();
    for bucket in 0..16 {
        let selection = json!([bucket.to_string()]);
        gaps.extend(defender::unavailable_gaps(start, &selection, accepted)?);
        let mut days = defender::retained_intervals(start, end, &selection, accepted.to_vec())?;
        for row in days.values_mut() {
            row["Bucket"] = json!(bucket);
        }
        records.extend(days);
    }
    let actual_start = records
        .values()
        .map(|r| text(r, "WindowStart"))
        .min()
        .unwrap_or("")
        .to_owned();
    for row in records.values_mut() {
        row["Source"] = json!(SOURCE);
    }
    records.insert(defender::MANIFEST.into(),json!({"Id":defender::MANIFEST,"Kind":"Manifest","Source":SOURCE,"Selection":{},"WindowStart":actual_start,"QueryWindowStart":start.to_rfc3339(),"RetentionDays":180,"CoverageGaps":gaps,"WindowEnd":end.to_rfc3339(),"ObservedAt":end.to_rfc3339(),"CollectionNote":"Binary execution observations in the retained 180-day history; new queries cover only gaps in the latest 30 days, partitioned by UTC day and 16 device buckets. Not a current filesystem or installation inventory. Hashes and reported versions remain independent."}));
    Ok(json!({"Records":records,"TenantId":tenant}))
}
#[cfg(test)]
mod window_tests {
    use super::*;

    #[test]
    fn binary_window_does_not_take_the_cutoff_of_a_faster_bucket() -> Result<()> {
        let end = DateTime::parse_from_rfc3339("2026-12-05T00:00:00Z")?.with_timezone(&Utc);
        let accepted = |bucket: u32, age| {
            let to = end - Duration::hours(age);
            let from = to - Duration::days(1);
            let scope = json!([bucket.to_string()]);
            json!({"Id":defender::interval_id(from,to,&scope),"Kind":"Day","Source":SOURCE,
                "Bucket":bucket,"Domains":scope,"WindowStart":from.to_rfc3339(),
                "WindowEnd":to.to_rfc3339(),"_ReuseHash":"fixture","_ReuseGeneration":"fixture"})
        };
        let policy = crate::collector_window::QueryWindow::default();
        let plan = plan_records(
            "tenant",
            end,
            &[accepted(0, 3), accepted(1, 25)],
            Some(&policy),
        )?;
        let records = plan["Records"].as_object().unwrap();
        for (bucket, age, count) in [(0, 3, 1), (1, 25, 2), (2, 24, 1)] {
            let mut starts = records
                .values()
                .filter(|row| row["Bucket"] == bucket && row["_ReuseHash"].is_null())
                .map(|row| text(row, "WindowStart"))
                .collect::<Vec<_>>();
            starts.sort_unstable();
            assert_eq!(starts.len(), count);
            assert_eq!(starts[0], (end - Duration::hours(age)).to_rfc3339());
        }
        let legacy = plan_records("tenant", end, &[], None)?;
        assert_eq!(
            legacy["Records"][defender::MANIFEST]["QueryWindowStart"],
            (end - Duration::days(30)).to_rfc3339()
        );
        Ok(())
    }
}

pub async fn partition(graph: &mut Graph, pool: &PgPool, id: &str, plan: &Value) -> Result<Value> {
    let mut row = plan["Records"][id].clone();
    ensure!(row.is_object(), "Binary partition missing from plan");
    if let Some(hash) = row.get("_ReuseHash").and_then(Value::as_str) {
        let retained:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT r.data FROM source_current_records r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='defender_software_evidence' AND r.collection='Resources' AND r.object_id=$1 AND r.tenant_id=$2 AND md5(r.data::text)=$3 AND d.imported_at::text=$4 AND d.metadata->>'collection_status'='Complete'")).bind(id).bind(text(plan,"TenantId")).bind(hash).bind(text(&row,"_ReuseGeneration")).fetch_optional(pool).await?;
        let retained = retained.context("Accepted Binary interval changed; start a new run")?;
        validate(&retained)?;
        return Ok(retained);
    }
    if row["Kind"] == "Day" {
        let from = text(&row, "WindowStart");
        let to = text(&row, "WindowEnd");
        let bucket = row["Bucket"].as_u64().context("Binary bucket missing")?;
        ensure!(bucket < 16, "Invalid binary bucket");
        let query = format!(
            r#"DeviceProcessEvents
| where Timestamp >= datetime({from}) and Timestamp < datetime({to})
| where hash(DeviceId,16) == {bucket}
| summarize FirstSeen=min(Timestamp),LastSeen=max(Timestamp),ObservationCount=count() by DeviceId,DeviceName,FileName,FolderPath,SHA1,SHA256,ProcessVersionInfoProductName,ProcessVersionInfoProductVersion,ProcessVersionInfoCompanyName"#
        );
        let result = graph.hunt(&query, &format!("{from}/{to}")).await?;
        let rows = result["results"]
            .as_array()
            .context("Binary hunting results missing")?;
        ensure!(
            rows.len() < 100000 && result.get("@odata.nextLink").is_none(),
            "Binary daily results may be truncated; completed partitions retained"
        );
        row["Binaries"] = json!(rows);
    }
    validate(&row)?;
    Ok(row)
}
pub fn validate(row: &Value) -> Result<()> {
    ensure!(row["Source"] == SOURCE, "Binary source mismatch");
    let from = DateTime::parse_from_rfc3339(text(row, "WindowStart"))?;
    let to = DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?;
    ensure!(from < to, "Invalid Binary observation window");
    if row["Kind"] == "Manifest" {
        ensure!(row["Id"] == defender::MANIFEST, "Invalid Binary manifest");
        return Ok(());
    }
    ensure!(
        row["Kind"] == "Day" && to - from <= Duration::days(1),
        "Invalid Binary daily partition"
    );
    ensure!(
        text(row, "Id")
            == defender::interval_id(
                from.with_timezone(&Utc),
                to.with_timezone(&Utc),
                &json!([row["Bucket"]
                    .as_u64()
                    .context("Binary bucket missing")?
                    .to_string()])
            ),
        "Binary interval identity mismatch"
    );
    ensure!(
        row["Bucket"].as_u64().is_some_and(|b| b < 16),
        "Invalid binary bucket"
    );
    for r in row["Binaries"]
        .as_array()
        .context("Binary execution observations missing")?
    {
        ensure!(
            !text(r, "DeviceId").is_empty()
                && r["ObservationCount"].as_u64().is_some_and(|v| v > 0),
            "Invalid Binary device/count"
        );
        for (field, size) in [("SHA1", 40), ("SHA256", 64)] {
            let hash = text(r, field);
            ensure!(
                hash.is_empty()
                    || (hash.len() == size && hash.bytes().all(|b| b.is_ascii_hexdigit())),
                "Invalid binary hash"
            );
        }
        let first = DateTime::parse_from_rfc3339(text(r, "FirstSeen"))?;
        let last = DateTime::parse_from_rfc3339(text(r, "LastSeen"))?;
        ensure!(
            from <= first && first <= last && last < to,
            "Binary observation outside its daily partition"
        );
    }
    Ok(())
}

#[cfg(test)]
pub async fn publish(tx: &mut sqlx::Transaction<'_, sqlx::Postgres>) -> Result<()> {
    let partitions:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT object_id FROM source_current_records WHERE source_id=$1 AND collection='Resources' AND data->>'Kind'='Day' ORDER BY object_id"))
        .bind(SOURCE).fetch_all(&mut **tx).await?;
    let mut ordinal = 0;
    for partition in partitions {
        ordinal += publish_partition(tx, &partition, ordinal).await? as i64;
    }
    Ok(())
}

/// Extract each large parent payload once, before expanding its child evidence.
/// Materialization is bounded to one partition, including the full-import path.
pub async fn publish_partition(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    partition: &str,
    ordinal: i64,
) -> Result<u64> {
    Ok(sqlx::query(&crate::tenants::sql("WITH partition AS MATERIALIZED (SELECT object_id,tenant_id,data->'Binaries' AS entries,jsonb_build_object('WindowStart',data->'WindowStart','WindowEnd',data->'WindowEnd','PartitionId',object_id) AS context FROM source_current_records WHERE source_id=$1 AND collection='Resources' AND object_id=$2 AND data->>'Kind'='Day') INSERT INTO source_current_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) SELECT $1,'BinaryEvidence',$3+a.ordinality,r.tenant_id,md5(r.object_id||'/'||a.value::text),a.value->>'DeviceId',a.value || r.context FROM partition r CROSS JOIN LATERAL jsonb_array_elements(r.entries) WITH ORDINALITY a(value,ordinality) WHERE NOT EXISTS(SELECT 1 FROM source_current_records old WHERE old.source_id=$1 AND old.collection='BinaryEvidence' AND old.tenant_id=r.tenant_id AND old.object_id=md5(r.object_id||'/'||a.value::text))"))
        .bind(SOURCE).bind(partition).bind(ordinal).execute(&mut **tx).await?.rows_affected())
}
/// Publish directly from the validated payload in the same transaction as its
/// parent and receipt. Independent buckets can build their indexes concurrently.
pub async fn publish_payload(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    tenant: &str,
    partition: &str,
    data: &Value,
    ordinal: i64,
) -> Result<u64> {
    if data["Kind"] != "Day" {
        return Ok(0);
    }
    Ok(sqlx::query(&crate::tenants::sql("WITH partition AS MATERIALIZED (SELECT $2::text AS object_id,$3::text AS tenant_id,$4::jsonb->'Binaries' AS entries,jsonb_build_object('WindowStart',$4::jsonb->'WindowStart','WindowEnd',$4::jsonb->'WindowEnd','PartitionId',$2::text) AS context) INSERT INTO source_current_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) SELECT $1,'BinaryEvidence',$5+a.ordinality,r.tenant_id,md5(r.object_id||'/'||a.value::text),a.value->>'DeviceId',a.value || r.context FROM partition r CROSS JOIN LATERAL jsonb_array_elements(r.entries) WITH ORDINALITY a(value,ordinality) WHERE NOT EXISTS(SELECT 1 FROM source_current_records old WHERE old.source_id=$1 AND old.collection='BinaryEvidence' AND old.tenant_id=r.tenant_id AND old.object_id=md5(r.object_id||'/'||a.value::text))"))
        .bind(SOURCE).bind(partition).bind(tenant).bind(data).bind(ordinal).execute(&mut **tx).await?.rows_affected())
}
#[cfg(test)]
mod tests {
    use super::*;
    #[tokio::test]
    #[ignore = "requires isolated SAM_COLLECTOR_TEST_DATABASE_URL"]
    async fn binary_projection_fixture() -> Result<()> {
        let pool =
            sqlx::PgPool::connect(&std::env::var("SAM_COLLECTOR_TEST_DATABASE_URL")?).await?;
        let mut tx = pool.begin().await?;
        sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture',$1,'fixture','{}')")).bind(SOURCE).execute(&mut *tx).await?;
        let entries:Vec<Value>=(0..5000).map(|i|json!({"DeviceId":format!("device-{i}"),"FileName":format!("binary-{i}"),"SHA1":null,"SHA256":format!("{i:064x}"),"WindowStart":"must be replaced","UnknownField":format!("preserve-{i}")})).collect();
        let parent = json!({"Kind":"Day","WindowStart":"2026-11-01T00:00:00Z","WindowEnd":"2026-11-02T00:00:00Z","Binaries":entries});
        sqlx::query(&crate::tenants::sql("INSERT INTO source_current_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES($1,'Resources',1,'fixture-tenant','fixture-partition',$2)")).bind(SOURCE).bind(&parent).execute(&mut *tx).await?;
        assert_eq!(
            publish_partition(&mut tx, "fixture-partition", 10).await?,
            5000
        );
        // Compare every field and identity to the original projection, using the
        // entry array as a bound parameter instead of repeatedly detoasting it.
        let mismatch:i64=sqlx::query_scalar(&crate::tenants::sql("WITH expected AS (SELECT md5('fixture-partition/'||a.value::text) id,a.ordinality+10 ordinal,a.value->>'DeviceId' parent,a.value||jsonb_build_object('WindowStart','2026-11-01T00:00:00Z','WindowEnd','2026-11-02T00:00:00Z','PartitionId','fixture-partition') data FROM jsonb_array_elements($2) WITH ORDINALITY a(value,ordinality)) SELECT count(*) FROM expected e FULL JOIN (SELECT * FROM source_current_records WHERE source_id=$1 AND collection='BinaryEvidence') r ON r.object_id=e.id WHERE r.object_id IS NULL OR e.id IS NULL OR r.ordinal<>e.ordinal OR r.parent_id<>e.parent OR r.tenant_id<>'fixture-tenant' OR r.data<>e.data"))
            .bind(SOURCE).bind(&parent["Binaries"]).fetch_one(&mut *tx).await?;
        assert_eq!(mismatch, 0);
        sqlx::query(&crate::tenants::sql(
            "DELETE FROM source_current_records WHERE source_id=$1 AND collection='BinaryEvidence'",
        ))
        .bind(SOURCE)
        .execute(&mut *tx)
        .await?;
        publish(&mut tx).await?;
        let total:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id=$1 AND collection='BinaryEvidence'")).bind(SOURCE).fetch_one(&mut *tx).await?;
        assert_eq!(total, 5000);
        assert_eq!(publish_partition(&mut tx, "absent-partition", 0).await?, 0);
        tx.rollback().await?;
        Ok(())
    }
    #[test]
    fn hash_and_window_validation_preserve_unknowns() {
        let from = DateTime::parse_from_rfc3339("2026-11-01T00:00:00Z")
            .unwrap()
            .with_timezone(&Utc);
        let to = from + Duration::days(1);
        let mut r = json!({"Id":defender::interval_id(from,to,&json!(["0"])),"Kind":"Day","Source":SOURCE,"Bucket":0,"WindowStart":from.to_rfc3339(),"WindowEnd":to.to_rfc3339(),"Binaries":[{"DeviceId":"mde","ObservationCount":1,"FirstSeen":from.to_rfc3339(),"LastSeen":from.to_rfc3339(),"SHA1":"","SHA256":""}]});
        validate(&r).unwrap();
        r["Binaries"][0]["SHA256"] = json!("not-a-hash");
        assert!(validate(&r).is_err());
        r["Binaries"][0]["SHA256"] = json!("a".repeat(64));
        validate(&r).unwrap();
        r["Binaries"][0]["LastSeen"] = json!(to.to_rfc3339());
        assert!(validate(&r).is_err());
    }
}
