//! Explicitly delegated source configuration. No execution, credentials or evidence writes.
use crate::{invalid, ApiError, ApiResult, App, User};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

pub fn routes() -> Router<App> {
    Router::new()
        .route("/service/api/source-definitions", get(list))
        .route(
            "/service/api/source-definitions/:id",
            axum::routing::put(save),
        )
}
pub async fn authorize(app: &App, headers: &HeaderMap) -> ApiResult<User> {
    let user = crate::permissions::write(app, headers, "collection.sources.edit").await?;
    root_scope()?;
    Ok(user)
}
pub(crate) fn root_scope() -> ApiResult<()> {
    if crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Collector source definitions belong to the DSUS workspace.".into(),
        ));
    }
    Ok(())
}
async fn list(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "collection.sources.edit").await?;
    root_scope()?;
    // Definition and revision must come from one statement so a concurrent update
    // cannot pair old content with a new revision and allow a lost update.
    let saved = sqlx::query(&crate::tenants::sql("SELECT source_id,definition,version FROM platform_source_definitions WHERE workspace='DSUS' ORDER BY source_id")).fetch_all(&app.pool).await?;
    let mut definitions: Vec<Value> = match &app.source_root {
        Some(root) if root.join("connections.json").exists() => crate::sources::read_manifest(root)
            .map_err(crate::ingestion_setup::error)?
            .sources
            .iter()
            .filter(|d| crate::sources::collector_source(&d.id))
            .map(|d| json!({"definition":d,"version":0}))
            .collect(),
        _ => vec![],
    };
    for row in saved {
        let id: String = row.get("source_id");
        if !crate::sources::collector_source(&id) {
            continue;
        }
        let value = json!({"definition":row.get::<Value,_>("definition"),"version":row.get::<i64,_>("version")});
        if let Some(existing) = definitions.iter_mut().find(|d| d["definition"]["id"] == id) {
            *existing = value;
        } else {
            definitions.push(value);
        }
    }
    let connections: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('id',id,'label',label,'version',version,'enabled',enabled,'freshness_hours',freshness_hours) FROM source_connections ORDER BY id")).fetch_all(&app.pool).await?;
    Ok(Json(
        json!({"definitions":definitions,"connections":connections,"supported_sources":crate::service::contracts().iter().filter(|c|c["id"].as_str().is_some_and(crate::sources::collector_source)).map(|c|c["id"].clone()).collect::<Vec<_>>(),"can_edit":!app.read_only}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Change {
    version: i64,
    definition: crate::sources::SourceDefinition,
}
async fn save(
    State(app): State<App>,
    Path(id): Path<String>,
    headers: HeaderMap,
    Json(change): Json<Change>,
) -> ApiResult<Json<Value>> {
    let user = authorize(&app, &headers).await?;
    if id != change.definition.id || change.version < 0 || !crate::sources::collector_source(&id) {
        return Err(invalid(
            "Choose an existing supported collector source and its current version.",
        ));
    }
    crate::sources::validate_definition(&change.definition).map_err(|e| invalid(&e.to_string()))?;
    let root = app
        .source_root
        .as_ref()
        .ok_or_else(|| invalid("The collector staging directory is not configured."))?;
    // Validate the same bounded, path-checked input as the existing create workflow.
    let observation =
        crate::sources::observe(root, &change.definition).map_err(|e| invalid(&e.to_string()))?;
    let mut tx = app.pool.begin().await?;
    // Covers the first overlay as well as later revisions. The source ID/kind is immutable.
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("source-definition:{id}"))
    .execute(&mut *tx)
    .await?;
    let saved = sqlx::query(&crate::tenants::sql("SELECT definition,version FROM platform_source_definitions WHERE workspace='DSUS' AND source_id=$1 FOR UPDATE")).bind(&id).fetch_optional(&mut *tx).await?;
    let before = if let Some(row) = &saved {
        if row.get::<i64, _>("version") != change.version {
            return Err(conflict());
        }
        row.get::<Value, _>("definition")
    } else {
        if change.version != 0 {
            return Err(conflict());
        }
        let manifest =
            crate::sources::read_manifest(root).map_err(crate::ingestion_setup::error)?;
        let def = manifest
            .sources
            .iter()
            .find(|d| d.id == id)
            .ok_or_else(|| invalid("Source not defined. Add it first."))?;
        json!(def)
    };
    if before["kind"] != change.definition.kind {
        return Err(invalid("A source kind cannot be changed."));
    }
    let after = json!(change.definition);
    let version: i64 = sqlx::query_scalar(&crate::tenants::sql("INSERT INTO platform_source_definitions(workspace,source_id,definition,actor) VALUES('DSUS',$1,$2,$3) ON CONFLICT(workspace,source_id) DO UPDATE SET definition=EXCLUDED.definition,actor=EXCLUDED.actor,version=platform_source_definitions.version+1 RETURNING version")).bind(&id).bind(&after).bind(&user.name).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('source-setup',$1,$2,'Change source definition',$3,$4)")).bind(&id).bind(&user.name).bind(before).bind(after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"saved":true,"version":version,"observation":observation}),
    ))
}
fn conflict() -> ApiError {
    ApiError(
        StatusCode::CONFLICT,
        "Source definition changed. Refresh before saving.".into(),
    )
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use axum::{
        body::{to_bytes, Body},
        http::Request,
    };
    use tower::ServiceExt;

    pub(crate) fn headers(admin: bool) -> HeaderMap {
        let mut h = HeaderMap::new();
        h.insert(
            "x-auth-request-email",
            if admin {
                "admin@example.invalid"
            } else {
                "editor@example.invalid"
            }
            .parse()
            .unwrap(),
        );
        h.insert(
            "x-auth-request-groups",
            if admin { "asset-admin" } else { "asset-viewer" }
                .parse()
                .unwrap(),
        );
        h.insert(
            "x-requested-with",
            "software-asset-manager".parse().unwrap(),
        );
        h
    }
    pub(crate) async fn http(
        app: &App,
        h: HeaderMap,
        method: &str,
        path: &str,
        body: Value,
    ) -> (StatusCode, Value) {
        let mut req = Request::builder()
            .method(method)
            .uri(path)
            .body(Body::from(body.to_string()))
            .unwrap();
        *req.headers_mut() = h;
        req.headers_mut()
            .insert("content-type", "application/json".parse().unwrap());
        let res = crate::secure_router(crate::platform_routes(), app.clone())
            .oneshot(req)
            .await
            .unwrap();
        let status = res.status();
        let bytes = to_bytes(res.into_body(), 1024 * 1024).await.unwrap();
        (
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        )
    }
    #[tokio::test]
    async fn other_workspace_cannot_edit_root_definitions() {
        let tenant = crate::tenants::Tenant {
            id: uuid::Uuid::new_v4(),
            code: "OTHER".into(),
            directory: "fixture".into(),
            client: "fixture".into(),
            role: "admin".into(),
            version: 1,
        };
        crate::tenants::in_scope(tenant, async {
            assert_eq!(root_scope().unwrap_err().0, StatusCode::FORBIDDEN);
            let mut tools = crate::mcp_platform::tools(&[
                json!("collection.sources.edit"),
                json!("collection.read"),
            ]);
            crate::mcp_platform::restrict_context(&mut tools, "admin");
            assert!(!tools.iter().any(|t| t["name"] == "add_collector_source"));
        })
        .await;
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_MCP_TEST_DATABASE_URL"]
    async fn collector_editor_web_mcp_authorization_and_versioning() -> anyhow::Result<()> {
        let options: sqlx::postgres::PgConnectOptions =
            std::env::var("SAM_MCP_TEST_DATABASE_URL")?.parse()?;
        anyhow::ensure!(
            options
                .get_database()
                .is_some_and(|d| d.starts_with("sam_mcp_test")),
            "Disposable database required"
        );
        let admin = sqlx::PgPool::connect_with(options.clone()).await?;
        let name = format!("sam_mcp_test_editor_{}", uuid::Uuid::new_v4().simple());
        sqlx::query(&crate::tenants::sql(&format!("CREATE DATABASE {name}")))
            .execute(&admin)
            .await?;
        let pool = sqlx::PgPool::connect_with(options.database(&name)).await?;
        let root = std::env::temp_dir().join(&name);
        std::fs::create_dir(&root)?;
        let result=async {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            std::fs::write(root.join("users.json"),r#"{"Users":[],"RecordCount":0}"#)?;
            let app=App{pool:pool.clone(),auth:"proxy".into(),read_only:false,source_root:Some(root.clone())};
            let mut definition=json!({"id":"users","kind":"users","label":"Users","file":"users.json","origin":"Synthetic fixture","freshness_hours":24,"sha256":null});
            // Administrator is explicitly denied on both transports, including legacy mutation aliases.
            assert_eq!(http(&app,headers(true),"POST","/service/api/setup-definitions",definition.clone()).await.0,StatusCode::FORBIDDEN);
            for path in ["/api/admin/connections/users","/service/api/connections/users"] {
                assert_eq!(http(&app,headers(true),"PATCH",path,json!({"version":0,"enabled":true,"freshness_hours":24})).await.0,StatusCode::FORBIDDEN);
            }
            assert_eq!(crate::mcp_platform::call(&app,&headers(true),"add_collector_source",definition.clone()).await.unwrap_err().0,StatusCode::FORBIDDEN);
            // Explicit grants retain normal policy semantics. No admin role required.
            sqlx::query(&crate::tenants::sql("INSERT INTO permission_policies(subject_type,subject,permissions,updated_by) VALUES('user','editor@example.invalid','[\"collection.read\",\"collection.sources.edit\"]','fixture')")).execute(&pool).await?;
            let added=crate::mcp_platform::call(&app,&headers(false),"add_collector_source",definition.clone()).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(added["data"]["saved"],true);
            let catalog=http(&app,headers(false),"GET","/service/api/source-definitions",Value::Null).await;
            assert_eq!(catalog.0,StatusCode::OK);assert_eq!(catalog.1["definitions"][0]["version"],1);
            definition["label"]=json!("Updated users");
            let update=json!({"version":1,"definition":definition});
            let saved=http(&app,headers(false),"PUT","/service/api/source-definitions/users",update.clone()).await;
            assert_eq!(saved.0,StatusCode::OK);assert_eq!(saved.1["version"],2);
            let mut stale=update.clone();stale["id"]=json!("users");
            assert_eq!(crate::mcp_platform::call(&app,&headers(false),"update_collector_source",stale).await.unwrap_err().0,StatusCode::CONFLICT);
            let registry=crate::sources::registry(&pool,&root).await?;
            assert_eq!(registry.sources[0].label,"Updated users");
            let connection=crate::mcp_platform::call(&app,&headers(false),"configure_collector_source",json!({"id":"users","version":0,"enabled":true,"freshness_hours":48})).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(connection["data"]["ok"],true);
            // No privilege escalation to execution, schedules, or policy management.
            for path in ["/api/collection/jobs","/service/api/setup/users"] {
                assert_eq!(http(&app,headers(false),"POST",path,json!({})).await.0,StatusCode::FORBIDDEN);
            }
            let mut readonly=app.clone();readonly.read_only=true;
            assert_eq!(http(&readonly,headers(false),"PUT","/service/api/source-definitions/users",update.clone()).await.0,StatusCode::FORBIDDEN);
            let mut missing_verification=headers(false);missing_verification.remove("x-requested-with");
            assert_eq!(http(&app,missing_verification,"PUT","/service/api/source-definitions/users",update.clone()).await.0,StatusCode::FORBIDDEN);
            let mut traversal=definition.clone();traversal["file"]=json!("../users.json");
            assert_eq!(http(&app,headers(false),"PUT","/service/api/source-definitions/users",json!({"version":2,"definition":traversal})).await.0,StatusCode::UNPROCESSABLE_ENTITY);
            // Changing source metadata never imports evidence or launches work.
            let counts:(i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.runs),(SELECT count(*) FROM source_documents),(SELECT count(*) FROM audit WHERE entity_type IN ('source','source-setup'))")).fetch_one(&pool).await?;
            assert_eq!(counts,(0,0,3));
            let live=crate::mcp_platform::call(&app,&headers(false),"configure_collector_source",json!({"id":"defender_devices","version":0,"enabled":true,"freshness_hours":48})).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(live["data"]["ok"],true);
            // Jamf configuration uses the same explicit role on both transports.
            let jamf=json!({"version":0,"config":crate::jamf::tests::config()});
            assert_eq!(http(&app,headers(true),"PUT","/service/api/jamf",jamf.clone()).await.0,StatusCode::FORBIDDEN);
            assert_eq!(crate::mcp_platform::call(&app,&headers(true),"configure_jamf",jamf.clone()).await.unwrap_err().0,StatusCode::FORBIDDEN);
            let saved=crate::mcp_platform::call(&app,&headers(false),"configure_jamf",jamf.clone()).await.map_err(|e|anyhow::anyhow!("Jamf configure: {}",e.1))?;assert_eq!(saved["data"]["version"],1);
            assert_eq!(http(&app,headers(false),"PUT","/service/api/jamf",jamf.clone()).await.0,StatusCode::CONFLICT);
            assert!(crate::jamf_service::enabled(&app.pool).await?);
            sqlx::query(&crate::tenants::sql("UPDATE source_connections SET enabled=false WHERE id='jamf_devices'")).execute(&app.pool).await?;
            assert!(!crate::jamf_service::enabled(&app.pool).await?);
            assert!(crate::catalog_index::fields("jamf_devices","Resources", &["Storage"]).is_err());
            assert!(crate::catalog_index::fields("jamf_devices","Resources", &["TotalStorageSpaceInBytes"]).is_ok());
            let mut wrong=jamf.clone();wrong["version"]=json!(1);wrong["config"]["tenant_id"]=json!(uuid::Uuid::new_v4());
            assert_eq!(http(&app,headers(false),"PUT","/service/api/jamf",wrong).await.0,StatusCode::UNPROCESSABLE_ENTITY);
            let mut gateway=jamf.clone();gateway["version"]=json!(1);
            gateway["config"]["profile"]=json!(crate::jamf::GATEWAY_PROFILE);
            gateway["config"]["origin"]=json!("https://us.api.jamfcloud.com");
            assert_eq!(http(&app,headers(false),"PUT","/service/api/jamf",gateway.clone()).await.0,StatusCode::UNPROCESSABLE_ENTITY);
            gateway["config"]["gateway_tenant_id"]=json!("55555555-5555-4555-8555-555555555555");
            let saved=http(&app,headers(false),"PUT","/service/api/jamf",gateway.clone()).await;
            assert_eq!(saved.0,StatusCode::OK);assert_eq!(saved.1["version"],2);
            let state=crate::mcp_platform::call(&app,&headers(false),"jamf_configuration",json!({})).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(state["data"]["connection"]["config"],gateway["config"]);
            assert_eq!(crate::mcp_platform::call(&app,&headers(false),"configure_jamf",gateway).await.unwrap_err().0,StatusCode::CONFLICT);
            // Environment IDs round-trip through the same Web/MCP configuration contract.
            let mut environment=jamf.clone();environment["version"]=json!(2);
            environment["config"]["profile"]=json!(crate::jamf::GATEWAY_PROFILE);
            environment["config"]["origin"]=json!("https://us.api.jamfcloud.com");
            environment["config"]["gateway_environment_id"]=json!("66666666-6666-4666-8666-666666666666");
            assert_eq!(http(&app,headers(false),"PUT","/service/api/jamf",environment.clone()).await.0,StatusCode::OK);
            let requested=crate::mcp_platform::call(&app,&headers(false),"validate_jamf",json!({})).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(requested["data"]["status"],"Queued");
            let same=http(&app,headers(false),"POST","/service/api/jamf/check",json!({})).await;
            assert_eq!(same.0,StatusCode::OK);assert_eq!(same.1["id"],requested["data"]["id"]);
            assert!(crate::jamf_service::finish_check(&pool,uuid::Uuid::parse_str(same.1["id"].as_str().unwrap())?,3,json!({"status":"Failed","message":"fixture completed"})).await?);
            // Concurrent clicks share a single readiness job. Results are fenced by ID and version.
            let (a,b)=tokio::join!(crate::jamf_service::queue_check(&pool),crate::jamf_service::queue_check(&pool));
            let (a,la)=a?;let (b,lb)=b?;assert_eq!(a,b);assert_ne!(la,lb);
            let check_id=uuid::Uuid::parse_str(a["id"].as_str().unwrap())?;
            assert!(!crate::jamf_service::finish_check(&pool,uuid::Uuid::new_v4(),3,json!({"status":"Passed"})).await?);
            assert!(!crate::jamf_service::finish_check(&pool,check_id,2,json!({"status":"Passed"})).await?);
            assert!(crate::jamf_service::finish_check(&pool,check_id,3,json!({"status":"Passed","total_computers":874,"sampled":1})).await?);
            let state=crate::mcp_platform::call(&app,&headers(false),"jamf_configuration",json!({})).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert_eq!(state["data"]["connection"]["config"],environment["config"]);
            assert_eq!(state["data"]["connection"]["check"]["status"],"Passed");
            assert!(!crate::jamf_service::finish_check(&pool,check_id,3,json!({"status":"Failed"})).await?);
            let (stale,_)=crate::jamf_service::queue_check(&pool).await?;
            sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET last_check=last_check || jsonb_build_object('queued_at',now()-interval '6 minutes') WHERE id")).execute(&pool).await?;
            let expired=http(&app,headers(false),"GET","/service/api/jamf",Value::Null).await;
            assert_eq!(expired.1["connection"]["check"]["status"],"Failed");
            assert!(!crate::jamf_service::finish_check(&pool,uuid::Uuid::parse_str(stale["id"].as_str().unwrap())?,3,json!({"status":"Passed"})).await?);
            let (old,_)=crate::jamf_service::queue_check(&pool).await?;
            environment["version"]=json!(3);
            assert_eq!(http(&app,headers(false),"PUT","/service/api/jamf",environment).await.0,StatusCode::OK);
            assert!(crate::jamf_service::run_check(&pool,uuid::Uuid::parse_str(old["id"].as_str().unwrap())?).await.is_err());
            assert!(!crate::jamf_service::finish_check(&pool,uuid::Uuid::parse_str(old["id"].as_str().unwrap())?,3,json!({"status":"Passed"})).await?);
            assert_eq!(http(&app,headers(true),"POST","/service/api/jamf/check",json!({})).await.0,StatusCode::FORBIDDEN);
            assert_eq!(http(&readonly,headers(false),"POST","/service/api/jamf/check",json!({})).await.0,StatusCode::FORBIDDEN);
            // A missing Kubernetes launcher produces an explicit failed result, not a stuck queue.
            let (queued,_) = crate::jamf_service::queue_check(&pool).await?;
            assert_eq!(queued["version"],4);
            assert!(crate::jamf_service::dispatch_check(&pool).await.is_err());
            let failed=http(&app,headers(false),"GET","/service/api/jamf",Value::Null).await;
            assert_eq!(failed.1["connection"]["check"]["status"],"Failed");
            assert_eq!(sqlx::query_scalar::<_,i64>(&crate::tenants::sql("SELECT count(*) FROM collection.runs")).fetch_one(&pool).await?,0);
            // Configuration does not imply inventory-read or execution permissions.
            assert_eq!(http(&app,headers(false),"GET","/api/jamf/devices",Value::Null).await.0,StatusCode::FORBIDDEN);
            let page=http(&app,headers(true),"GET","/api/jamf/devices?sort=software_count&direction=desc",Value::Null).await;
            assert_eq!(page.0,StatusCode::OK,"{}",page.1);assert_eq!(page.1["items"],json!([]));
            assert_eq!(http(&app,headers(true),"GET","/api/jamf/devices?sort=invalid",Value::Null).await.0,StatusCode::UNPROCESSABLE_ENTITY);
            let before = crate::permissions::effective(&app,&headers(true)).await.map_err(|e|anyhow::anyhow!(e.1))?;
            let self_grant=json!({"subject_type":"user","subject":"admin@example.invalid","permissions":["collection.read","collection.sources.edit"],"version":0,"reason":"Explicit Collector Editor assignment","action":"add"});
            let preview=http(&app,headers(true),"POST","/api/permissions/preview",self_grant.clone()).await;
            assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);
            assert_eq!(preview.1["removed"],json!([]));
            assert_eq!(preview.1["effective_change"]["removed"],json!([]));
            assert_eq!(preview.1["effective_change"]["added"],json!(["collection.sources.edit"]));
            assert_eq!(http(&app,headers(true),"PUT","/api/permissions",self_grant.clone()).await.0,StatusCode::OK);
            let after = crate::permissions::effective(&app,&headers(true)).await.map_err(|e|anyhow::anyhow!(e.1))?;
            for p in before["permissions"].as_array().unwrap(){assert!(after["permissions"].as_array().unwrap().contains(p));}
            assert!(after["permissions"].as_array().unwrap().contains(&json!("collection.sources.edit")));
            assert!(crate::mcp_platform::tools(after["permissions"].as_array().unwrap()).iter().any(|t|t["name"]=="configure_jamf"));
            assert_eq!(http(&app,headers(true),"PUT","/api/permissions",self_grant.clone()).await.0,StatusCode::CONFLICT);
            assert_eq!(http(&app,headers(true),"POST","/api/permissions/preview",self_grant).await.0,StatusCode::CONFLICT);
            let audit:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('actor',actor,'additive',after_additive,'reason',reason) FROM permission_changes WHERE subject='admin@example.invalid' ORDER BY id DESC LIMIT 1")).fetch_one(&pool).await?;
            assert_eq!(audit["actor"],"admin@example.invalid");assert_eq!(audit["additive"],true);
            let existing=json!({"subject_type":"user","subject":"editor@example.invalid","permissions":["ad.read"],"version":1,"reason":"Keep existing explicit grants","action":"add"});
            assert_eq!(http(&app,headers(true),"PUT","/api/permissions",existing).await.0,StatusCode::OK);
            let retained=crate::permissions::effective(&app,&headers(false)).await.map_err(|e|anyhow::anyhow!(e.1))?;
            assert!(retained["permissions"].as_array().unwrap().contains(&json!("collection.sources.edit")));
            assert!(retained["permissions"].as_array().unwrap().contains(&json!("ad.read")));
            assert!(!retained["permissions"].as_array().unwrap().contains(&json!("insights.read")));
            let version:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT version FROM permission_policies WHERE subject='admin@example.invalid' AND subject_type='user'")).fetch_one(&pool).await?;
            let revoke=json!({"subject_type":"user","subject":"admin@example.invalid","permissions":["collection.read"],"version":version,"reason":"Revoke source editing only","action":"replace","additive":true});
            assert_eq!(http(&app,headers(true),"PUT","/api/permissions",revoke).await.0,StatusCode::OK);
            let revoked=crate::permissions::effective(&app,&headers(true)).await.map_err(|e|anyhow::anyhow!(e.1))?;
            for p in before["permissions"].as_array().unwrap(){assert!(revoked["permissions"].as_array().unwrap().contains(p));}
            assert!(!revoked["permissions"].as_array().unwrap().contains(&json!("collection.sources.edit")));
            // Delegated permission managers do not gain administrator self-assignment.
            sqlx::query(&crate::tenants::sql("UPDATE permission_policies SET permissions=permissions || '[\"permissions.manage\"]'::jsonb WHERE subject='editor@example.invalid'")).execute(&pool).await?;
            let delegated=json!({"subject_type":"user","subject":"editor@example.invalid","permissions":["portfolio.write","portfolio.read"],"version":2,"reason":"Self assignment","action":"add"});
            assert_eq!(http(&app,headers(false),"POST","/api/permissions/preview",delegated.clone()).await.0,StatusCode::FORBIDDEN);
            assert_eq!(http(&app,headers(false),"PUT","/api/permissions",delegated).await.0,StatusCode::FORBIDDEN);
            sqlx::query(&crate::tenants::sql("UPDATE permission_policies SET permissions='[\"collection.read\"]' WHERE subject='editor@example.invalid'")).execute(&pool).await?;
            assert_eq!(http(&app,headers(false),"PUT","/service/api/source-definitions/users",update).await.0,StatusCode::FORBIDDEN);
            assert_eq!(crate::mcp_platform::call(&app,&headers(false),"collector_source_definitions",json!({})).await.unwrap_err().0,StatusCode::FORBIDDEN);

            // Named roles preserve overlapping and pre-existing direct grants.
            for role in ["viewer","collector_editor"] {
                let version:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT version FROM permission_policies WHERE subject='admin@example.invalid' AND subject_type='user'")).fetch_one(&pool).await?;
                let change=json!({"subject_type":"user","subject":"admin@example.invalid","permissions":[],"version":version,"reason":"Named role fixture","action":"grant_role","role":role});
                let response=http(&app,headers(true),"PUT","/api/permissions",change.clone()).await;
                assert_eq!(response.0,StatusCode::OK,"{:?}",response.1);
                assert_eq!(http(&app,headers(true),"PUT","/api/permissions",change).await.0,StatusCode::CONFLICT);
            }
            let version:i64=sqlx::query_scalar(&crate::tenants::sql("SELECT version FROM permission_policies WHERE subject='admin@example.invalid' AND subject_type='user'")).fetch_one(&pool).await?;
            let revoke=json!({"subject_type":"user","subject":"admin@example.invalid","permissions":[],"version":version,"reason":"Remove only Collector Editor","action":"revoke_role","role":"collector_editor"});
            assert_eq!(http(&app,headers(true),"PUT","/api/permissions",revoke).await.0,StatusCode::OK);
            let grants:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('roles',role_grants,'direct',direct_permissions,'permissions',permissions) FROM permission_policies WHERE subject='admin@example.invalid' AND subject_type='user'")).fetch_one(&pool).await?;
            assert!(grants["roles"]["viewer"].is_array());assert!(grants["roles"]["collector_editor"].is_null());
            assert_eq!(grants["direct"],json!(["collection.read"]));
            assert!(grants["permissions"].as_array().unwrap().contains(&json!("collection.read")));
            assert!(!grants["permissions"].as_array().unwrap().contains(&json!("collection.sources.edit")));
            let audit:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT after_grants FROM permission_changes WHERE subject='admin@example.invalid' ORDER BY id DESC LIMIT 1")).fetch_one(&pool).await?;
            assert_eq!(audit["roles"],grants["roles"]);
            // Populate only compact current profiles through the normal fixture source path.
            let tenant=std::env::var("MCP_AUTH_TENANT_ID").unwrap_or_else(|_|"22222222-2222-4222-8222-222222222222".into());
            sqlx::query(&crate::tenants::sql(r#"INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES('groups','Groups','fixture','fixture','{"collection_status":"Complete","collection_contract_version":2}') ON CONFLICT(id) DO UPDATE SET metadata=EXCLUDED.metadata"#)).execute(&pool).await?;
            for (n,role) in [(1,"viewer"),(2,"editor"),(3,"admin")] {
                let id=format!("10000000-0000-4000-8000-{n:012}");
                let group=std::env::var(format!("{}_GROUP",role.to_uppercase())).unwrap_or_else(|_|format!("asset-{role}"));
                sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,tenant_id,object_id,parent_id,ordinal,data) VALUES('groups','Resources',$1,$2,'',$3,$4)"))
                    .bind(&tenant).bind(&id).bind(n as i64).bind(json!({"Id":id,"DisplayName":group})).execute(&pool).await?;
                sqlx::query(&crate::tenants::sql("INSERT INTO source_records(source_id,collection,tenant_id,object_id,parent_id,ordinal,data) SELECT 'groups','Members',$1,'stored-'||n,$2,n,jsonb_build_object('Id','person-'||n,'DisplayName','Person '||lpad(n::text,3,'0'),'UserPrincipalName','person'||n||'@example.invalid','MemberType','#microsoft.graph.user') FROM generate_series(1,60) n"))
                    .bind(&tenant).bind(&id).execute(&pool).await?;
            }
            let first=http(&app,headers(true),"GET","/api/permissions/members",Value::Null).await;
            assert_eq!(first.0,StatusCode::OK,"{:?}",first.1);assert_eq!(first.1["records"].as_array().unwrap().len(),50);assert_eq!(first.1["next"],50);
            assert_eq!(first.1["records"][0]["role"],"Administrator");
            let second=http(&app,headers(true),"GET","/api/permissions/members?offset=50",Value::Null).await;
            assert_eq!(second.1["records"].as_array().unwrap().len(),10);assert!(second.1["next"].is_null());
            let search=http(&app,headers(true),"GET","/api/permissions/members?q=person60%40example.invalid",Value::Null).await;
            assert_eq!(search.1["records"].as_array().unwrap().len(),1);assert_eq!(search.1["records"][0]["id"],"person-60");
            let denied=http(&app,headers(false),"GET","/api/permissions/members",Value::Null).await;
            assert_eq!(denied.0,StatusCode::FORBIDDEN);
            anyhow::Ok(())
        }.await;
        pool.close().await;
        // Only this UUID-named disposable fixture database; tolerate asynchronous
        // connection shutdown after the pool has been closed.
        sqlx::query(&crate::tenants::sql(&format!(
            "DROP DATABASE {name} WITH (FORCE)"
        )))
        .execute(&admin)
        .await?;
        std::fs::remove_dir_all(&root)?;
        result
    }
}
