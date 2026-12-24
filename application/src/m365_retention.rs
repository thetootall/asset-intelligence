//! User-authorized archive retention: 30 daily jobs plus 51 older Sunday jobs.
//! Only complete, committed D7 sets participate. Other evidence is untouched.
use anyhow::Result;
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

pub const DAILY: usize = 30;
pub const WEEKLY: usize = 51;

fn expire(jobs: &[Value]) -> Vec<&Value> {
    let mut older_sundays = 0;
    jobs.iter()
        .skip(DAILY)
        .filter(|job| {
            if job["sunday"] == true {
                older_sundays += 1;
                older_sundays > WEEKLY
            } else {
                true
            }
        })
        .collect()
}

pub async fn prune(pool: &PgPool, current_run: Uuid, tenant: &str) -> Result<()> {
    // Called while the collector still owns the M365 source lock. Unfinished,
    // failed, partial and legacy captures never displace complete archives.
    let jobs: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('run',r.id,'started',r.created_at,'sunday',bool_or(s.data->'WeeklyEligible'='true'::jsonb),'ids',jsonb_agg(s.object_id)) FROM source_current_records s JOIN collection.runs r ON r.id::text=s.data->>'RunId' JOIN collection.batches b ON b.run_id=r.id AND b.source_id='m365' AND b.status='Committed' WHERE s.source_id='m365' AND s.collection='Snapshots' AND s.tenant_id=$1 AND s.data->>'ReportPeriod'='D7' GROUP BY r.id,r.created_at HAVING count(*)=7 AND count(DISTINCT s.data->>'Report')=7 AND bool_and(s.data->>'Status'='Captured') ORDER BY r.created_at DESC,r.id DESC"))
        .bind(tenant).fetch_all(pool).await?;
    for job in expire(&jobs) {
        let ids: Vec<String> = serde_json::from_value(job["ids"].clone())?;
        let mut tx = pool.begin().await?;
        // Remove receipts first, then only payloads without any retained reference.
        let payloads: Vec<String> = sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT data->>'PayloadId' FROM source_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND object_id=ANY($2)"))
            .bind(tenant).bind(&ids).fetch_all(&mut *tx).await?;
        sqlx::query(&crate::tenants::sql("DELETE FROM collection.record_versions WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND object_id=ANY($2)"))
            .bind(tenant).bind(&ids).execute(&mut *tx).await?;
        let receipts=sqlx::query(&crate::tenants::sql("DELETE FROM source_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND object_id=ANY($2)"))
            .bind(tenant).bind(&ids).execute(&mut *tx).await?.rows_affected();
        let mut rows = 0;
        for payload in payloads {
            let referenced: bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND data->>'PayloadId'=$2)"))
                .bind(tenant).bind(&payload).fetch_one(&mut *tx).await?;
            if referenced {
                continue;
            }
            sqlx::query(&crate::tenants::sql("DELETE FROM collection.record_versions v USING source_records r WHERE r.source_id='m365' AND r.collection='SnapshotRows' AND r.tenant_id=$1 AND r.parent_id=$2 AND v.source_id=r.source_id AND v.collection=r.collection AND v.tenant_id=r.tenant_id AND v.object_id=r.object_id"))
                .bind(tenant).bind(&payload).execute(&mut *tx).await?;
            rows+=sqlx::query(&crate::tenants::sql("DELETE FROM source_records WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND parent_id=$2"))
                .bind(tenant).bind(&payload).execute(&mut *tx).await?.rows_affected();
        }
        if receipts > 0 {
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.events(run_id,source_id,stage,message) VALUES($1,'m365','ArchiveRetention',$2)"))
                .bind(current_run).bind(json!({"expired_run":job["run"],"receipts_removed":receipts,"unreferenced_rows_removed":rows,"policy":"30 daily + 51 older Sunday jobs; D7 only"}).to_string()).execute(&mut *tx).await?;
        }
        tx.commit().await?;
        crate::collector_watchdog::progress();
    }
    Ok(())
}

