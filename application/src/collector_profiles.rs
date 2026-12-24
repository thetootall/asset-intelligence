//! JSON editing over the existing configuration stores and validators.
//! Profile data is never reduced to a generic subset or copied into a competing store.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

fn section(
    kind: &str,
    version: i64,
    config: Value,
    route: String,
    method: &str,
    field: &str,
) -> Value {
    json!({"kind":kind,"version":version,"configuration":config,"save":{"route":route,"method":method,"field":field}})
}

async fn read(app: &App, headers: &HeaderMap, id: &str) -> ApiResult<Value> {
    crate::permissions::require(app, headers, "collection.sources.edit").await?;
    crate::collector_editor::root_scope()?;
    let contract = crate::service::contracts()
        .into_iter()
        .find(|p| p["id"] == id)
        .ok_or_else(|| invalid("Unsupported collector profile"))?;
    let mut sections = Vec::new();
    let connection = sqlx::query(&crate::tenants::sql(
        "SELECT version,enabled,freshness_hours FROM source_connections WHERE id=$1",
    ))
    .bind(id)
    .fetch_optional(&app.pool)
    .await?;
    if let Some(row) = connection {
        sections.push(section("connection",row.get("version"),json!({"enabled":row.get::<bool,_>("enabled"),"freshness_hours":row.get::<i64,_>("freshness_hours")}),format!("/service/api/connections/{id}"),"PATCH",""));
    }
    let saved = sqlx::query(&crate::tenants::sql("SELECT version,definition FROM platform_source_definitions WHERE workspace='DSUS' AND source_id=$1"))
        .bind(id).fetch_optional(&app.pool).await?;
    let definition = if let Some(row) = saved {
        Some((
            row.get::<i64, _>("version"),
            row.get::<Value, _>("definition"),
        ))
    } else if let Some(root) = &app.source_root {
        if root.join("connections.json").exists() {
            crate::sources::read_manifest(root)
                .map_err(crate::ingestion_setup::error)?
                .sources
                .into_iter()
                .find(|s| s.id == id)
                .map(|s| (0, json!(s)))
        } else {
            None
        }
    } else {
        None
    };
    if let Some((version, definition)) = definition {
        sections.push(section(
            "source definition",
            version,
            definition,
            format!("/service/api/source-definitions/{id}"),
            "PUT",
            "definition",
        ));
    }
    if crate::collector_scope::supported(id) {
        let current = crate::collector_scope::current(&mut *app.pool.acquire().await?, id).await?;
        sections.push(section(
            "collection scope",
            current["version"].as_i64().unwrap_or(0),
            current["scope"].clone(),
            format!("/service/api/collector-scopes/{id}"),
            "PUT",
            "scope",
        ));
    }
    let administrator = crate::identity(app, headers)?.role == "admin";
    if id == "sam" && administrator {
        let current = crate::portfolio_settings::read(app).await?;
        sections.push(section(
            "inventory catalog",
            current["version"].as_i64().unwrap_or(0),
            current["settings"].clone(),
            "/service/api/portfolio-settings".into(),
            "POST",
            "settings",
        ));
    }
    if id == crate::jamf::SOURCE {
        let current:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'config',config) FROM jamf_configuration WHERE id")).fetch_optional(&app.pool).await?;
        if let Some(current) = current {
            sections.push(section(
                "Jamf connection",
                current["version"].as_i64().unwrap_or(0),
                crate::connector_calls::expand_configuration(
                    crate::jamf::SOURCE,
                    current["config"].clone(),
                ),
                "/service/api/jamf".into(),
                "PUT",
                "config",
            ));
        }
    }
    if ["svr", "sdhc_guests"].contains(&id) && administrator {
        let current:Option<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'configuration',configuration) FROM jira_connector WHERE id='DSUS'")).fetch_optional(&app.pool).await?;
        if let Some(current) = current {
            sections.push(section(
                "Jira connection",
                current["version"].as_i64().unwrap_or(0),
                crate::connector_calls::expand_configuration(
                    "jira",
                    current["configuration"].clone(),
                ),
                "/service/api/jira".into(),
                "POST",
                "configuration",
            ));
        }
    }
    Ok(
        json!({"schema_version":1,"source_id":id,"contract":contract,"sections":sections,"can_edit":!app.read_only,
        "note":"Each JSON profile retains its own schema, revision and permissions. Saving does not start collection. Existing inventory layouts, mappings and policy catalogs are preserved in full."}),
    )
}

