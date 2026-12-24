//! Exact retained M365 captures. No daily reconstruction or implicit zeros.
use crate::{invalid, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::Html,
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};

pub(crate) fn definition(report: &str) -> ApiResult<Value> {
    let (label, identity, name, metrics): (&str, &str, &str, &[&str]) = match report {
        "teams_user" => (
            "Teams user activity",
            "User Principal Name",
            "User Principal Name",
            &[
                "Team Chat Message Count",
                "Private Chat Message Count",
                "Call Count",
                "Meeting Count",
                "Meetings Organized Count",
                "Meetings Attended Count",
            ],
        ),
        "teams_team" => (
            "Teams team activity",
            "Team Id",
            "Team Name",
            &[
                "Active Users",
                "Active Channels",
                "Guests",
                "Reactions",
                "Meetings Organized",
                "Post Messages",
                "Reply Messages",
                "Channel Messages",
                "Urgent Messages",
                "Mentions",
            ],
        ),
        "teams_device" => (
            "Teams client usage",
            "User Principal Name",
            "User Principal Name",
            &[
                "Used Windows",
                "Used Mac",
                "Used Linux",
                "Used Web",
                "Used iOS",
                "Used Android Phone",
                "Used Chrome OS",
                "Used Windows Phone",
            ],
        ),
        "sharepoint_user" => (
            "SharePoint user activity",
            "User Principal Name",
            "User Principal Name",
            &[
                "Viewed Or Edited File Count",
                "Synced File Count",
                "Shared Internally File Count",
                "Shared Externally File Count",
                "Visited Page Count",
            ],
        ),
        "sharepoint_site" => (
            "SharePoint site usage",
            "Site Id",
            "Site URL",
            &[
                "Storage Used (Byte)",
                "File Count",
                "Active File Count",
                "Page View Count",
                "Visited Page Count",
            ],
        ),
        "onedrive" => (
            "OneDrive account usage",
            "Site Id",
            "Owner Principal Name",
            &["Storage Used (Byte)", "File Count", "Active File Count"],
        ),
        "exchange" => (
            "Exchange mailbox usage",
            "User Principal Name",
            "Display Name",
            &[
                "Storage Used (Byte)",
                "Item Count",
                "Deleted Item Count",
                "Deleted Item Size (Byte)",
            ],
        ),
        _ => return Err(invalid("Unsupported M365 report.")),
    };
    Ok(
        json!({"id":report,"label":label,"identity":identity,"name":name,"metrics":metrics.iter().map(|m|json!({"id":m,"unit":if report=="teams_device"{"users using this client"}else if m.contains("Byte"){"bytes"}else{"count"}})).collect::<Vec<_>>()}),
    )
}
pub(crate) async fn tenant(app: &App) -> ApiResult<String> {
    Ok(sqlx::query_scalar::<_,Option<String>>(&crate::tenants::sql("SELECT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='m365'"))
        .fetch_optional(&app.pool).await?.flatten().unwrap_or_default())
}
async fn catalog(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    let reports: Vec<Value> = crate::m365_snapshots::REPORTS
        .iter()
        .map(|(r, _)| definition(r))
        .collect::<ApiResult<_>>()?;
    Ok(Json(
        json!({"reports":reports,"periods":crate::m365_snapshots::PERIODS,"scope":"Retained rolling reports, not daily activity. Client usage counts users, not physical devices. Totals sum report rows; users may appear in more than one team or site."}),
    ))
}
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct Snapshots {
    report: String,
    period: Option<String>,
    before: Option<String>,
}
async fn snapshots(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Snapshots>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    definition(&q.report)?;
    if q.period
        .as_deref()
        .is_some_and(|p| !crate::m365_snapshots::PERIODS.contains(&p))
    {
        return Err(invalid("Unsupported report period."));
    }
    // Cursor is ordinal, not collection time: late captures remain stable while paging.
    let before = q
        .before
        .as_deref()
        .map(str::parse::<i64>)
        .transpose()
        .map_err(|_| invalid("Invalid snapshot cursor."))?
        .unwrap_or(i64::MAX);
    let mut rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT data || jsonb_build_object('id',object_id,'cursor',ordinal::text) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND data->>'Report'=$2 AND ($3::text IS NULL OR data->>'ReportPeriod'=$3) AND ordinal<$4 ORDER BY ordinal DESC LIMIT 201"))
        .bind(tenant(&app).await?).bind(q.report).bind(q.period).bind(before).fetch_all(&app.pool).await?;
    let more = rows.len() > 200;
    rows.truncate(200);
    let next = if more {
        rows.last().map(|r| r["cursor"].clone())
    } else {
        None
    };
    Ok(Json(json!({"snapshots":rows,"next_cursor":next})))
}
async fn receipt(app: &App, tenant: &str, id: &str) -> ApiResult<Value> {
    if id.len() > 250 {
        return Err(invalid("Invalid snapshot ID."));
    }
    sqlx::query_scalar(&crate::tenants::sql("SELECT data || jsonb_build_object('id',object_id) FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND object_id=$2"))
        .bind(tenant).bind(id).fetch_optional(&app.pool).await?.ok_or_else(||invalid("Snapshot not found in this workspace."))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Compare {
    baseline: String,
    current: String,
    metric: String,
    filters: Option<String>,
    sort: Option<String>,
    direction: Option<String>,
    page: Option<i64>,
    page_size: Option<i64>,
}
fn pagination(page: Option<i64>, size: Option<i64>) -> ApiResult<(i64, i64)> {
    let (page, size) = (page.unwrap_or(1), size.unwrap_or(50));
    if !(1..=1_000_000).contains(&page) || !(1..=200).contains(&size) {
        return Err(invalid("Use page >= 1 and page_size between 1 and 200."));
    }
    Ok((size, (page - 1) * size))
}
async fn compare(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Compare>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    let tenant = tenant(&app).await?;
    let a = receipt(&app, &tenant, &q.baseline).await?;
    let b = receipt(&app, &tenant, &q.current).await?;
    if a["Report"] != b["Report"] {
        return Err(invalid("Compare captures of the same report."));
    }
    let report = definition(a["Report"].as_str().unwrap_or(""))?;
    let metric = report["metrics"]
        .as_array()
        .unwrap()
        .iter()
        .find(|m| m["id"] == q.metric)
        .ok_or_else(|| invalid("Choose a metric from the M365 catalog."))?;
    let mut warnings=vec!["Rolling windows may overlap; their difference is not activity during the intervening days."];
    if a["ReportPeriod"] != b["ReportPeriod"] {
        warnings
            .push("Different period lengths: absolute differences are not a like-for-like trend.");
    }
    if a["ReportRefreshDates"] == b["ReportRefreshDates"] {
        warnings.push("Both captures have the same upstream refresh dates.");
    }
    let mut result = json!({"baseline":a,"current":b,"metric":metric,"warnings":warnings,"scope":"Totals sum known unique report entities, not organization-wide distinct users. Missing metrics, missing identities and duplicate identities never become zero. UPN changes appear as unmatched users."});
    if a["Status"] != "Captured" || b["Status"] != "Captured" {
        result["available"] = json!(false);
        result["rows"] = json!([]);
        result["total"] = json!(0);
        return Ok(Json(result));
    }
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "entity",
            "label",
            "baseline",
            "current",
            "delta",
            "percent",
            "status",
            "baseline_rows",
            "current_rows",
        ],
    )?;
    let (size, offset) = pagination(q.page, q.page_size)?;
    let sql = include_str!("m365_compare.sql")
        .replace("/*FILTER*/", &crate::table_query::predicate("data", "$8"))
        .replace(
            "/*ORDER*/",
            &crate::table_query::order("data", "$9", q.direction.as_deref()),
        );
    let grid: Value = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(&tenant)
        .bind(a["PayloadId"].as_str())
        .bind(b["PayloadId"].as_str())
        .bind(report["identity"].as_str())
        .bind(report["name"].as_str())
        .bind(&q.metric)
        .bind(a["Report"] == "teams_device")
        .bind(filters)
        .bind(q.sort.as_deref().unwrap_or("label"))
        .bind(size)
        .bind(offset)
        .fetch_one(&app.pool)
        .await?;
    if grid["baseline_payload_rows"] != a["RowCount"]
        || grid["current_payload_rows"] != b["RowCount"]
    {
        return Err(invalid(
            "A selected snapshot expired or its payload is incomplete. Refresh the capture list.",
        ));
    }
    result
        .as_object_mut()
        .unwrap()
        .extend(grid.as_object().unwrap().clone());
    result["available"] = json!(true);
    result["page"] = json!(q.page.unwrap_or(1));
    result["page_size"] = json!(size);
    Ok(Json(result))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Rows {
    snapshot: String,
    page: Option<i64>,
    page_size: Option<i64>,
}
async fn rows(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Rows>,
) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    let tenant = tenant(&app).await?;
    let receipt = receipt(&app, &tenant, &q.snapshot).await?;
    let (size, offset) = pagination(q.page, q.page_size)?;
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT data FROM source_current_records WHERE source_id='m365' AND collection='SnapshotRows' AND tenant_id=$1 AND parent_id=$2 ORDER BY object_id LIMIT $3 OFFSET $4"))
        .bind(tenant).bind(receipt["PayloadId"].as_str()).bind(size).bind(offset).fetch_all(&app.pool).await?;
    Ok(Json(
        json!({"snapshot":receipt,"rows":rows,"page":q.page.unwrap_or(1),"page_size":size,"total":receipt["RowCount"]}),
    ))
}
pub fn dashboard_assets() -> Router<App> {
    Router::new()
        .route(
            "/service/assets/dashboard-report.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("../web/dashboard-report.js"),
                )
            }),
        )
        .route(
            "/service/assets/pdfmake.min.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("../web/vendor/pdfmake.min.js"),
                )
            }),
        )
        .route(
            "/service/assets/pdfmake-fonts.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("../web/vendor/vfs_fonts.js"),
                )
            }),
        )
        .route(
            "/service/assets/dashboard-charts.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("../web/dashboard-charts.js"),
                )
            }),
        )
        .route(
            "/service/assets/teams-product.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    include_str!("../web/teams-product.svg"),
                )
            }),
        )
        .route(
            "/service/assets/sharepoint-product.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    include_str!("../web/sharepoint-product.svg"),
                )
            }),
        )
        .route(
            "/service/assets/onedrive-product.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    include_str!("../web/onedrive-product.svg"),
                )
            }),
        )
        .route(
            "/service/assets/exchange-product.svg",
            get(|| async {
                (
                    [("content-type", "image/svg+xml")],
                    include_str!("../web/exchange-product.svg"),
                )
            }),
        )
        .route(
            "/service/assets/insights-m365.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("../web/insights-m365.js"),
                )
            }),
        )
        .route(
            "/service/assets/m365-dashboard.js",
            get(|| async {
                (
                    [("content-type", "text/javascript; charset=utf-8")],
                    include_str!("../web/m365-dashboard.js"),
                )
            }),
        )
        .route(
            "/service/assets/m365-dashboard.css",
            get(|| async {
                (
                    [("content-type", "text/css; charset=utf-8")],
                    include_str!("../web/m365-dashboard.css"),
                )
            }),
        )
}

