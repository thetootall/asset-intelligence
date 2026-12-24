//! Real collector orchestration against an isolated database and HTTP fixture.
use super::*;
use axum::{
    extract::State,
    http::{StatusCode, Uri},
    response::{IntoResponse, Response},
    routing::get,
    Json, Router,
};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex,
};

const DEVICE: &str = "22222222-2222-4222-8222-222222222222";
const TENANT: &str = "33333333-3333-4333-8333-333333333333";

#[derive(Clone, Default)]
struct Fixture {
    phase: Arc<AtomicUsize>,
    requests: Arc<Mutex<Vec<String>>>,
}

async fn response(
    State(state): State<Fixture>,
    uri: Uri,
    headers: axum::http::HeaderMap,
) -> Response {
    state.requests.lock().unwrap().push(uri.to_string());
    let phase = state.phase.load(Ordering::SeqCst);
    let path = uri.path();
    if path.starts_with("/reports/") {
        if phase >= 20 && path.contains("period=") {
            if phase == 21 && path.contains("OneDrive") {
                return StatusCode::FORBIDDEN.into_response();
            }
            let period = crate::m365_snapshots::PERIODS
                .into_iter()
                .find(|period| path.contains(period))
                .unwrap();
            return format!("\u{feff}Report Refresh Date,Report Period,User Principal Name,Team Id,Site Id,Used Windows\r\n2026-12-01,{},fixture@example.com,{DEVICE},{DEVICE},Yes\r\n", &period[1..]).into_response();
        }
        if phase == 10 && path.contains("OneDrive") {
            return StatusCode::FORBIDDEN.into_response();
        }
        let refresh = if phase == 10 {
            "2026-11-10"
        } else {
            "2026-11-11"
        };
        return format!("\u{feff}Report Refresh Date,User Principal Name,Owner Principal Name,Site URL\n{refresh},fixture@example.com,fixture@example.com,https://example.com/site\n").into_response();
    }
    let mut data = if path == "/applications/delta" {
        json!({"value":[{"id":DEVICE}],"@odata.deltaLink":"registrations/1"})
    } else if path == "/applications" {
        json!({"value":[{"id":DEVICE,"owners":[{"id":TENANT,"displayName":"Fixture registration owner"}]}]})
    } else if path == "/registrations/1" {
        json!({"value":[],"@odata.deltaLink":"registrations/2"})
    } else if path == format!("/applications/{DEVICE}") {
        json!({"id":DEVICE,"appId":DEVICE,"displayName":"Fixture","web":{"redirectUris":["https://example.com/callback"]}})
    } else if path == "/auditLogs/directoryAudits" {
        let url = reqwest::Url::parse(&format!("http://localhost{uri}")).unwrap();
        let filter = url
            .query_pairs()
            .find(|(key, _)| key == "$filter")
            .unwrap()
            .1
            .into_owned();
        // Reject the old fractional / decoded-plus query, as Graph does.
        let bounds: Vec<_> = filter
            .split_whitespace()
            .filter(|v| v.starts_with("20"))
            .collect();
        if bounds.len() != 2 || bounds.iter().any(|v| v.len() != 20 || !v.ends_with('Z')) {
            return StatusCode::BAD_REQUEST.into_response();
        }
        if filter.contains("GroupManagement") && matches!(phase, 30 | 32) {
            let end: chrono::DateTime<Utc> = bounds[1].parse().unwrap();
            return Json(json!({"value":[{
                "category":"GroupManagement","result":"success",
                "activityDateTime":end - chrono::Duration::hours(1),
                "targetResources":[{"id":DEVICE,"type":"Group"}],
            }]}))
            .into_response();
        }
        json!({"value":[]})
    } else if path == "/groups/delta" {
        json!({"value":[{"id":DEVICE}],"@odata.deltaLink":"group-cursor/1"})
    } else if path == "/group-cursor/1" {
        json!({"value":[],"@odata.deltaLink":"group-cursor/2"})
    } else if path == "/group-cursor/2" {
        json!({"value":[],"@odata.deltaLink":"group-cursor/3"})
    } else if path == "/groups" {
        let url = reqwest::Url::parse(&format!("http://localhost{uri}")).unwrap();
        let expand = url
            .query_pairs()
            .find(|(key, _)| key == "$expand")
            .unwrap()
            .1;
        match expand.as_ref() {
            "owners($select=id,displayName)" if phase == 32 => {
                return StatusCode::FORBIDDEN.into_response();
            }
            "owners($select=id,displayName)" if phase == 30 => {
                json!({"value":[{"id":DEVICE, "owners":[{"id":TENANT,"displayName":"Fixture group owner"}],"owners@odata.count":2}]})
            }
            "owners($select=id,displayName)" => json!({"value":[{"id":DEVICE, "owners":[]}]}),
            "members($select=id)" if phase >= 31 => {
                assert!(url.query_pairs().any(|(key, value)| {
                    key == "$filter" && value == "securityEnabled eq true"
                }));
                json!({"value":[{"id":DEVICE, "members":[{"id":TENANT}]}]})
            }
            _ => panic!("Unexpected group relationship query {uri}"),
        }
    } else if path == format!("/groups/{DEVICE}/owners") {
        json!({"value":[{"id":TENANT,"displayName":"Fixture group owner"},{"id":DEVICE}]})
    } else if path == format!("/groups/{DEVICE}") {
        json!({"id":DEVICE,"displayName":"Fixture group","securityEnabled":true,"mailEnabled":false,"onPremisesSyncEnabled":null,"groupTypes":[]})
    } else if path == format!("/groups/{DEVICE}/transitiveMembers/microsoft.graph.user") {
        json!({"value":[]})
    } else if path == "/devices/delta" {
        json!({"value":[{"id":DEVICE}],"@odata.deltaLink":"cursor/1"})
    } else if path == "/cursor/1" {
        json!({"value":[],"@odata.deltaLink":"cursor/2"})
    } else if path == "/cursor/2" {
        json!({"value":[{"id":DEVICE}],"@odata.deltaLink":"cursor/3"})
    } else if path == "/cursor/3" {
        json!({"value":[{"id":DEVICE,"@removed":{"reason":"deleted"}}],"@odata.deltaLink":"cursor/4"})
    } else if path.ends_with("/registeredOwners") || path.ends_with("/registeredUsers") {
        json!({"value":[]})
    } else if path == format!("/devices/{DEVICE}") {
        if phase == 2 {
            // Malformed hydration must not advance the accepted cursor.
            json!({"id":DEVICE,"deviceId":"invalid"})
        } else {
            json!({"id":DEVICE,"deviceId":DEVICE,"displayName":if phase == 0 {"Before"} else {"After"}})
        }
    } else {
        panic!("Unexpected fixture request {uri}");
    };
    if let Some(cursor) = data["@odata.deltaLink"].as_str() {
        data["@odata.deltaLink"] = json!(format!(
            "http://{}/{}",
            headers["host"].to_str().unwrap(),
            cursor
        ));
    }
    Json(data).into_response()
}