pub async fn get(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    Ok(Json(read(&app, &headers, &id).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Preview {
    kind: String,
    version: i64,
    configuration: Value,
}

pub async fn preview(
    State(app): State<App>,
    headers: HeaderMap,
    Path(id): Path<String>,
    Json(input): Json<Preview>,
) -> ApiResult<Json<Value>> {
    crate::collector_editor::authorize(&app, &headers).await?;
    let profiles = read(&app, &headers, &id).await?;
    let before = profiles["sections"]
        .as_array()
        .unwrap()
        .iter()
        .find(|p| p["kind"] == input.kind)
        .ok_or_else(|| invalid("This configuration profile is unavailable"))?;
    if before["version"] != input.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Configuration changed. Reload before previewing or saving.".into(),
        ));
    }
    let mut after = input.configuration;
    let mut compatibility = Value::Null;
    match input.kind.as_str() {
        "inventory catalog" => {
            crate::portfolio_settings::validate(
                &after,
                &crate::portfolio_settings::builtin_rules().await?,
            )?;
            if let Some(schema) = after.get("input_schema").filter(|v| !v.is_null()) {
                crate::portfolio_schema::check(
                    schema,
                    None,
                    after["sheet"].as_str().unwrap_or("Inventory"),
                )
                .await?;
            }
        }
        "Jamf connection" => {
            let config: crate::jamf::Config =
                serde_json::from_value(after.clone()).map_err(|e| invalid(&e.to_string()))?;
            config.validate().map_err(|e| invalid(&e.to_string()))?;
        }
        "Jira connection" => {
            let config: crate::jira::Config =
                serde_json::from_value(after.clone()).map_err(|e| invalid(&e.to_string()))?;
            config.validate().map_err(|e| invalid(&e.to_string()))?;
        }
        "source definition" => {
            let config: crate::sources::SourceDefinition =
                serde_json::from_value(after.clone()).map_err(|e| invalid(&e.to_string()))?;
            if config.id != id || before["configuration"]["kind"] != config.kind {
                return Err(invalid("Source identity and kind are immutable"));
            }
            crate::sources::validate_definition(&config).map_err(|e| invalid(&e.to_string()))?;
            let root = app
                .source_root
                .as_ref()
                .ok_or_else(|| invalid("Staging directory unavailable"))?;
            crate::sources::observe(root, &config).map_err(|e| invalid(&e.to_string()))?;
        }
        "connection" => {
            #[derive(Deserialize)]
            #[serde(deny_unknown_fields)]
            struct Connection {
                enabled: bool,
                freshness_hours: i64,
            }
            let config: Connection =
                serde_json::from_value(after.clone()).map_err(|e| invalid(&e.to_string()))?;
            if !(1..=8760).contains(&config.freshness_hours) {
                return Err(invalid("Freshness must be 1–8760 hours"));
            }
            after = json!({"enabled":config.enabled,"freshness_hours":config.freshness_hours});
        }
        "collection scope" => {
            if id != crate::jamf::SOURCE && after["api_calls"].is_null() {
                after["api_calls"] = before["configuration"]["api_calls"].clone();
            }
            let scope: crate::collector_scope::Scope =
                serde_json::from_value(after.clone()).map_err(|e| invalid(&e.to_string()))?;
            let scope = scope.validate(&id).map_err(|e| invalid(&e.to_string()))?;
            compatibility = crate::collector_scope::compatibility(&app.pool, &id, &scope)
                .await
                .map_err(crate::ingestion_setup::error)?;
            after = json!(scope);
        }
        _ => return Err(invalid("Unsupported configuration profile")),
    }
    let mut changes = Vec::new();
    diff("", &before["configuration"], &after, &mut changes);
    Ok(Json(
        json!({"valid":true,"version":input.version,"configuration":after,"changes":changes,"compatibility":compatibility}),
    ))
}

fn diff(path: &str, before: &Value, after: &Value, changes: &mut Vec<Value>) {
    if before == after {
        return;
    }
    if let (Some(left), Some(right)) = (before.as_object(), after.as_object()) {
        let keys: std::collections::BTreeSet<_> = left.keys().chain(right.keys()).collect();
        for key in keys {
            let next = format!("{path}/{}", key.replace('~', "~0").replace('/', "~1"));
            if !left.contains_key(key) || !right.contains_key(key) {
                changes.push(json!({"path":next,"before":left.get(key),"after":right.get(key),"operation":if left.contains_key(key){"remove"}else{"add"}}));
            } else {
                diff(&next, &left[key], &right[key], changes);
            }
        }
    } else {
        changes.push(json!({"path":path,"before":before,"after":after,"operation":"replace"}));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn nested_profiles_and_null_removals_are_visible() {
        let before = json!({"input_schema":{"Layouts":[{"Id":"four-section"},{"Id":"modern"},{"Id":"legacy"}]},"overrides":null,"a/b":1});
        let mut after = before.clone();
        after["input_schema"]["Layouts"][1]["Id"] = json!("changed");
        after.as_object_mut().unwrap().remove("overrides");
        after["a/b"] = json!(2);
        let mut changes = vec![];
        diff("", &before, &after, &mut changes);
        assert_eq!(changes.len(), 3);
        assert!(changes.iter().any(|v| v["path"] == "/a~1b"));
        assert!(changes
            .iter()
            .any(|v| v["path"] == "/overrides" && v["operation"] == "remove"));
        assert!(changes
            .iter()
            .any(|v| v["path"] == "/input_schema/Layouts"
                && v["before"].as_array().unwrap().len() == 3));
    }
}
