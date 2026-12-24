//! Dashboard summaries use accepted activity projections, never a fresh sign-in scan.
use crate::{ApiResult, App};
use axum::{extract::State, http::HeaderMap, Json};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use sqlx::Row;
#[cfg(test)]
use std::collections::BTreeMap;
#[cfg(test)]
use std::collections::BTreeSet;

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MigrationQuery {
    pub days: u32,
}
pub async fn migration(
    State(app): State<App>,
    h: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<MigrationQuery>,
) -> ApiResult<Json<Value>> {
    if ![7, 30, 90].contains(&q.days) {
        return Err(crate::invalid(
            "Choose a 7, 30 or 90 day login evidence window.",
        ));
    }
    // This is the same assessment used by Query, including both workspace grants
    // and saved mapping/disposition precedence. JSON views cannot change its joins.
    let base = crate::insights_impact::definition(&app, &h, "migration-summary").await?;
    let end = Utc::now().date_naive();
    let start = end - Duration::days(i64::from(q.days) - 1);
    let mut tx = app.pool.begin().await?;
    for setting in [
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
        "SET LOCAL statement_timeout = '30s'",
        "SET LOCAL enable_nestloop = off",
        "SET LOCAL jit = off",
    ] {
        sqlx::query(&crate::tenants::sql(setting))
            .execute(&mut *tx)
            .await?;
    }
    let query = format!("WITH inputs AS (SELECT $1::text) SELECT data FROM ({base}) r");
    let summary: Value = sqlx::query_scalar(&crate::tenants::sql(&query))
        .bind("")
        .bind(start.to_string())
        .bind(end.to_string())
        .fetch_one(&mut *tx)
        .await?;
    tx.commit().await?;
    let mut freshness = Vec::new();
    for (workspace, key) in [
        ("VALU8", "source_evidence_dates"),
        ("DSUS", "destination_evidence_dates"),
    ] {
        for source in [
            "users",
            "enterprise",
            "assignments",
            "groups",
            "access",
            "m365",
            "provisioning",
        ] {
            let date = summary[key][source].as_str();
            freshness.push(json!({"name":format!("{workspace} / {source}"),"source":source,"workspace":workspace,
                "status":if date.is_some(){"Evidence present"}else{"Unknown"},"collected_at":date}));
        }
    }
    Ok(Json(
        json!({"available":true,"from":start.to_string(),"to":end.to_string(),"metrics":summary["metrics"],"breakdowns":summary["breakdowns"],"freshness":freshness,
        "scope":"VALU8 to DSUS retained identity and access assessment. Login evidence uses the displayed UTC window; other evidence uses the latest accepted snapshots. Mapping does not migrate users, workloads or applications. Name-only matches and application cutover require validation."}),
    ))
}

pub async fn dashboard(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    activity(app, h, None).await
}