async fn source(pool: &PgPool, id: &str) -> Result<()> {
    sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,freshness_hours) VALUES($1,'Fixture','Fixture',24) ON CONFLICT(id) DO UPDATE SET enabled=true"))
        .bind(id).execute(pool).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,'Fixture','Fixture','initial',$2)"))
        .bind(id).bind(json!({"tenant_id":TENANT})).execute(pool).await?;
    Ok(())
}

async fn run(pool: &PgPool, source: &str) -> Result<Uuid> {
    let run = Uuid::new_v4();
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.runs(id,actor,sources,status) VALUES($1,'fixture',$2,'Running')",
    ))
    .bind(run)
    .bind(json!([source]))
    .execute(pool)
    .await?;
    Ok(run)
}

async fn cursor(pool: &PgPool) -> Result<String> {
    Ok(sqlx::query_scalar(&crate::tenants::sql(
        "SELECT cursor FROM collection.checkpoints WHERE source_id='entra_devices'",
    ))
    .fetch_one(pool)
    .await?)
}

async fn exercise(pool: &PgPool, root: &std::path::Path) -> Result<()> {
    let fixture = Fixture::default();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
    let address = listener.local_addr()?;
    let app = Router::new()
        .fallback(get(response))
        .with_state(fixture.clone());
    let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
    let mut graph = crate::graph::Graph::fixture(format!("http://{address}/"))?;
    graph.bind_calls(
        "entra_devices",
        &json!(crate::collector_scope::defaults("entra_devices")),
    )?;
    source(pool, "entra_devices").await?;

    for phase in 0..=3 {
        fixture.phase.store(phase, Ordering::SeqCst);
        fixture.requests.lock().unwrap().clear();
        let run = run(pool, "entra_devices").await?;
        let path = root.join(run.to_string());
        std::fs::create_dir_all(&path)?;
        if phase == 2 {
            assert!(
                collect(pool, &mut graph, run, "entra_devices", TENANT, &path)
                    .await
                    .is_err()
            );
            assert!(cursor(pool).await?.ends_with("/cursor/2"));
            assert_eq!(
                retained_record(pool, "entra_devices", DEVICE)
                    .await?
                    .unwrap()["DisplayName"],
                "Before"
            );
            fixture.phase.store(3, Ordering::SeqCst);
        }
        collect(pool, &mut graph, run, "entra_devices", TENANT, &path).await?;
        assert!(cursor(pool)
            .await?
            .ends_with(&format!("/cursor/{}", phase + 1)));
        let calls = fixture.requests.lock().unwrap().clone();
        if phase == 1 {
            assert!(calls.iter().any(|v| v == "/cursor/1"));
            assert!(!calls
                .iter()
                .any(|v| v.starts_with(&format!("/devices/{DEVICE}?"))));
            let changes: i64 = sqlx::query_scalar(&crate::tenants::sql(
                "SELECT count(*) FROM collection.changes WHERE run_id=$1",
            ))
            .bind(run)
            .fetch_one(pool)
            .await?;
            assert_eq!(
                changes, 0,
                "Unchanged delta must not rewrite accepted devices"
            );
        }
        if phase == 2 {
            assert_eq!(
                calls.iter().filter(|v| v.as_str() == "/cursor/2").count(),
                1,
                "Resume must reuse the saved plan"
            );
            assert_eq!(
                retained_record(pool, "entra_devices", DEVICE)
                    .await?
                    .unwrap()["DisplayName"],
                "After"
            );
        }
    }
    assert!(retained_record(pool, "entra_devices", DEVICE)
        .await?
        .is_none());
    let retained: (String, String) = sqlx::query_as(&crate::tenants::sql("SELECT data->>'DisplayName',retirement_reason FROM source_records WHERE source_id='entra_devices' AND collection='Resources' AND object_id=$1"))
        .bind(DEVICE).fetch_one(pool).await?;
    assert_eq!(retained, ("After".into(), "RemovedUpstream".into()));
    let prior: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM collection.record_versions WHERE source_id='entra_devices' AND collection='Resources' AND data->>'DisplayName'='Before'"))
        .fetch_one(pool).await?;
    assert_eq!(prior, 1);
    graph_relationship_reports(pool, &mut graph, &fixture, root).await?;
    registrations_and_dated_reports(pool, &mut graph, &fixture).await?;
    period_snapshot_archive(pool, &mut graph, &fixture).await?;
    crate::insights_m365::verify_archive(pool, TENANT).await?;
    crate::m365_retention::verify(pool, TENANT).await?;
    server.abort();
    sign_in_recovery(pool).await?;
    Ok(())
}