#[cfg(test)]
pub async fn verify(pool: &PgPool, tenant: &str) -> Result<()> {
    let runs: Vec<Value> = (0..31)
        .map(|age| json!({"id":Uuid::new_v4(),"age":age}))
        .collect();
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,status,created_at) SELECT id,'retention-fixture','[\"m365\"]','Succeeded','2024-01-01'::timestamptz-make_interval(days=>age) FROM jsonb_to_recordset($1) x(id uuid,age integer)"))
        .bind(json!(runs)).execute(pool).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.batches(run_id,source_id,sha256,status) SELECT id,'m365','fixture','Committed' FROM jsonb_to_recordset($1) x(id uuid)"))
        .bind(json!(runs)).execute(pool).await?;
    let reports: Vec<&str> = crate::m365_snapshots::REPORTS
        .iter()
        .map(|(r, _)| *r)
        .collect();
    sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) SELECT 'm365','Snapshots',1000000+age*7+ordinality,$1,id::text||':'||report||':D7','retention-fixture',jsonb_build_object('RunId',id,'Report',report,'ReportPeriod','D7','Status','Captured','WeeklyEligible',false,'PayloadId',CASE WHEN age=30 AND report='teams_user' THEN 'retention-orphan' WHEN age=30 AND report='onedrive' THEN 'retention-protected' ELSE 'retention-shared' END) FROM jsonb_to_recordset($2) x(id uuid,age integer) CROSS JOIN unnest($3::text[]) WITH ORDINALITY y(report,ordinality)"))
        .bind(tenant).bind(json!(runs)).bind(reports).execute(pool).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) SELECT 'm365','SnapshotRows',2000000,$1,p,p,'{}' FROM unnest(ARRAY['retention-orphan','retention-shared','retention-protected']) p"))
        .bind(tenant).execute(pool).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,parent_id,data) VALUES('m365','Snapshots',2000001,$1,'retention-initial','retention-fixture','{\"ReportPeriod\":\"D180\",\"PayloadId\":\"retention-protected\"}')"))
        .bind(tenant).execute(pool).await?;
    // Purge revision copies as well, but leave a different directory untouched.
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.record_versions(row_id,run_id,source_id,collection,tenant_id,object_id,parent_id,data,reason) SELECT row_id,$2,source_id,collection,tenant_id,object_id,parent_id,data,'Fixture' FROM source_records WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND object_id='retention-orphan'"))
        .bind(tenant).bind(Uuid::parse_str(runs[0]["id"].as_str().unwrap())?).execute(pool).await?;
    let current = Uuid::parse_str(runs[0]["id"].as_str().unwrap())?;
    prune(pool, current, tenant).await?;
    prune(pool, current, tenant).await?;
    let kept:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND parent_id='retention-fixture'"))
        .bind(tenant).fetch_one(pool).await?;
    assert_eq!(kept, 30 * 7 + 1);
    let payloads:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT object_id FROM source_records WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND parent_id LIKE 'retention-%' ORDER BY object_id"))
        .bind(tenant).fetch_all(pool).await?;
    assert_eq!(payloads, vec!["retention-protected", "retention-shared"]);
    let versions:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.record_versions WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND object_id='retention-orphan'"))
        .bind(tenant).fetch_one(pool).await?;
    assert_eq!(versions, 0);
    let audit: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT count(*) FROM collection.events WHERE run_id=$1 AND stage='ArchiveRetention'",
    ))
    .bind(current)
    .fetch_one(pool)
    .await?;
    assert_eq!(audit, 1);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn sunday_copies_are_additional_to_thirty_daily_jobs() {
        let jobs: Vec<Value> = (0..430).map(|n| json!({"age":n,"sunday":n%7==0})).collect();
        let expired = expire(&jobs);
        assert_eq!(jobs.len() - expired.len(), 81);
        assert!(expired.iter().all(|j| j["age"].as_u64().unwrap() >= 30));
        assert!(!expired.iter().any(|j| j["age"] == 35));
        assert!(expired.iter().any(|j| j["age"] == 392));
        assert!(expire(&jobs[..30]).is_empty());
    }
}