#[derive(serde::Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainQuery {
    pub domain: Option<String>,
}
pub async fn domains(
    State(app): State<App>,
    h: HeaderMap,
    axum::extract::Query(q): axum::extract::Query<DomainQuery>,
) -> ApiResult<Json<Value>> {
    let domain = q
        .domain
        .filter(|v| !v.trim().is_empty())
        .map(|v| {
            crate::insights_domains::domain(&v)
                .ok_or_else(|| crate::invalid("Choose an exact user UPN domain or Unknown."))
        })
        .transpose()?;
    activity(app, h, Some(domain)).await
}
async fn activity(
    app: App,
    h: HeaderMap,
    domain: Option<Option<String>>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "access").await?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout = '20s'"))
        .execute(&mut *tx)
        .await?;
    // JSON receipt joins underestimate publishers (1 estimated vs thousands actual).
    // A nested loop repeatedly detoasts each wide activity projection. Prefer hash
    // joins only in this read transaction; retain the existing timeout and scope.
    sqlx::query(&crate::tenants::sql("SET LOCAL enable_nestloop = off"))
        .execute(&mut *tx)
        .await?;
    // Disabling nested loops adds large planner penalties for unavoidable joins.
    // Those artificial costs can trigger expensive JIT compilation on each load.
    // These bounded reporting queries benefit from execution, not compilation.
    sqlx::query(&crate::tenants::sql("SET LOCAL jit = off"))
        .execute(&mut *tx)
        .await?;
    let docs = sqlx::query(&crate::tenants::sql("SELECT id,label,source_completed_at,metadata FROM source_documents WHERE id IN ('access','enterprise','users','groups','m365') ORDER BY label"))
        .fetch_all(&mut *tx).await?;
    let metadata = docs
        .iter()
        .find(|r| r.get::<String, _>("id") == "access")
        .map(|r| r.get::<Value, _>("metadata"))
        .unwrap_or(Value::Null);
    let directory_available = docs.iter().any(|r| {
        r.get::<String, _>("id") == "users"
            && r.get::<Value, _>("metadata")["collection_status"] == "Complete"
    });
    let available = domain.is_none() || directory_available;
    let selected = domain.as_ref().and_then(|v| v.as_deref());
    let all = if available {
        indexed_summary(&mut tx, &metadata, false, selected, domain.is_some()).await?
    } else {
        json!({"available":false})
    };
    let without = if available {
        indexed_summary(&mut tx, &metadata, true, selected, domain.is_some()).await?
    } else {
        json!({"available":false})
    };
    tx.commit().await?;
    let freshness: Vec<Value> = docs
        .iter()
        .map(|r| {
            let m: Value = r.get("metadata");
            json!({"source":r.get::<String,_>("id"),"name":r.get::<String,_>("label"),
            "collected_at":r.get::<Option<String>,_>("source_completed_at"),
            "status":m["collection_status"].as_str().unwrap_or("Unknown")})
        })
        .collect();
    if let Some(selected) = domain {
        return Ok(Json(
            json!({"without_microsoft":without,"all_apps":all,"freshness":freshness,"selected_domain":selected,
            "scope":"Interactive application activity grouped by current accepted directory UPN domain, not the domain at sign-in time. Exact domain matches only. Unknown includes missing/ambiguous directory identities and events without a user projection. Missing user identifiers are excluded from unique-user counts. No account or application configuration is changed.",
            "unattributed_events":metadata["UnattributedApplicationEventCount"],"missing_user_events":metadata["MissingUserIdentityEventCount"]}),
        ));
    }
    // Both scopes are computed from the same snapshot. No Graph/collector calls.
    Ok(Json(json!({"without_microsoft":without,
        "all_apps":all,"freshness":freshness,
        "scope":"Accepted interactive sign-in activity for known applications. Service, non-interactive and unattributed application events are excluded.",
        "unattributed_events":metadata["UnattributedApplicationEventCount"],
        "missing_user_events":metadata["MissingUserIdentityEventCount"]})))
}