async fn graph_relationship_reports(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    fixture: &Fixture,
    root: &std::path::Path,
) -> Result<()> {
    source(pool, "users").await?;
    source(pool, "groups").await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=$1 WHERE id='users'"))
        .bind(json!({"tenant_id":TENANT,"collection_contract_version":VERSION,"collection_status":"Complete"}))
        .execute(pool)
        .await?;
    let application = App {
        pool: pool.clone(),
        auth: "proxy".into(),
        read_only: true,
        source_root: None,
    };
    let mut headers = HeaderMap::new();
    headers.insert("x-auth-request-email", "fixture@example.invalid".parse()?);
    headers.insert("x-auth-request-groups", "asset-admin".parse()?);
    let status_column = "GraphRelationshipStatus_groupOwners";
    let eligible_column = "GraphRelationshipEmptyEligible_groupOwners";
    let members_column = "GraphRelationshipStatus_directMembers";
    let standard_scope = json!(crate::collector_scope::defaults("groups"));
    let mut expanded_scope = standard_scope.clone();
    expanded_scope["graph_relationships"]
        .as_array_mut()
        .unwrap()
        .push(json!({
            "key":"directMembers","navigation":"members","page_size":25,
            "parent_filter":{"securityEnabled":true}
        }));
    for (phase, owner_status) in [(30, "Observed"), (31, "NotReturned"), (32, "Unknown")] {
        fixture.phase.store(phase, Ordering::SeqCst);
        fixture.requests.lock().unwrap().clear();
        graph.bind_calls(
            "groups",
            if phase == 30 {
                &standard_scope
            } else {
                &expanded_scope
            },
        )?;
        let run = run(pool, "groups").await?;
        // A quiet run and a later event deliberately cross the upstream retention cap.
        let day_one: chrono::DateTime<Utc> = "2025-01-01T02:00:00Z".parse()?;
        let day = day_one
            + chrono::Duration::days(match phase {
                30 => 0,
                31 => 365,
                _ => 366,
            });
        sqlx::query(&crate::tenants::sql(
            "UPDATE collection.runs SET created_at=$2 WHERE id=$1",
        ))
        .bind(run)
        .bind(day)
        .execute(pool)
        .await?;
        let path = root.join(run.to_string());
        std::fs::create_dir_all(&path)?;
        collect(pool, graph, run, "groups", TENANT, &path).await?;
        let calls = fixture.requests.lock().unwrap().clone();
        assert_eq!(
            calls
                .iter()
                .any(|uri| uri.starts_with(&format!("/groups/{DEVICE}?"))),
            phase == 30,
            "Relationship-only changes must publish without rehydrating the base group"
        );
        if phase > 30 {
            assert!(calls.iter().any(|uri| uri.starts_with("/group-cursor/")));
            assert!(calls
                .iter()
                .any(|uri| uri.starts_with("/groups?") && uri.contains("members")));
        }
        let name_column = "GraphRelationshipDisplayNames_groupOwners";
        let unreadable_column = "GraphRelationshipUnreadableNameCount_groupOwners";
        let mut columns = vec![
            status_column,
            eligible_column,
            name_column,
            unreadable_column,
        ];
        if phase > 30 {
            columns.push(members_column);
        }
        let report = crate::insights::record_data(
            &application,
            &headers,
            serde_json::from_value(json!({
                "source":"groups","collection":"Resources","columns":json!(columns).to_string(),
                "filters":json!([
                    {"column":status_column,"type":"text","op":"eq","value":owner_status},
                    {"column":eligible_column,"type":"boolean","op":"eq","value":"true"}
                ]).to_string()
            }))?,
        )
        .await
        .expect("published relationship fields should be selectable and filterable");
        assert_eq!(report["rows"].as_array().unwrap().len(), 1, "{report}");
        assert_eq!(report["rows"][0][status_column], owner_status);
        assert_eq!(report["rows"][0][eligible_column], true);
        if phase == 30 {
            assert_eq!(report["rows"][0][name_column], "Fixture group owner");
            assert_eq!(report["rows"][0][unreadable_column], 1);
        } else {
            assert!(report["rows"][0][name_column].is_null());
        }
        let expected = if phase == 32 { day } else { day_one } - chrono::Duration::hours(1);
        let retained: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT data FROM source_current_records WHERE source_id='groups' AND collection='Resources' AND object_id=$1",
        ))
        .bind(DEVICE)
        .fetch_one(pool)
        .await?;
        assert_eq!(retained["LastObservedChangeAt"], json!(expected));
        let coverage: Value = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT metadata->'DirectoryAuditCoverage' FROM source_documents WHERE id='groups'",
        ))
        .fetch_one(pool)
        .await?;
        assert_eq!(coverage["Status"], "CompleteWindow");
        assert_eq!(coverage["End"], json!(day));
        if phase == 31 {
            assert!(
                coverage["Gap"].is_object(),
                "Expired upstream days are a coverage gap"
            );
        }

        if phase > 30 {
            assert_eq!(report["rows"][0][members_column], "Observed");
        }
    }
    let active: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT count(*) FROM source_current_records WHERE source_id='groups' AND collection='Resources' AND object_id=$1",
    ))
    .bind(DEVICE)
    .fetch_one(pool)
    .await?;
    assert_eq!(
        active, 1,
        "Relationship changes must not create duplicate groups"
    );
    crate::group_activity::verify_dashboard_fixture(&application, &headers).await?;
    Ok(())
}

