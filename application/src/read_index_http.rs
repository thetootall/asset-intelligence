//! Real handlers and PostgreSQL, isolated from both production and other CI fixtures.
use anyhow::{ensure, Result};
use axum::{
    body::{to_bytes, Body},
    http::Request,
    routing::get,
    Router,
};
use serde_json::{json, Value};
use sqlx::PgPool;
use tower::ServiceExt;

async fn request_bytes(router: &Router, path: &str, args: &[(&str, String)]) -> Result<Vec<u8>> {
    request_bytes_as(
        router,
        path,
        args,
        "index-fixture@example.invalid",
        "asset-admin",
    )
    .await
}
async fn request_bytes_as(
    router: &Router,
    path: &str,
    args: &[(&str, String)],
    email: &str,
    group: &str,
) -> Result<Vec<u8>> {
    let mut url = reqwest::Url::parse(&format!("http://fixture{path}"))?;
    url.query_pairs_mut()
        .extend_pairs(args.iter().map(|(k, v)| (*k, v.as_str())));
    let response = router
        .clone()
        .oneshot(
            Request::builder()
                .uri(format!("{}?{}", url.path(), url.query().unwrap_or("")))
                .header("x-auth-request-email", email)
                .header("x-auth-request-groups", group)
                .body(Body::empty())?,
        )
        .await?;
    let status = response.status();
    let bytes = to_bytes(response.into_body(), 4 * 1024 * 1024).await?;
    ensure!(
        status.is_success(),
        "{path} returned {status}: {}",
        String::from_utf8_lossy(&bytes)
    );
    Ok(bytes.to_vec())
}
async fn request(router: &Router, path: &str, args: &[(&str, String)]) -> Result<Value> {
    Ok(serde_json::from_slice(
        &request_bytes(router, path, args).await?,
    )?)
}

async fn catalog_read(
    c: &mut sqlx::PgConnection,
    q: &crate::catalog_choices::Query,
) -> Result<Value> {
    crate::catalog_choices::read(c, q)
        .await
        .map_err(|e| anyhow::anyhow!(e.1))
}