pub fn routes() -> Router<App> {
    Router::new()
        .merge(dashboard_assets())
        .route(
            "/insights/m365",
            get(|| async { Html(include_str!("../web/insights-m365.html")) }),
        )
        .route(
            "/api/insights/m365/trend",
            get(crate::m365_dashboard::trend),
        )
        .route(
            "/api/insights/m365/dashboard",
            get(crate::m365_dashboard::dashboard),
        )
        .route("/api/insights/m365/catalog", get(catalog))
        .route("/api/insights/m365/snapshots", get(snapshots))
        .route("/api/insights/m365/compare", get(compare))
        .route("/api/insights/m365/rows", get(rows))
        .route("/api/insights/m365/storage", get(storage))
}

async fn storage(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    crate::insights::require(&app, &h, "m365").await?;
    let tenant = tenant(&app).await?;
    let mut reports = Vec::new();
    for (report, _) in crate::m365_snapshots::REPORTS {
        let periods:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('period',p,'snapshot',r.data || jsonb_build_object('id',r.object_id)) FROM unnest(ARRAY['D7','D30','D90','D180']) p LEFT JOIN LATERAL (SELECT data,object_id FROM source_current_records WHERE source_id='m365' AND collection='Snapshots' AND tenant_id=$1 AND data->>'Report'=$2 AND data->>'ReportPeriod'=p AND data->>'Status'='Captured' AND data ? 'PayloadBytes' ORDER BY ordinal DESC LIMIT 1) r ON true"))
            .bind(&tenant).bind(report).fetch_all(&app.pool).await?;
        let sizes: Option<Vec<u64>> = periods
            .iter()
            .map(|p| p["snapshot"]["PayloadBytes"].as_u64())
            .collect();
        let initial = sizes.map(|v| v.iter().sum::<u64>());
        let daily = periods
            .iter()
            .find(|p| p["period"] == "D7")
            .and_then(|p| p["snapshot"]["PayloadBytes"].as_u64());
        reports.push(json!({"report":report,"label":definition(report)?["label"],"periods":periods,"initial_all_periods_bytes":initial,"daily_payload_bytes":daily,"annual_payload_bytes":daily.map(|b|b*365),"retained_d7_payload_bytes":daily.map(|b|b*81)}));
    }
    Ok(Json(
        json!({"reports":reports,"days":365,"snapshots_per_year":2555,"initial_extra_snapshots":21,"retention":{"daily_jobs":30,"older_sunday_jobs":51,"max_complete_d7_jobs":81,"timezone":"America/Chicago","scheduled_hour":3,"initial_longer_periods":"Retained separately","partial_captures":"Protected; excluded from the complete-job rotation"},"scope":"Latest successful measured D7 payload multiplied by 365, assuming every daily payload changes. Initial all-period capture size is separate; add D30/D90/D180 once. JSON payload bytes only, not allocated database disk space. Excludes indexes, duplicated record-version/change evidence, staging files, backups and replicas. Identical payloads share rows. Staging is temporary and cleaned after source commit. Retained estimate uses 81 D7 jobs, plus initial longer periods; protected partial/failed captures and backups are extra. Unknown sizes are null, not zero."}),
    ))
}