async fn registrations_and_dated_reports(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    fixture: &Fixture,
) -> Result<()> {
    source(pool, "enterprise").await?;
    graph.bind_calls(
        "enterprise",
        &json!(crate::collector_scope::defaults("enterprise")),
    )?;
    for phase in 0..2 {
        fixture.phase.store(phase, Ordering::SeqCst);
        fixture.requests.lock().unwrap().clear();
        let run = run(pool, "enterprise").await?;
        let path = crate::tenants::staging_root()?.join(run.to_string());
        std::fs::create_dir_all(&path)?;
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.plans(run_id,source_id,base_imported_at,inventory,changed_ids,contract_version,dependencies) SELECT $1,id,imported_at,'[]','[]',$2,'{}' FROM source_documents WHERE id='enterprise'"))
            .bind(run).bind(VERSION).execute(pool).await?;
        let data = crate::collection_enrichment::enterprise_inputs(pool, graph, run, &path).await?;
        let bound = graph.registration_relationships.take();
        let earlier_requests = std::mem::take(&mut *fixture.requests.lock().unwrap());
        let resumed =
            crate::collection_enrichment::enterprise_inputs(pool, graph, run, &path).await?;
        assert_eq!(
            resumed, data,
            "Completed registration snapshot must survive changed current recipes"
        );
        assert!(
            fixture.requests.lock().unwrap().is_empty(),
            "Resume must not recollect staged owners"
        );
        *fixture.requests.lock().unwrap() = earlier_requests;
        graph.registration_relationships = bound;
        assert_eq!(
            data["registrations"][DEVICE]["web"]["redirectUris"][0],
            "https://example.com/callback"
        );
        assert_eq!(
            data["registrations"][DEVICE]["GraphRelationshipDisplayNames_registrationOwners"],
            "Fixture registration owner"
        );
        let mut tx = pool.begin().await?;
        crate::collection_publish::metadata(&mut tx, run, "enterprise", TENANT, "fixture").await?;
        tx.commit().await?;
        let cursor: String = sqlx::query_scalar(&crate::tenants::sql("SELECT metadata->>'ApplicationRegistrationCursor' FROM source_documents WHERE id='enterprise'"))
            .fetch_one(pool).await?;
        assert!(cursor.ends_with(&format!("/registrations/{}", phase + 1)));
        if phase == 1 {
            let calls = fixture.requests.lock().unwrap().clone();
            assert_eq!(
                calls
                    .iter()
                    .filter(|r| r.starts_with("/applications/"))
                    .count(),
                0
            );
            assert!(calls.iter().any(|r| r == "/registrations/1"));
        }
        std::fs::remove_dir_all(path)?;
    }
    source(pool, "m365").await?;
    graph.bind_calls("m365", &json!(crate::collector_scope::defaults("m365")))?;
    let seed = run(pool, "m365").await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.coverage(source_id,scope,window_start,window_end,run_id) SELECT 'm365',scope,day,day+interval '1 day',$1 FROM generate_series('2026-10-13'::timestamptz,'2026-11-09'::timestamptz,interval '1 day') day CROSS JOIN unnest(ARRAY['teams','onedrive']) scope"))
        .bind(seed).execute(pool).await?;
    for phase in 10..=11 {
        fixture.phase.store(phase, Ordering::SeqCst);
        fixture.requests.lock().unwrap().clear();
        let run = run(pool, "m365").await?;
        sqlx::query(&crate::tenants::sql(
            "UPDATE collection.runs SET created_at='2026-11-12T12:00:00Z' WHERE id=$1",
        ))
        .bind(run)
        .execute(pool)
        .await?;
        let path = crate::tenants::staging_root()?.join(run.to_string());
        std::fs::create_dir_all(&path)?;
        crate::m365_days::prepare(pool, graph, run, &path).await?;
        crate::m365_days::publish(pool, run, TENANT).await?;
        let count: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.coverage WHERE source_id='m365'",
        ))
        .fetch_one(pool)
        .await?;
        assert_eq!(
            count,
            if phase == 10 { 57 } else { 60 },
            "Lagged or unavailable reports cannot advance coverage"
        );
        assert_eq!(
            fixture.requests.lock().unwrap().len(),
            if phase == 10 { 4 } else { 3 },
            "Only uncovered report dates are requested"
        );
        crate::m365_days::publish(pool, run, TENANT).await?;
        let rows: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='m365' AND collection='ReportRows'"))
            .fetch_one(pool).await?;
        assert_eq!(rows, if phase == 10 { 1 } else { 4 });
        std::fs::remove_dir_all(path)?;
    }
    Ok(())
}