pub(crate) async fn indexed_summary(
    connection: &mut sqlx::PgConnection,
    meta: &Value,
    hide: bool,
    domain: Option<&str>,
    with_domains: bool,
) -> Result<Value, sqlx::Error> {
    let (Some(start), Some(end)) = (
        timestamp(meta, "ThirtyDayWindowStartUtc"),
        timestamp(meta, "ThirtyDayWindowEndUtc"),
    ) else {
        return Ok(json!({"available":false}));
    };
    if end <= start
        || end - start > Duration::days(32)
        || meta["ThirtyDaySignInCountStatus"] != "Complete"
        || meta["UserActivityAvailable"] != true
    {
        return Ok(json!({"available":false}));
    }
    let tenant = meta["TenantCode"]
        .as_str()
        .or_else(|| meta["tenant_id"].as_str())
        .unwrap_or("");
    let mut result: Value = sqlx::query_scalar(&crate::tenants::sql(include_str!(
        "insights_activity_index.sql"
    )))
    .bind(tenant)
    .bind(start.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
    .bind(end.to_rfc3339_opts(chrono::SecondsFormat::AutoSi, true))
    .bind(hide)
    .bind(domain)
    .bind(with_domains)
    .fetch_one(connection)
    .await?;
    result["from"] = json!(start);
    result["to"] = json!(end);
    Ok(result)
}

#[cfg(test)]
#[derive(Default)]
struct Day {
    successes: u64,
    attempts: u64,
    users: BTreeSet<String>,
}
#[cfg(test)]
fn count(v: &Value, key: &str) -> Option<u64> {
    v[key].as_u64()
}
fn timestamp(v: &Value, key: &str) -> Option<DateTime<Utc>> {
    DateTime::parse_from_rfc3339(v[key].as_str()?)
        .ok()
        .map(|t| t.with_timezone(&Utc))
}
#[cfg(test)]
pub(crate) fn summarize(meta: &Value, apps: &[Value], hide_microsoft: bool) -> Value {
    let Some(start) = timestamp(meta, "ThirtyDayWindowStartUtc") else {
        return json!({"available":false});
    };
    let Some(end) = timestamp(meta, "ThirtyDayWindowEndUtc") else {
        return json!({"available":false});
    };
    if end <= start
        || end - start > Duration::days(32)
        || meta["ThirtyDaySignInCountStatus"] != "Complete"
        || meta["UserActivityAvailable"] != true
    {
        return json!({"available":false});
    }
    let mut days: BTreeMap<String, Day> = BTreeMap::new();
    let mut date = start.date_naive();
    while date.and_hms_opt(0, 0, 0).unwrap().and_utc() < end {
        days.insert(date.to_string(), Day::default());
        date = date.succ_opt().unwrap();
    }
    let mut all_users = BTreeSet::new();
    let mut applications = Vec::new();
    let mut seen = BTreeSet::new();
    for app in apps {
        if hide_microsoft && app["MicrosoftFirstParty"] == true {
            continue;
        }
        let id = app["AppId"].as_str().unwrap_or("").to_lowercase();
        if id.is_empty() || !seen.insert(id.clone()) {
            continue;
        }
        let (Some(activity), Some(users)) = (
            app["DailyActivity"].as_array(),
            app["UserActivity"].as_array(),
        ) else {
            return json!({"available":false});
        };
        let mut successes = 0;
        let mut attempts = 0;
        let mut app_users = BTreeSet::new();
        for row in activity {
            let Some(day) = days.get_mut(row["Date"].as_str().unwrap_or("")) else {
                continue;
            };
            let (Some(total), Some(success)) = (count(row, "Count"), count(row, "SuccessfulCount"))
            else {
                return json!({"available":false});
            };
            if success > total {
                return json!({"available":false});
            }
            attempts += total;
            successes += success;
            day.attempts += total;
            day.successes += success;
        }
        for row in users {
            let Some(day) = days.get_mut(row["Date"].as_str().unwrap_or("")) else {
                continue;
            };
            let Some(success) = count(row, "SuccessfulCount") else {
                return json!({"available":false});
            };
            if success > 0 {
                if let Some(uid) = row["UserId"].as_str().filter(|id| !id.trim().is_empty()) {
                    let uid = uid.to_lowercase();
                    day.users.insert(uid.clone());
                    app_users.insert(uid.clone());
                    all_users.insert(uid);
                }
            }
        }
        applications.push(json!({"name":app["DisplayName"],"app_id":id,
            "service_principal_id":app["ServicePrincipalId"],"successful_logins":successes,
            "failed_attempts":attempts-successes,"active_users":app_users.len()}));
    }
    applications.sort_by(|a, b| {
        b["successful_logins"]
            .as_u64()
            .cmp(&a["successful_logins"].as_u64())
            .then_with(|| a["app_id"].as_str().cmp(&b["app_id"].as_str()))
    });
    let successes: u64 = days.values().map(|d| d.successes).sum();
    let attempts: u64 = days.values().map(|d| d.attempts).sum();
    let active_apps = applications
        .iter()
        .filter(|a| a["successful_logins"].as_u64().unwrap_or(0) > 0)
        .count();
    let daily:Vec<Value>=days.into_iter().map(|(date,d)| {
        let midnight=chrono::NaiveDate::parse_from_str(&date,"%Y-%m-%d").unwrap().and_hms_opt(0,0,0).unwrap().and_utc();
        let complete=midnight>=start && midnight+Duration::days(1)<=end;
        json!({"date":date,"coverage":if complete {"Complete"} else {"Partial"},
            "successful_logins":d.successes,"failed_attempts":d.attempts-d.successes,"active_users":d.users.len()})
    }).collect();
    json!({"available":true,"from":start,"to":end,"successful_logins":successes,
        "failed_attempts":attempts-successes,"active_users":all_users.len(),"active_apps":active_apps,
        "applications":applications,"daily":daily})
}

#[cfg(test)]
pub async fn verify_migration_summary(c: &mut sqlx::PgConnection) -> anyhow::Result<()> {
    let facts = r#"WITH people AS MATERIALIZED (
      SELECT workspace,'80000000-0000-4000-8000-'||lpad(n::text,12,'0') id,
      jsonb_build_object('DisplayName','Migration Person '||n,'UserPrincipalName','person'||n||'@example.invalid','AccountEnabled',true) data,
      '2026-11-17'::text collected_at,'person'||n||'@example.invalid' upn_key,''::text mail_key,'person'||n name_key
      FROM (VALUES('VALU8',2000),('DSUS',1000)) w(workspace,size) CROSS JOIN LATERAL generate_series(1,size)n
    ), report_people AS(SELECT * FROM people),
    applications AS(SELECT 'VALU8'::text workspace,'app-one'::text id,'{"AppId":"client-one","DisplayName":"App One"}'::jsonb data),
    user_apps AS(SELECT 'VALU8'::text workspace,id user_id,'app-one'::text app_id,'Direct assignment'::text basis,true assigned FROM people WHERE workspace='VALU8' ORDER BY id LIMIT 100),
    source_health AS(SELECT workspace,'{"users":"2026-11-17"}'::jsonb collected,true has_assignments,true has_groups,true has_enterprise FROM (VALUES('VALU8'),('DSUS'))w(workspace)),
    app_summary AS(SELECT NULL::text workspace,NULL::text user_id,0::bigint app_count,'[]'::jsonb apps WHERE false),
    evidence AS(SELECT NULL::text workspace,NULL::text source_id,NULL::text collection,NULL::jsonb data WHERE false)
    "#;
    let mappings = include_str!("insights_migration_mappings.sql");
    let full = format!(
        "{facts}{mappings}{}",
        include_str!("insights_migration_readiness.sql")
    );
    let rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(&full))
        .fetch_all(&mut *c)
        .await?;
    let sql = format!(
        "{facts}{mappings}{}",
        include_str!("insights_migration_summary.sql")
    );
    let summary: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .fetch_one(&mut *c)
        .await?;
    anyhow::ensure!(
        rows.len() == 2000
            && summary["metrics"]["users"] == 2000
            && summary["metrics"]["connected"] == 1000
            && summary["metrics"]["unmatched"] == 1000
            && summary["metrics"]["users_with_app_gaps"] == 100,
        "Migration summary totals differ: {summary}"
    );
    for field in ["readiness", "match_status", "disposition"] {
        let mut counts = BTreeMap::<String, usize>::new();
        for r in &rows {
            *counts
                .entry(r[field].as_str().unwrap_or("Unknown").to_owned())
                .or_default() += 1;
        }
        let expected: Vec<Value> = counts
            .into_iter()
            .map(|(label, count)| json!({"label":label,"count":count}))
            .collect();
        anyhow::ensure!(
            summary["breakdowns"][field] == json!(expected),
            "Migration summary differs from full assessment for {field}"
        );
    }
    anyhow::ensure!(
        serde_json::to_vec(&summary)?.len() < 2000,
        "Dashboard serialized assessment rows instead of aggregates"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn distinct_users_scopes_and_missing_evidence() {
        let meta = json!({"ThirtyDayWindowStartUtc":"2026-11-01T12:00:00Z","ThirtyDayWindowEndUtc":"2026-11-03T12:00:00Z","ThirtyDaySignInCountStatus":"Complete","UserActivityAvailable":true});
        let a = json!({"AppId":"a","DailyActivity":[{"Date":"2026-11-02","Count":4,"SuccessfulCount":3}],"UserActivity":[{"Date":"2026-11-02","UserId":"u","SuccessfulCount":3}]});
        let mut b = a.clone();
        b["AppId"] = json!("b");
        b["MicrosoftFirstParty"] = json!(true);
        let rows = vec![a.clone(), a, b];
        let all = summarize(&meta, &rows, false);
        assert_eq!(all["successful_logins"], 6);
        assert_eq!(all["active_users"], 1);
        assert_eq!(all["active_apps"], 2);
        assert_eq!(all["daily"][0]["coverage"], "Partial");
        assert_eq!(all["daily"][1]["coverage"], "Complete");
        assert_eq!(summarize(&meta, &rows, true)["successful_logins"], 3);
        assert_eq!(summarize(&Value::Null, &rows, false)["available"], false);
        assert_eq!(
            summarize(&meta, &[json!({"AppId":"broken"})], false)["available"],
            false
        );
        assert_eq!(summarize(&meta, &[], false)["successful_logins"], 0);
    }
}