#[cfg(test)]
async fn test_tool(app: &App, h: &HeaderMap, name: &str, args: Value) -> anyhow::Result<Value> {
    crate::mcp_platform::call(app, h, name, args)
        .await
        .map_err(|e| anyhow::anyhow!("{}: {}", e.0, e.1))
}

#[cfg(test)]
pub async fn verify_archive(pool: &sqlx::PgPool, tenant_id: &str) -> anyhow::Result<()> {
    let app = App {
        pool: pool.clone(),
        auth: "proxy".into(),
        read_only: true,
        source_root: None,
    };
    let mut h = HeaderMap::new();
    h.insert("x-auth-request-email", "fixture@example.invalid".parse()?);
    h.insert("x-auth-request-groups", "asset-admin".parse()?);
    let tool = |name: &'static str, args: Value| test_tool(&app, &h, name, args);
    let catalog = tool("m365_report_catalog", json!({})).await?;
    assert_eq!(catalog["data"]["reports"].as_array().unwrap().len(), 7);
    let list = tool(
        "m365_snapshots",
        json!({"report":"teams_device","period":"D7"}),
    )
    .await?;
    let snapshots = list["data"]["snapshots"].as_array().unwrap();
    assert_eq!(snapshots.len(), 2);
    crate::m365_dashboard::verify(pool, tenant_id, &snapshots[0]).await?;
    let args =
        json!({"baseline":snapshots[1]["id"],"current":snapshots[0]["id"],"metric":"Used Windows"});
    let comparison = tool("m365_compare_snapshots", args).await?;
    assert_eq!(comparison["data"]["summary"]["matched_delta"], 0);
    assert_eq!(comparison["data"]["summary"]["current_total"], 1);
    let raw = tool(
        "m365_snapshot_rows",
        json!({"snapshot":snapshots[0]["id"],"page_size":1}),
    )
    .await?;
    assert_eq!(raw["data"]["total"], 1);
    assert_eq!(raw["data"]["rows"][0]["Used Windows"], "Yes");
    let sizing = tool("m365_archive_storage", json!({})).await?;
    assert_eq!(sizing["data"]["snapshots_per_year"], 2555);
    assert!(
        sizing["data"]["reports"][0]["daily_payload_bytes"]
            .as_u64()
            .unwrap()
            > 0
    );
    let run = uuid::Uuid::new_v4();
    sqlx::query(&crate::tenants::sql(
        "INSERT INTO collection.runs(id,actor,sources) VALUES($1,'fixture','[\"m365\"]')",
    ))
    .bind(run)
    .execute(pool)
    .await?;
    let mut ordinal = crate::collection_store::max_ordinal(pool, "m365").await?;
    let mut tx = pool.begin().await?;
    for (id, report, period, rows) in [
        (
            "compare-a",
            "teams_team",
            "D7",
            json!([{"Team Id":"one","Active Users":"0"},{"Team Id":"two","Active Users":"10"},{"Team Id":"old","Active Users":"3"},{"Team Id":"missing"},{"Team Id":"dupe","Active Users":"4"},{"Team Id":"dupe","Active Users":"5"}]),
        ),
        (
            "compare-b",
            "teams_team",
            "D30",
            json!([{"Team Id":"one","Active Users":"2"},{"Team Id":"two","Active Users":"15"},{"Team Id":"new","Active Users":"8"},{"Team Id":"missing","Active Users":"3"},{"Team Id":"dupe","Active Users":"6"}]),
        ),
        (
            "onedrive-a",
            "onedrive",
            "D7",
            json!([{"Site Id":"site-one","Site URL":"","Owner Principal Name":"same@example.invalid","Storage Used (Byte)":"10"},{"Site Id":"site-two","Site URL":"","Owner Principal Name":"same@example.invalid","Storage Used (Byte)":"20"}]),
        ),
        (
            "onedrive-b",
            "onedrive",
            "D7",
            json!([{"Site Id":"site-one","Site URL":"","Owner Principal Name":"same@example.invalid","Storage Used (Byte)":"20"},{"Site Id":"site-two","Site URL":"","Owner Principal Name":"same@example.invalid","Storage Used (Byte)":"30"}]),
        ),
    ] {
        ordinal += 1;
        let receipt = json!({"Report":report,"ReportPeriod":period,"Status":"Captured","PayloadId":id,"RowCount":rows.as_array().unwrap().len(),"ReportRefreshDates":["2026-12-01"]});
        crate::collection_store::put(
            &mut tx,
            run,
            "m365",
            "Snapshots",
            tenant_id,
            &[crate::collection_store::row(id, id, ordinal, &receipt)],
        )
        .await?;
        for (n, row) in rows.as_array().unwrap().iter().enumerate() {
            ordinal += 1;
            crate::collection_store::put(
                &mut tx,
                run,
                "m365",
                "SnapshotRows",
                tenant_id,
                &[crate::collection_store::row(
                    &format!("{id}:{n}"),
                    id,
                    ordinal,
                    row,
                )],
            )
            .await?;
        }
    }
    tx.commit().await?;
    let aggregate: Value =
        sqlx::query_scalar(&crate::tenants::sql(include_str!("m365_dashboard.sql")))
            .bind(tenant_id)
            .bind("compare-a")
            .bind("Team Id")
            .bind(vec!["Active Users".to_string()])
            .bind(false)
            .fetch_one(pool)
            .await?;
    assert_eq!(aggregate["metrics"]["Active Users"]["known_sum"], 13);
    assert_eq!(aggregate["metrics"]["Active Users"]["missing_rows"], 3);
    assert!(aggregate["metrics"]["Active Users"]["value"].is_null());
    let onedrive = definition("onedrive").map_err(|e| anyhow::anyhow!(e.1))?;
    let aggregate: Value =
        sqlx::query_scalar(&crate::tenants::sql(include_str!("m365_dashboard.sql")))
            .bind(tenant_id)
            .bind("onedrive-a")
            .bind(onedrive["identity"].as_str())
            .bind(vec!["Storage Used (Byte)".to_string()])
            .bind(false)
            .fetch_one(pool)
            .await?;
    assert_eq!(aggregate["identity_count"], 2);
    assert_eq!(aggregate["invalid_identity_rows"], 0);
    assert_eq!(aggregate["metrics"]["Storage Used (Byte)"]["value"], 30);
    let compared = tool(
        "m365_compare_snapshots",
        json!({"baseline":"onedrive-a","current":"onedrive-b","metric":"Storage Used (Byte)"}),
    )
    .await?;
    assert_eq!(compared["data"]["summary"]["comparable"], 2);
    assert_eq!(compared["data"]["summary"]["matched_delta"], 20);
    let args = json!({"baseline":"compare-a","current":"compare-b","metric":"Active Users","page_size":1,"sort":"entity"});
    let compared = tool("m365_compare_snapshots", args.clone()).await?;
    let data = &compared["data"];
    assert_eq!(data["total"], 6);
    assert_eq!(data["rows"].as_array().unwrap().len(), 1);
    assert_eq!(data["summary"]["comparable"], 2);
    assert_eq!(data["summary"]["matched_delta"], 7);
    assert!(data["warnings"].as_array().unwrap().len() >= 2);
    let mut filtered = args;
    filtered["filters"] =
        json!(json!([{"column":"entity","type":"text","op":"eq","value":"one"}]).to_string());
    let filtered = tool("m365_compare_snapshots", filtered).await?;
    assert_eq!(filtered["data"]["total"], 1);
    assert!(filtered["data"]["rows"][0]["percent"].is_null());
    assert_eq!(filtered["data"]["summary"]["matched_delta"], 2);
    let mut denied = h.clone();
    denied.insert("x-auth-request-groups", "no-feature-grants".parse()?);
    assert!(crate::mcp_platform::call(
        &app,
        &denied,
        "m365_compare_snapshots",
        json!({"baseline":"compare-a","current":"compare-b","metric":"Active Users"})
    )
    .await
    .is_err());
    for (name, args) in [
        ("m365_adoption_dashboard", json!({"period":"D7"})),
        (
            "m365_adoption_trend",
            json!({"report":"teams_device","metric":"Used Windows"}),
        ),
    ] {
        assert!(crate::mcp_platform::call(&app, &denied, name, args.clone())
            .await
            .is_err());
        let result = tool(name, args).await?;
        assert!(result["data"].is_object());
    }
    assert!(tool("m365_adoption_dashboard", json!({"period":"D365"}))
        .await
        .is_err());
    assert!(tool(
        "m365_adoption_trend",
        json!({"report":"teams_device","metric":"Not a metric"})
    )
    .await
    .is_err());
    // A receipt with another directory ID must not be discoverable or readable.
    sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,tenant_id,object_id,parent_id,ordinal,data) VALUES('m365','Snapshots','other-directory','foreign','foreign',999999,'{\"Report\":\"teams_team\"}')")).execute(pool).await?;
    assert!(tool("m365_snapshot_rows", json!({"snapshot":"foreign"}))
        .await
        .is_err());
    Ok(())
}