async fn exercise(pool: PgPool) -> Result<()> {
    sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection"))
        .execute(&pool)
        .await?;
    crate::schema_bootstrap::run_migrations(&pool).await?;
    sqlx::raw_sql(&crate::tenants::sql(r#"
      INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES
      ('users','Users','Fixture','fixture','{"TenantCode":"http-fixture","collection_status":"Complete","collection_contract_version":2}'),
      ('access','Access','Fixture','fixture','{"TenantCode":"http-fixture"}'),
      ('defender_peripherals','USB','Fixture','fixture','{"TenantCode":"http-fixture"}');
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data)
      SELECT 'users','Users',n,'http-fixture',n::text,jsonb_build_object('DisplayName','User '||n,'Count',n::text,'Enabled',n%2=0,'raw',jsonb_build_object('hidden','wide')) FROM generate_series(0,160) n;
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES
      ('users','Users',161,'http-fixture','unknown','{}'),
      ('access','SignInEvents',200,'http-fixture','event-success','{"Date":"2026-11-01","Successful":true,"UserId":"one"}'),
      ('access','SignInEvents',201,'http-fixture','event-failure','{"Date":"2026-11-01","Successful":false,"UserId":"two"}'),
      ('access','SignInEvents',202,'http-other','event-foreign','{"Date":"2026-11-01","Successful":false,"UserId":"two"}'),
      ('defender_peripherals','Peripherals',203,'http-fixture','usb-one','{"DeviceId":"one","PeripheralId":"dock","SerialNumber":"serial-one","LastSeen":"2026-11-01T00:00:00Z"}'),
      ('defender_peripherals','Peripherals',204,'http-fixture','usb-two','{"DeviceId":"one","PeripheralId":"dock","SerialNumber":"serial-one","LastSeen":"2026-11-02T00:00:00Z"}');
      INSERT INTO source_collections(source_id,name,count,columns) VALUES
      ('users','Users',162,'["DisplayName","Count","Enabled","raw"]'),
      ('access','SignInEvents',3,'["Date","Successful","UserId"]'),
      ('defender_peripherals','Peripherals',2,'["DeviceId","SerialNumber","LastSeen"]')
      ON CONFLICT(source_id,name) DO UPDATE SET columns=EXCLUDED.columns;
    "#)).execute(&pool).await?;
    let app = crate::App {
        pool: pool.clone(),
        auth: "proxy".into(),
        read_only: true,
        source_root: None,
    };
    let router = Router::new()
        .merge(crate::portfolio_approvals::routes())
        .merge(crate::ad::routes())
        .merge(crate::shadow_relationships::routes())
        .route("/portfolio", get(crate::portfolio_grid::bootstrap))
        .route("/portfolio/:id", get(crate::portfolio_grid::detail))
        .route("/activity", get(crate::relationships::activity))
        .route("/it", get(crate::it::bootstrap))
        .route("/it.csv", get(crate::it::report))
        .route("/it/:id", get(crate::it::detail))
        .route("/records", get(crate::insights::records))
        .route("/records.csv", get(crate::insights::export))
        .route("/explorer/:id/export.csv", get(crate::explorer::export))
        .route("/explorer/:id", get(crate::explorer::rows))
        .with_state(app);
    sqlx::raw_sql(&crate::tenants::sql(r#"
      INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('enterprise','Apps','Fixture','apps','{"collection_status":"Complete","collection_contract_version":2,"tenant_id":"http-fixture"}');
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data)
      SELECT 'enterprise','Resources',n,'http-fixture','app-'||lpad(n::text,3,'0'),jsonb_build_object('DisplayName','Application '||lpad(n::text,3,'0'),'AccountEnabled',n%2=0,'OwnerCount',0,'PublisherName','Fixture','PreferredSingleSignOnMode','saml','Owners',jsonb_build_array(jsonb_build_object('DisplayName','Fixture Owner'))) FROM generate_series(1,125) n;
      INSERT INTO snapshots(id,kind,filename,sha256,status) VALUES('index-app-assets','Fixture','fixture','index-app-assets','Complete');
      INSERT INTO assets(id,source_key,source,management,snapshot_id) VALUES('index-linked-asset','index-linked-asset','{"tenant":"http-fixture","name":"Linked Product","service_principal_ids":["app-125"]}','{}','index-app-assets');
    "#)).execute(&pool).await?;
    let apps = request(&router, "/it", &[("limit", "20".into())]).await?;
    ensure!(
        apps["total"] == 125
            && apps["applications"].as_array().unwrap().len() == 20
            && apps["stats"]["applications"] == 125
            && apps["stats"]["linked_to_portfolio"] == 1,
        "Application page/stats changed: {apps}"
    );
    let apps_next = request(
        &router,
        "/it",
        &[("limit", "20".into()), ("offset", "20".into())],
    )
    .await?;
    ensure!(
        apps_next["applications"][0]["id"] != apps["applications"][0]["id"],
        "Application pages repeat"
    );
    // Sorting must retain the grid's numeric/boolean/null semantics while
    // evaluating only the requested scalar, not every relationship field.
    for (sort, direction, first) in [
        ("name", "desc", "app-125"),
        ("enabled", "asc", "app-001"),
        ("enabled", "desc", "app-002"),
        ("portfolio", "desc", "app-125"),
    ] {
        let sorted = request(
            &router,
            "/it",
            &[
                ("sort", sort.into()),
                ("direction", direction.into()),
                ("limit", "2".into()),
            ],
        )
        .await?;
        ensure!(
            sorted["applications"][0]["id"] == format!("entra:http-fixture:{first}")
                && sorted["total"] == 125,
            "Scalar ordering changed for {sort}/{direction}: {sorted}"
        );
    }
    let matching = request(
        &router,
        "/api/shadow-ai/relationships",
        &[
            ("kind", "application".into()),
            ("q", "Application 1".into()),
            ("limit", "10".into()),
        ],
    )
    .await?;
    // Workspace user metadata names the same source directory as these app fixtures.
    ensure!(
        matching["records"].as_array().unwrap().len() == 10 && matching["has_more"] == true,
        "Matching response exceeded requested page"
    );
    let selected = request(&router, "/it", &[("search", "Linked Product".into())]).await?;
    ensure!(
        selected["total"] == 1
            && selected["applications"][0]["linked_assets"][0]["id"] == "index-linked-asset",
        "Indexed asset search lost link: {selected}"
    );
    let csv = String::from_utf8(
        request_bytes(
            &router,
            "/it.csv",
            &[("enabled", "true".into()), ("limit", "2".into())],
        )
        .await?,
    )?;
    ensure!(
        csv.lines().count() == 63,
        "Export must include all 62 filtered apps, not the interactive page"
    );
    let detail = request(&router, "/it/entra:http-fixture:app-125", &[]).await?;
    ensure!(
        detail["application"]["source"]["owner_display_names"] == json!(["Fixture Owner"]),
        "Detail owner enrichment changed"
    );
    sqlx::query(&crate::tenants::sql("UPDATE assets SET management='{\"mapping_status\":\"Rejected\"}' WHERE id='index-linked-asset'")).execute(&pool).await?;
    let unlinked = request(&router, "/it", &[("search", "Linked Product".into())]).await?;
    ensure!(
        unlinked["total"] == 0,
        "Rejected mapping must remove only the derived link"
    );
    sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=now() WHERE source_id='enterprise' AND object_id='app-125'")).execute(&pool).await?;
    let retired = request(&router, "/it", &[]).await?;
    ensure!(
        retired["total"] == 124,
        "Retired app remains in current index"
    );
    sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=NULL WHERE source_id='enterprise' AND object_id='app-125'")).execute(&pool).await?;
    let mut q=vec![("collection","Users".into()),("sort","Count".into()),("direction","desc".into()),("page_size","2".into()),
        ("filters",json!([{"column":"Count","type":"number","op":"gt","value":"145"},{"column":"Enabled","type":"boolean","op":"eq","value":"false"}]).to_string())];
    let first = request(&router, "/explorer/users", &q).await?;
    ensure!(
        first["searchable_columns"] == json!(["DisplayName", "Count", "Enabled"]),
        "Raw payload fields must remain available for output without being advertised for search: {first}"
    );
    ensure!(
        first["total"] == 7
            && first["rows"][0]["object_id"] == "159"
            && first["rows"][1]["object_id"] == "157",
        "Explorer predicates or numeric sort changed: {first}"
    );
    let csv = String::from_utf8(request_bytes(&router, "/explorer/users/export.csv", &q).await?)?;
    ensure!(
        csv.lines().count() == 8 && csv.lines().nth(1).unwrap().contains("159"),
        "Filtered export must cover all seven matches, not the two-row page: {csv}"
    );
    q.push(("page", "2".into()));
    let second = request(&router, "/explorer/users", &q).await?;
    ensure!(
        second["rows"][0]["object_id"] == "155",
        "Explorer filtered second page changed: {second}"
    );
    let empty = request(
        &router,
        "/explorer/users",
        &[
            ("collection", "Users".into()),
            (
                "filters",
                json!([{"column":"Count","type":"number","op":"empty","value":""}]).to_string(),
            ),
        ],
    )
    .await?;
    ensure!(
        empty["total"] == 1 && empty["rows"][0]["object_id"] == "unknown",
        "Unknown must not become numeric zero: {empty}"
    );
    let mut q = vec![
        ("source", "users".into()),
        ("collection", "Users".into()),
        ("page_size", "25".into()),
    ];
    let first = request(&router, "/records", &q).await?;
    ensure!(
        first["rows"].as_array().unwrap().len() == 25
            && first["has_more"] == true
            && first["rows"][0]["Count"] == "0",
        "Unfiltered page contract changed: {first}"
    );
    q.push(("page", "2".into()));
    let second = request(&router, "/records", &q).await?;
    ensure!(
        second["rows"][0]["Count"] == "25",
        "Unfiltered next page changed: {second}"
    );
    let csv = String::from_utf8(request_bytes(&router, "/records.csv", &q).await?)?;
    ensure!(
        csv.lines().count() == 163,
        "Query export must include all rows across pages"
    );
    let events = request(
        &router,
        "/records",
        &[
            ("source", "access".into()),
            ("collection", "SignInEvents".into()),
            ("time_field", "Date".into()),
            ("from", "2026-11-01".into()),
            ("to", "2026-11-01".into()),
            (
                "filters",
                json!([{"column":"Successful","type":"boolean","op":"eq","value":"false"}])
                    .to_string(),
            ),
        ],
    )
    .await?;
    ensure!(
        events["rows"].as_array().unwrap().len() == 1 && events["rows"][0]["UserId"] == "two",
        "Typed activity filter lost tenant or outcome: {events}"
    );
    let usb = request(
        &router,
        "/records",
        &[
            ("source", "defender_peripherals".into()),
            ("collection", "Peripherals".into()),
            ("sort", "LastSeen".into()),
            (
                "filters",
                json!([{"column":"SerialNumber","type":"text","op":"eq","value":"serial-one"}])
                    .to_string(),
            ),
        ],
    )
    .await?;
    ensure!(
        usb["rows"].as_array().unwrap().len() == 2
            && usb["rows"][0]["LastSeen"] == "2026-11-01T00:00:00Z"
            && usb["rows"][1]["LastSeen"] == "2026-11-02T00:00:00Z",
        "Source queries must preserve individual observation dates: {usb}"
    );
    // Wide original source objects stay outside page selection and summaries.
    sqlx::raw_sql(&crate::tenants::sql(r#"INSERT INTO assets(id,source_key,source,management,snapshot_id)
      SELECT 'paged-asset-'||lpad(n::text,3,'0'),'paged-asset-'||n,jsonb_build_object('tenant','http-fixture','name','Paged Asset '||lpad(n::text,3,'0'),'business_unit',CASE WHEN n%2=0 THEN 'Even' ELSE 'Odd' END,'annual_cost',n,'source_fields',jsonb_build_object('Wide',repeat('x',20000))),
      jsonb_build_object('business_owner_ids',jsonb_build_array('0'),'business_owner','User 0','lifecycle',CASE WHEN n%2=0 THEN 'Active' ELSE 'Unknown' END),'index-app-assets' FROM generate_series(1,125) n;
      INSERT INTO findings(id,asset_id,rule,title,severity,status) SELECT 'paged-review-'||n,'paged-asset-'||lpad(n::text,3,'0'),'fixture','Review '||n,'Medium',CASE WHEN n%2=0 THEN 'Closed' ELSE 'Detected' END FROM generate_series(1,125) n;"#)).execute(&pool).await?;
    let page = request(
        &router,
        "/portfolio",
        &[("search", "Paged Asset".into()), ("limit", "20".into())],
    )
    .await?;
    ensure!(
        page["total"] == 125
            && page["assets"].as_array().unwrap().len() == 20
            && page["stats"]["count"] == 125
            && page["stats"]["active"] == 62,
        "Portfolio page/global summary mismatch: {}",
        page["stats"]
    );
    let next = request(
        &router,
        "/portfolio",
        &[
            ("search", "Paged Asset".into()),
            ("offset", "20".into()),
            ("limit", "20".into()),
        ],
    )
    .await?;
    ensure!(
        next["assets"][0]["id"] != page["assets"][0]["id"],
        "Portfolio page repeated"
    );
    let filtered = request(
        &router,
        "/portfolio",
        &[
            ("search", "Paged Asset".into()),
            ("business_unit", "Even".into()),
            ("sort", "cost".into()),
            ("direction", "desc".into()),
            ("limit", "10".into()),
        ],
    )
    .await?;
    ensure!(
        filtered["total"] == 62 && filtered["assets"][0]["source"]["annual_cost"] == 124,
        "Portfolio filtering/sorting must precede payload page"
    );
    let missing = request(
        &router,
        "/portfolio",
        &[
            ("search", "Paged Asset".into()),
            ("relationship", "owner".into()),
        ],
    )
    .await?;
    ensure!(
        missing["total"] == 0,
        "Explicit existing owner must resolve before owner filter"
    );
    let owned = request(
        &router,
        "/portfolio",
        &[
            ("owner", "0".into()),
            ("tenant", "http-fixture".into()),
            ("limit", "10".into()),
        ],
    )
    .await?;
    ensure!(
        owned["total"] == 125,
        "Indexed owner lookup omitted selected assets"
    );
    let owned_rows = sqlx::query(&crate::tenants::sql(include_str!("portfolio_owned.sql")))
        .bind("http-fixture")
        .bind("0")
        .bind("DSUS")
        .fetch_all(&pool)
        .await?;
    ensure!(
        owned_rows.len() == 101 && sqlx::Row::get::<i64, _>(&owned_rows[0], "total") == 125,
        "Profile ownership must preserve total while bounding returned roles"
    );
    let reviews = request(
        &router,
        "/portfolio",
        &[
            ("view", "reviews".into()),
            ("search", "Paged Asset".into()),
            ("limit", "20".into()),
        ],
    )
    .await?;
    ensure!(
        reviews["total"] == 63
            && reviews["findings"].as_array().unwrap().len() == 20
            && reviews["stats"]["count"] == 125,
        "Reviews must page selected finding identities"
    );
    let detail = request(&router, "/portfolio/paged-asset-125", &[]).await?;
    ensure!(
        detail["asset"]["source"]["name"] == "Paged Asset 125"
            && detail["findings"].as_array().unwrap().len() == 1,
        "Off-page detail missing"
    );
    let legacy = request(&router, "/portfolio/paged-asset-125", &[]).await?;
    ensure!(
        legacy["asset"]["id"] == detail["asset"]["id"],
        "Identity route mismatch"
    );
    sqlx::query(&crate::tenants::sql("UPDATE assets SET management=management||'{\"business_owner_ids\":[]}' WHERE id='paged-asset-125'")).execute(&pool).await?;
    let missing = request(
        &router,
        "/portfolio",
        &[
            ("search", "Paged Asset".into()),
            ("relationship", "owner".into()),
        ],
    )
    .await?;
    ensure!(
        missing["total"] == 1 && missing["assets"][0]["id"] == "paged-asset-125",
        "Owner projection failed to follow correction"
    );
    sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=metadata||'{\"collection_status\":\"Complete\",\"collection_contract_version\":2}' WHERE id='users'"))
        .execute(&pool).await?;
    let mut c = pool.acquire().await?;
    sqlx::raw_sql(&crate::tenants::sql(r#"INSERT INTO platform_portfolio_approval_seeds(workspace,svr_key,source_name,source_sha256,prepared_date,proposal,assignee_id,assignee_upn,assigned_at)
      SELECT 'DSUS','INDEXTASK-'||lpad(n::text,3,'0'),'fixture.md','fixture',CURRENT_DATE,jsonb_build_object('name','Indexed task '||n,'business_unit',CASE WHEN n%2=0 THEN 'Even' ELSE 'Odd' END),
      'fixture-assignee-'||n,CASE WHEN n=1 THEN 'reader@example.invalid' ELSE 'index-fixture@example.invalid' END,now() FROM generate_series(1,65) n;"#)).execute(&mut *c).await?;
    let tasks = request(
        &router,
        "/api/portfolio/approvals",
        &[("search", "INDEXTASK".into()), ("limit", "20".into())],
    )
    .await?;
    ensure!(
        tasks["total"] == 65
            && tasks["records"].as_array().unwrap().len() == 20
            && tasks["summary"] == true,
        "Inbox must page before detail enrichment: {tasks}"
    );
    let next_tasks = request(
        &router,
        "/api/portfolio/approvals",
        &[
            ("search", "INDEXTASK".into()),
            ("limit", "20".into()),
            ("offset", "20".into()),
        ],
    )
    .await?;
    ensure!(
        tasks["records"][0]["svr_key"] != next_tasks["records"][0]["svr_key"]
            && tasks["generation"] == next_tasks["generation"],
        "Inbox pages must be distinct with stable generation"
    );
    let empty_tasks = request(
        &router,
        "/api/portfolio/approvals",
        &[
            ("search", "INDEXTASK".into()),
            ("limit", "20".into()),
            ("offset", "100".into()),
        ],
    )
    .await?;
    ensure!(
        empty_tasks["total"] == 65 && empty_tasks["records"].as_array().unwrap().is_empty(),
        "Empty deep page must preserve total"
    );
    let viewer: Value = serde_json::from_slice(
        &request_bytes_as(
            &router,
            "/api/portfolio/approvals",
            &[("search", "INDEXTASK".into())],
            "reader@example.invalid",
            "asset-viewer",
        )
        .await?,
    )?;
    ensure!(
        viewer["total"] == 1 && viewer["records"][0]["svr_key"] == "INDEXTASK-001",
        "Viewer scope must be applied before paging and counts: {viewer}"
    );
    let notices = request(&router, "/api/portfolio/approvals/notifications", &[]).await?;
    ensure!(
        notices["total"] == 64 && notices["records"].as_array().unwrap().len() == 20,
        "Notification page must retain its full badge count: {notices}"
    );
    sqlx::raw_sql(&crate::tenants::sql(r#"
      INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('svr','SVR','Fixture','svr','{"collection_status":"Complete","collection_contract_version":2}');
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES
      ('svr','Records',1,'http-fixture','ITSEC-88991','{"SvrRequestKey":"ITSEC-88991","OfficialApplicationName":"Application 125","BusinessUnit":"Datasite","Description":"Review ITSEC-88992 https://login.example.invalid and https://microsoft.com","ApplicationCandidates":[{"ServicePrincipalId":"app-125"}]}'),
      ('svr','Records',2,'http-fixture','ITSEC-88992','{"SvrRequestKey":"ITSEC-88992","OfficialApplicationName":"Prior review","Description":"ITSEC-88993"}'),
      ('svr','Records',3,'http-fixture','ITSEC-88993','{"SvrRequestKey":"ITSEC-88993","OfficialApplicationName":"Datasite Application 125 SSO","AssessmentType":"Offboarding / Switching Supplier","Description":"ITSEC-88991"}');
      INSERT INTO platform_portfolio_approval_seeds(workspace,svr_key,source_name,source_sha256,prepared_date,proposal)
      VALUES('DSUS','ITSEC-88991','fixture.md','fixture',CURRENT_DATE,'{"asset_candidates":[{"id":"index-linked-asset","score":88}],"entra_candidates":[{"id":"app-125","score":88}]}');
    "#)).execute(&mut *c).await?;
    let approval = request(
        &router,
        "/api/portfolio/approvals",
        &[
            ("svr_key", "ITSEC-88991".into()),
            ("choices", "true".into()),
        ],
    )
    .await?;
    ensure!(
        approval["records"].as_array().unwrap().len() == 1 && approval["choices"]["remote"] == true,
        "Exact approval detail failed: {approval}"
    );
    ensure!(
        approval["choices"]["applications"]
            .as_array()
            .unwrap()
            .len()
            == 1
            && approval["choices"]["applications"][0]["id"] == "app-125",
        "Approval must only load matching/selected apps: {approval}"
    );
    ensure!(
        approval["choices"]["assets"].as_array().unwrap().len() == 1,
        "Approval must retain seeded asset without enumerating portfolio"
    );
    ensure!(
        approval["records"][0]["related_svrs"] == json!(["ITSEC-88992", "ITSEC-88993"]),
        "Indexed adjacency must preserve cyclic transitive references: {approval}"
    );
    ensure!(
        approval["records"][0]["warnings"]
            .to_string()
            .contains("offboarding"),
        "Offboarding identity warning lost"
    );
    let domains: Vec<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT domains FROM approval_search WHERE kind='svr' AND id='ITSEC-88991'",
    ))
    .fetch_one(&mut *c)
    .await?;
    ensure!(
        domains == vec!["login.example.invalid"],
        "Generic authentication hosts must not create match candidates: {domains:?}"
    );
    let choices = request(
        &router,
        "/api/portfolio/approvals",
        &[
            ("kind", "asset".into()),
            ("q", "Paged Asset".into()),
            ("limit", "3".into()),
        ],
    )
    .await?;
    ensure!(
        choices["records"].as_array().unwrap().len() == 3
            && choices["has_more"] == true
            && choices["records"][0]["version"].is_number(),
        "Approval asset search must be bounded and carry owner update versions: {choices}"
    );
    let q = crate::catalog_choices::Query {
        kind: Some("user".into()),
        q: Some("User 15".into()),
        limit: Some(2),
        ..Default::default()
    };
    let choices = catalog_read(&mut c, &q).await?;
    ensure!(
        choices["records"].as_array().unwrap().len() == 2 && choices["has_more"] == true,
        "Directory search must be a bounded page: {choices}"
    );
    let next = catalog_read(
        &mut c,
        &crate::catalog_choices::Query {
            offset: Some(2),
            ..q
        },
    )
    .await?;
    ensure!(
        choices["records"][0]["id"] != next["records"][0]["id"],
        "Directory next page repeated an identity"
    );
    sqlx::query(&crate::tenants::sql("UPDATE source_records SET data=data||'{\"WorkdayCostCenterCode\":\"CC-100\",\"WorkdayCostCenterCodeName\":\"Engineering\"}' WHERE source_id='users' AND object_id IN ('1','2')"))
        .execute(&mut *c).await?;
    let q = crate::catalog_choices::Query {
        kind: Some("cost_center".into()),
        q: Some("engineer".into()),
        ..Default::default()
    };
    let centers = catalog_read(&mut c, &q).await?;
    ensure!(
        centers["records"].as_array().unwrap().len() == 1
            && centers["records"][0]["id"] == "CC-100",
        "Duplicate observations must yield one cost center: {centers}"
    );
    sqlx::query(&crate::tenants::sql(
        "UPDATE source_records SET retired_at=now() WHERE source_id='users' AND object_id='1'",
    ))
    .execute(&mut *c)
    .await?;
    ensure!(
        catalog_read(&mut c, &q).await?["records"]
            .as_array()
            .unwrap()
            .len()
            == 1,
        "Retiring one observer must retain the other cost-center observation"
    );
    sqlx::query(&crate::tenants::sql(
        "UPDATE source_records SET retired_at=now() WHERE source_id='users' AND object_id='2'",
    ))
    .execute(&mut *c)
    .await?;
    ensure!(
        catalog_read(&mut c, &q).await?["records"]
            .as_array()
            .unwrap()
            .is_empty(),
        "Retired observers must disappear from current choices"
    );
    sqlx::raw_sql(&crate::tenants::sql(r#"
      UPDATE source_documents SET metadata='{"TenantCode":"10000000-0000-4000-8000-000000000001","collection_status":"Complete","collection_contract_version":2,"UserActivityAvailable":true,"ThirtyDayWindowStartUtc":"2026-11-01T00:00:00Z","ThirtyDayWindowEndUtc":"2026-11-17T00:00:00Z"}' WHERE id='access';
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,parent_id,object_id,data)
      SELECT 'access','UserActivity',n,'10000000-0000-4000-8000-000000000001','20000000-0000-4000-8000-000000000001','person-'||n,jsonb_build_object('UserId','person-'||n,'DisplayName','Activity Person '||lpad(n::text,3,'0'),'Date','2026-11-16','Count',n,'SuccessfulCount',n-1,'LastAccessedDateTime','2026-11-16T12:00:00Z') FROM generate_series(1,160) n;
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,parent_id,object_id,data)
      SELECT 'access','DailyActivity',n,'10000000-0000-4000-8000-000000000001','app-'||n,'legacy-'||n,jsonb_build_object('AppId','app-'||n,'LastAccessedUserId','person-1','LastAccessedByDisplayName','Legacy Person','Date','2026-11-16','Count',90,'LastAccessedDateTime','2026-11-16T12:00:00Z') FROM generate_series(1,3) n;
    "#)).execute(&mut *c).await?;
    let people = request(&router, "/activity", &[("limit", "25".into())]).await?;
    ensure!(
        people["total"] == 160
            && people["people"].as_array().unwrap().len() == 25
            && people["people"][0]["sign_in_count"] == 160,
        "Ranked activity page changed: {people}"
    );
    let next = request(
        &router,
        "/activity",
        &[("limit", "25".into()), ("offset", "25".into())],
    )
    .await?;
    ensure!(
        next["people"][0]["id"] != people["people"][0]["id"],
        "Activity pages repeat"
    );
    let matched = request(
        &router,
        "/activity",
        &[("search", "Activity Person 159".into())],
    )
    .await?;
    ensure!(
        matched["total"] == 1 && matched["stats"]["people"] == 160,
        "Activity filter changed global stats: {matched}"
    );
    let csv = String::from_utf8(
        request_bytes(
            &router,
            "/activity",
            &[("format", "csv".into()), ("limit", "2".into())],
        )
        .await?,
    )?;
    ensure!(
        csv.lines().count() == 161,
        "Activity export is truncated to page"
    );
    let scoped = request(
        &router,
        "/activity",
        &[
            ("app_id", "20000000-0000-4000-8000-000000000001".into()),
            ("limit", "10".into()),
        ],
    )
    .await?;
    ensure!(
        scoped["total"] == 160 && scoped["people"].as_array().unwrap().len() == 10,
        "App-scoped activity page mismatch"
    );
    let absent = request(
        &router,
        "/activity",
        &[("app_id", "20000000-0000-4000-8000-000000000099".into())],
    )
    .await?;
    ensure!(
        absent["total"] == 0 && absent["stats"]["people"] == 0,
        "Activity leaked another application scope"
    );
    crate::relationships::verify_compact_summaries(&mut c).await?;
    sqlx::query(&crate::tenants::sql("UPDATE source_documents SET metadata=jsonb_set(metadata,'{UserActivityAvailable}','false') WHERE id='access'")).execute(&mut *c).await?;
    let legacy = request(&router, "/activity", &[]).await?;
    ensure!(
        legacy["ranking_available"] == false
            && legacy["total"] == 1
            && legacy["people"][0]["recorded_days"] == 3
            && legacy["people"][0]["sign_in_count"].is_null(),
        "Legacy totals must not become user sign-in counts: {legacy}"
    );
    sqlx::query(&crate::tenants::sql("UPDATE source_records SET retired_at=now() WHERE source_id='access' AND collection='DailyActivity' AND object_id='legacy-1'")).execute(&mut *c).await?;
    let retired = request(&router, "/activity", &[]).await?;
    ensure!(
        retired["people"][0]["recorded_days"] == 2,
        "Legacy observer retirement not maintained"
    );
    sqlx::raw_sql(&crate::tenants::sql(r#"
      INSERT INTO platform_ad_snapshot(singleton,sha256,metadata,imported_by) VALUES(true,'ad-index-fixture','{"tenant_id":"ad-fixture"}','fixture');
      UPDATE source_documents SET metadata=metadata||'{"tenant_id":"ad-fixture"}' WHERE id='users';
      INSERT INTO source_records(source_id,collection,ordinal,tenant_id,object_id,data) VALUES('users','Users',99000,'ad-fixture','90000000-0000-4000-8000-000000000001','{"Id":"90000000-0000-4000-8000-000000000001","DisplayName":"Cloud Person","UserPrincipalName":"ad001@example.invalid","OnPremisesSecurityIdentifier":"S-1-fixture","OnPremisesSyncEnabled":true}');
      INSERT INTO platform_ad_records(collection,object_id,ordinal,data) SELECT 'Records','ad-'||n,n,jsonb_build_object('id','ad-'||n,'kind','user','name','AD Person '||lpad(n::text,4,'0'),'dn','CN=Person'||n||',DC=example,DC=invalid','parent_dn','DC=example,DC=invalid','upn','ad'||lpad(n::text,3,'0')||'@example.invalid','sid',CASE WHEN n=1 THEN 'S-1-fixture' ELSE '' END,'members','[]'::jsonb,'primary_group_members','[]'::jsonb,'member_of','[]'::jsonb,'attributes',jsonb_build_object('Description',repeat('wide ',1000))) FROM generate_series(1,500)n;
      INSERT INTO platform_ad_records(collection,object_id,ordinal,data) VALUES('Records','ad-group',501,jsonb_build_object('id','ad-group','kind','group','name','Large AD group','dn','CN=Group,DC=example,DC=invalid','parent_dn','DC=example,DC=invalid','members',(SELECT jsonb_agg('CN=Person'||n||',DC=example,DC=invalid') FROM generate_series(1,300)n),'primary_group_members','[]'::jsonb,'member_of','[]'::jsonb,'attributes','{}'::jsonb));
      INSERT INTO platform_ad_records(collection,object_id,ordinal,data) SELECT 'Records','container-'||n,501+n,jsonb_build_object('id','container-'||n,'kind','container','name','Container '||lpad(n::text,4,'0'),'dn','OU=C'||n||',DC=example,DC=invalid','parent_dn','','members','[]'::jsonb,'primary_group_members','[]'::jsonb,'member_of','[]'::jsonb) FROM generate_series(1,205)n;
    "#)).execute(&pool).await?;
    let ad = request(&router, "/api/ad/bootstrap", &[("limit", "25".into())]).await?;
    ensure!(
        ad["total"] == 706
            && ad["counts"]["user"] == 500
            && ad["records"].as_array().unwrap().len() == 25,
        "AD page/count mismatch: {ad}"
    );
    ensure!(
        ad["records"]
            .as_array()
            .unwrap()
            .iter()
            .all(|r| r.get("attributes").is_none() && r.get("members").is_none()),
        "AD page hydrated attributes or member arrays"
    );
    let first = request(&router, "/api/ad/object", &[("id", "ad-1".into())]).await?;
    ensure!(
        first["record"]["cloud_match"]["status"] == "matched"
            && first["record"]["transition"]["stage"] == "Directory synchronization observed",
        "AD exact correlation mismatch: {first}"
    );
    ensure!(
        first["memberships"].as_array().unwrap().len() == 1,
        "Reverse membership lookup lost a group"
    );
    let offpage = request(
        &router,
        "/api/ad/bootstrap",
        &[("q", "AD Person 0500".into())],
    )
    .await?;
    ensure!(
        offpage["total"] == 1 && offpage["records"][0]["id"] == "ad-500",
        "AD server search omitted off-page result"
    );
    let stage = request(
        &router,
        "/api/ad/bootstrap",
        &[("stage", "Directory synchronization observed".into())],
    )
    .await?;
    ensure!(
        stage["total"] == 1,
        "AD stage filter disagrees with selected-object projection: {stage}"
    );
    let tree = request(&router, "/api/ad/containers", &[]).await?;
    ensure!(
        tree["records"].as_array().unwrap().len() == 200 && tree["has_more"] == true,
        "AD containers are not paged"
    );
    let tree2 = request(&router, "/api/ad/containers", &[("offset", "200".into())]).await?;
    ensure!(
        tree2["records"].as_array().unwrap().len() == 5 && tree2["has_more"] == false,
        "AD container continuation mismatch"
    );
    let members = request(
        &router,
        "/api/ad/members",
        &[("id", "ad-group".into()), ("relation", "direct".into())],
    )
    .await?;
    ensure!(
        members["total"] == 300 && members["records"].as_array().unwrap().len() == 50,
        "AD group membership page mismatch: {members}"
    );
    let member = request(
        &router,
        "/api/ad/members",
        &[
            ("id", "ad-group".into()),
            ("relation", "direct".into()),
            ("q", "Person 0300".into()),
        ],
    )
    .await?;
    ensure!(
        member["total"] == 1 && member["records"][0]["id"] == "ad-300",
        "AD member search did not search entire indexed relationship"
    );
    let group = request(&router, "/api/ad/object", &[("id", "ad-group".into())]).await?;
    ensure!(
        group["record"].get("members").is_none() && group["record"]["member_count"] == 300,
        "AD selected object shipped entire member array"
    );
    let csv = String::from_utf8(
        request_bytes(&router, "/api/ad/export.csv", &[("kind", "user".into())]).await?,
    )?;
    ensure!(
        csv.lines().count() == 501,
        "AD streamed export omitted rows"
    );
    Ok(())
}

#[tokio::test]
#[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
async fn indexed_http_pages() -> Result<()> {
    let pool = PgPool::connect(&std::env::var("SAM_INCREMENTAL_TEST_DATABASE_URL")?).await?;
    let db: String = sqlx::query_scalar(&crate::tenants::sql("SELECT current_database()"))
        .fetch_one(&pool)
        .await?;
    ensure!(
        db.starts_with("sam_mcp_test"),
        "Disposable database required"
    );
    let name = format!("sam_mcp_test_index_{}", uuid::Uuid::new_v4().simple());
    sqlx::query(&crate::tenants::sql(&format!("CREATE DATABASE {name}")))
        .execute(&pool)
        .await?;
    let isolated = PgPool::connect_with((*pool.connect_options()).clone().database(&name)).await?;
    let result = exercise(isolated.clone()).await;
    isolated.close().await;
    let cleanup = sqlx::query(&crate::tenants::sql(&format!(
        "DROP DATABASE {name} WITH (FORCE)"
    )))
    .execute(&pool)
    .await;
    result?;
    cleanup?;
    Ok(())
}