async fn period_snapshot_archive(
    pool: &PgPool,
    graph: &mut crate::graph::Graph,
    fixture: &Fixture,
) -> Result<()> {
    for phase in 20..=21 {
        fixture.phase.store(phase, Ordering::SeqCst);
        fixture.requests.lock().unwrap().clear();
        let run = run(pool, "m365").await?;
        sqlx::query(&crate::tenants::sql(
            "UPDATE collection.runs SET m365_periods=$2 WHERE id=$1",
        ))
        .bind(run)
        .bind(json!(crate::m365_snapshots::PERIODS))
        .execute(pool)
        .await?;
        let root = crate::tenants::staging_root()?.join(run.to_string());
        std::fs::create_dir_all(&root)?;
        crate::m365_snapshots::prepare(pool, graph, run, &root).await?;
        assert_eq!(fixture.requests.lock().unwrap().len(), 28);
        // Saved snapshots are reused on same-run resume, with no new requests.
        fixture.requests.lock().unwrap().clear();
        crate::m365_snapshots::prepare(pool, graph, run, &root).await?;
        assert!(fixture.requests.lock().unwrap().is_empty());
        let path = root.join("m365-snapshot-teams_user-D7.jsonl");
        let original = std::fs::read(&path)?;
        std::fs::write(&path, b"corrupt")?;
        assert!(crate::m365_snapshots::prepare(pool, graph, run, &root)
            .await
            .is_err());
        std::fs::write(&path, &original)?;
        crate::m365_snapshots::publish(pool, run, TENANT).await?;
        crate::m365_snapshots::publish(pool, run, TENANT).await?;
        // Dated publisher must ignore snapshot partitions, and period snapshots
        // must never create daily coverage claims.
        crate::m365_days::publish(pool, run, TENANT).await?;
        let receipts: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots'")).fetch_one(pool).await?;
        assert_eq!(receipts, if phase == 20 { 28 } else { 56 });
        let rows: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='m365' AND collection='SnapshotRows'")).fetch_one(pool).await?;
        assert_eq!(
            rows, 28,
            "Unchanged payloads deduplicate; failed collection preserves earlier payloads"
        );
        let captured: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND data->>'Status'='Captured'")).fetch_one(pool).await?;
        assert_eq!(captured, if phase == 20 { 28 } else { 52 });
        let invalid: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND (data->>'TenantId'<>$1 OR data->>'CollectedAt' IS NULL OR data->>'PayloadId' IS NULL)")).bind(TENANT).fetch_one(pool).await?;
        assert_eq!(invalid, 0);
        let daily: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM collection.coverage WHERE source_id='m365'",
        ))
        .fetch_one(pool)
        .await?;
        assert_eq!(daily, 60);
        std::fs::remove_dir_all(root)?;
    }
    // Scheduled/default jobs freeze D7 only; explicit all-period runs do not change it.
    fixture.phase.store(20, Ordering::SeqCst);
    fixture.requests.lock().unwrap().clear();
    let daily_run = run(pool, "m365").await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.nightly_slots(day,scenario,run_id,not_before,expires_at) VALUES('2026-12-06','m365',$1,'2026-12-06T09:00:00Z','2026-12-06T12:00:00Z')"))
        .bind(daily_run).execute(pool).await?;
    let root = crate::tenants::staging_root()?.join(daily_run.to_string());
    std::fs::create_dir_all(&root)?;
    crate::m365_snapshots::prepare(pool, graph, daily_run, &root).await?;
    let receipt: Value = serde_json::from_slice(&std::fs::read(
        root.join("m365-snapshot-teams_user-D7.jsonl"),
    )?)?;
    assert_eq!(receipt["WeeklyEligible"], true);
    assert_eq!(receipt["ScheduledDay"], "2026-12-06");
    let requests = fixture.requests.lock().unwrap().clone();
    assert_eq!(requests.len(), 7);
    assert!(requests.iter().all(|r| r.contains("D7")));
    std::fs::remove_dir_all(root)?;
    Ok(())
}

async fn sign_in_recovery(pool: &PgPool) -> Result<()> {
    source(pool, "access").await?;
    let run = run(pool, "access").await?;
    sqlx::query(&crate::tenants::sql(
        "UPDATE collection.runs SET created_at='2026-11-12T12:00:00Z' WHERE id=$1",
    ))
    .bind(run)
    .execute(pool)
    .await?;
    let day = "2026-10-13";
    let prefix = json!({"Id":"prefix","AppId":"app","UserId":"user","Date":day,"CreatedDateTime":"2026-10-13T10:00:00Z"});
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.activity_days(tenant_id,day,window_start,window_end,events,run_id) VALUES($1,'2026-10-13','2026-10-13T00:00:00Z','2026-10-13T13:00:00Z',$2,$3)"))
        .bind(TENANT).bind(json!([prefix])).bind(run).execute(pool).await?;
    let mut tx = pool.begin().await?;
    crate::collection_store::put(
        &mut tx,
        run,
        "access",
        "SignInEvents",
        TENANT,
        &[crate::collection_store::row("prefix", "app", 1, &prefix)],
    )
    .await?;
    tx.commit().await?;
    let events: Vec<Value> = (0..201).map(|n| json!({"Id":format!("event-{n}"),"AppId":"app","UserId":"user","Date":day,"CreatedDateTime":"2026-10-13T14:00:00Z"})).collect();
    let bytes = serde_json::to_vec(&events)?;
    let hash = format!("{:x}", Sha256::digest(&bytes));
    let path = crate::tenants::staging_root()?.join(run.to_string());
    std::fs::create_dir_all(&path)?;
    std::fs::write(path.join(format!("access-{day}.jsonl")), bytes)?;
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.batches(run_id,source_id,sha256) VALUES($1,'access','fixture')",
    ))
    .bind(run)
    .execute(pool)
    .await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO collection.enrichment_partitions(run_id,source_id,partition_key,sha256) VALUES($1,'access',$2,$3)"))
        .bind(run).bind(day).bind(&hash).execute(pool).await?;
    sqlx::raw_sql(&crate::tenants::sql("CREATE FUNCTION fixture_interrupt() RETURNS trigger LANGUAGE plpgsql AS $$ BEGIN IF NEW.object_id='event-200' THEN RAISE EXCEPTION 'fixture interruption'; END IF; RETURN NEW; END $$; CREATE TRIGGER fixture_interrupt BEFORE INSERT ON source_records FOR EACH ROW EXECUTE FUNCTION fixture_interrupt();"))
        .execute(pool).await?;
    assert!(
        crate::collection_activity::publish_events(pool, run, TENANT)
            .await
            .is_err()
    );
    let count: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='access' AND collection='SignInEvents'"))
        .fetch_one(pool).await?;
    assert_eq!(
        count, 201,
        "The accepted prefix and first 200 writes must survive interruption"
    );
    let end: String = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT window_end::text FROM collection.activity_days WHERE tenant_id=$1",
    ))
    .bind(TENANT)
    .fetch_one(pool)
    .await?;
    assert!(
        end.contains("13:00:00"),
        "Incomplete day must not advance coverage"
    );
    sqlx::raw_sql(&crate::tenants::sql(
        "DROP TRIGGER fixture_interrupt ON source_records; DROP FUNCTION fixture_interrupt();",
    ))
    .execute(pool)
    .await?;
    crate::collection_activity::publish_events(pool, run, TENANT).await?;
    crate::collection_activity::publish_events(pool, run, TENANT).await?;
    let count: i64 = sqlx::query_scalar(&crate::tenants::sql("SELECT count(*) FROM source_current_records WHERE source_id='access' AND collection='SignInEvents'"))
        .fetch_one(pool).await?;
    assert_eq!(
        count, 202,
        "Resume and replay must not duplicate accepted events"
    );
    let cache: Value = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT events FROM collection.activity_days WHERE tenant_id=$1",
    ))
    .bind(TENANT)
    .fetch_one(pool)
    .await?;
    assert_eq!(cache.as_array().unwrap().len(), 202);
    assert!(
        cache.as_array().unwrap().contains(&prefix),
        "The prefix outside the current report window remains retained"
    );
    let versions: i64 = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT count(*) FROM collection.record_versions WHERE source_id='access'",
    ))
    .fetch_one(pool)
    .await?;
    assert_eq!(versions, 0, "Replayed unchanged events are not revisions");
    std::fs::remove_dir_all(path)?;
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
async fn actual_collector_delta_no_change_failure_resume_and_removal() -> Result<()> {
    let options: sqlx::postgres::PgConnectOptions =
        std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?.parse()?;
    ensure!(
        options
            .get_database()
            .is_some_and(|db| db.starts_with("sam_mcp_test")),
        "Disposable database required"
    );
    let admin = PgPool::connect_with(options.clone()).await?;
    let name = format!("sam_mcp_test_incremental_{}", Uuid::new_v4().simple());
    sqlx::query(&crate::tenants::sql(&format!("CREATE DATABASE {name}")))
        .execute(&admin)
        .await?;
    let pool = PgPool::connect_with(options.database(&name)).await?;
    let root = std::env::temp_dir().join(&name);
    let result = async {
        sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection"))
            .execute(&pool)
            .await?;
        crate::schema_bootstrap::run_migrations(&pool).await?;
        exercise(&pool, &root).await?;
        verify_change_pages(&pool).await?;
        crate::relationships::verify_incremental_activity_readers(&pool, TENANT).await
    }
    .await;
    pool.close().await;
    sqlx::query(&crate::tenants::sql(&format!("DROP DATABASE {name}")))
        .execute(&admin)
        .await?;
    if root.exists() {
        std::fs::remove_dir_all(root)?;
    }
    result
}

// Execute the real handler: bounded pages must retain full before/after details,
// stable IDs, column sorts and search behavior after late JSON serialization.
async fn verify_change_pages(pool: &PgPool) -> Result<()> {
    let id = run(pool, "users").await?;
    for n in 0..105 {
        sqlx::query(&crate::tenants::sql("INSERT INTO collection.changes(run_id,source_id,object_id,change_type,after_data) VALUES($1,'users',$2,'Added',$3)"))
            .bind(id).bind(format!("object-{n:03}"))
            .bind(json!({"DisplayName":format!("Row {n:03}"),"Nested":{"retained":true},"Detail":"x".repeat(8192)})).execute(pool).await?;
    }
    let app = App {
        pool: pool.clone(),
        auth: "proxy".into(),
        read_only: true,
        source_root: None,
    };
    let mut headers = HeaderMap::new();
    headers.insert("x-auth-request-email", "fixture@example.invalid".parse()?);
    headers.insert("x-auth-request-groups", "asset-admin".parse()?);
    let first = changes(
        State(app.clone()),
        headers.clone(),
        Path(id),
        Query(ChangeFilter {
            offset: Some(0),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(first["rows"].as_array().unwrap().len(), 100);
    assert_eq!(first["next_after"], 100);
    assert_eq!(first["rows"][0]["object_id"], "object-000");
    assert_eq!(first["rows"][0]["after_data"]["Nested"]["retained"], true);
    assert_eq!(
        first["rows"][0]["after_data"]["Detail"]
            .as_str()
            .unwrap()
            .len(),
        8192
    );
    let second = changes(
        State(app.clone()),
        headers.clone(),
        Path(id),
        Query(ChangeFilter {
            offset: Some(100),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(second["rows"].as_array().unwrap().len(), 5);
    assert!(second["next_after"].is_null());
    assert_eq!(second["rows"][0]["object_id"], "object-100");
    let sorted = changes(
        State(app.clone()),
        headers.clone(),
        Path(id),
        Query(ChangeFilter {
            offset: Some(0),
            sort: Some("name".into()),
            direction: Some("desc".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(sorted["rows"][0]["object_id"], "object-104");
    let searched = changes(
        State(app),
        headers,
        Path(id),
        Query(ChangeFilter {
            offset: Some(0),
            q: Some("Row 042".into()),
            ..Default::default()
        }),
    )
    .await
    .unwrap()
    .0;
    assert_eq!(searched["rows"].as_array().unwrap().len(), 1);
    assert_eq!(searched["rows"][0]["object_id"], "object-042");
    Ok(())
}
