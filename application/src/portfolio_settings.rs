//! Durable portfolio input selection and versioned quality configuration.
use crate::{ApiError, ApiResult, App};
use axum::{
    extract::State,
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use sqlx::Row;

pub async fn builtin_rules() -> ApiResult<Value> {
    let root = std::env::var("SAM_QUALITY_RUNTIME").unwrap_or_else(|_| "/opt/sam-quality".into());
    let bytes =
        tokio::fs::read(std::path::Path::new(&root).join("scripts/portfolio-quality-rules.json"))
            .await
            .map_err(|_| {
                ApiError(
                    StatusCode::SERVICE_UNAVAILABLE,
                    "The quality rules runtime is unavailable.".into(),
                )
            })?;
    serde_json::from_slice(&bytes)
        .map_err(|_| crate::invalid("The packaged rules catalog is invalid."))
}

pub fn validate_rules(value: &Value, builtin: &Value) -> ApiResult<()> {
    let fail = || {
        crate::invalid("Import the complete supported rules catalog. Rule IDs and execution modes must match the installed engine; catalog edits cannot disable checks. Use date order, currency policy and reviewed corrections to control normalization.")
    };
    let rules = value["Rules"].as_array().ok_or_else(fail)?;
    let expected = builtin["Rules"].as_array().ok_or_else(fail)?;
    if value["SchemaVersion"] != "1.0" || rules.len() != expected.len() {
        return Err(fail());
    }
    let mut seen = std::collections::BTreeSet::new();
    for rule in rules {
        if [
            "Id",
            "Name",
            "Issue",
            "Mode",
            "Resolution",
            "EvidenceRequired",
        ]
        .iter()
        .any(|k| {
            !rule[*k]
                .as_str()
                .is_some_and(|s| !s.trim().is_empty() && s.len() <= 16000)
        }) || !seen.insert(rule["Id"].as_str().unwrap_or_default())
            || !expected
                .iter()
                .any(|r| r["Id"] == rule["Id"] && r["Mode"] == rule["Mode"])
        {
            return Err(fail());
        }
    }
    Ok(())
}

pub(crate) fn validate(settings: &Value, builtin: &Value) -> ApiResult<()> {
    let object = settings
        .as_object()
        .ok_or_else(|| crate::invalid("Settings must be a JSON object."))?;
    let allowed = [
        "workbook",
        "sheet",
        "date_order",
        "skip_blocked_rows",
        "group_contracts",
        "overrides",
        "overrides_name",
        "currency_policy",
        "currency_policy_name",
        "rules",
        "rules_name",
        "input_schema",
        "input_schema_name",
    ];
    if object.keys().any(|k| !allowed.contains(&k.as_str())) || settings.to_string().len() > 512000
    {
        return Err(crate::invalid(
            "Unsupported settings fields or settings exceed 500 KB.",
        ));
    }
    if !settings["sheet"]
        .as_str()
        .is_some_and(|s| !s.trim().is_empty() && s.len() <= 100)
        || !settings["group_contracts"].is_boolean()
        || !settings["skip_blocked_rows"].is_boolean()
        || (!settings["date_order"].is_null()
            && ![json!("MDY"), json!("DMY")].contains(&settings["date_order"]))
    {
        return Err(crate::invalid(
            "Choose a worksheet, date order and import options.",
        ));
    }
    if !settings["workbook"].is_null() {
        let workbook = settings["workbook"]
            .as_object()
            .ok_or_else(|| crate::invalid("Invalid saved workbook."))?;
        if workbook.keys().any(|k| {
            ![
                "drive_id",
                "item_id",
                "name",
                "web_url",
                "etag",
                "modified_at",
            ]
            .contains(&k.as_str())
        }) || ["drive_id", "item_id", "name", "etag", "web_url"]
            .iter()
            .any(|k| {
                !settings["workbook"][*k]
                    .as_str()
                    .is_some_and(|s| !s.is_empty() && s.len() <= 4096)
            })
        {
            return Err(crate::invalid("Save the selected SharePoint workbook identifiers and location; credentials are not accepted."));
        }
        let url = reqwest::Url::parse(settings["workbook"]["web_url"].as_str().unwrap())
            .map_err(|_| crate::invalid("Invalid SharePoint workbook URL."))?;
        if url.scheme() != "https"
            || !url
                .host_str()
                .is_some_and(|h| h.ends_with(".sharepoint.com"))
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(crate::invalid("Use an HTTPS SharePoint workbook location."));
        }
    }
    for key in [
        "rules_name",
        "overrides_name",
        "currency_policy_name",
        "input_schema_name",
    ] {
        if !(settings[key].is_null() || settings[key].as_str().is_some_and(|v| v.len() <= 256)) {
            return Err(crate::invalid("Invalid configuration filename."));
        }
    }
    crate::portfolio_intake::validate_overrides(
        settings.get("overrides").filter(|v| !v.is_null()),
    )?;
    if !settings["currency_policy"].is_null() && !settings["currency_policy"].is_object() {
        return Err(crate::invalid("Currency policy must be JSON. Its workbook hash and currencies are checked during assessment."));
    }
    if !settings["rules"].is_null() {
        validate_rules(&settings["rules"], builtin)?;
    }
    Ok(())
}

pub(crate) async fn read(app: &App) -> ApiResult<Value> {
    let row=sqlx::query(&crate::tenants::sql("SELECT version,input_config,actor,updated_at FROM platform_ingestion_setups WHERE workspace='DSUS' AND source_id='sam'"))
        .fetch_optional(&app.pool).await?;
    let builtin = builtin_rules().await?;
    let mut settings=row.as_ref().map(|r|r.get::<Value,_>("input_config")).filter(|v|v.get("sheet").is_some())
        .unwrap_or(json!({"workbook":null,"sheet":"Inventory","date_order":null,"skip_blocked_rows":false,"group_contracts":true,"overrides":null,"currency_policy":null,"rules":null}));
    let mut recovered = false;
    if row
        .as_ref()
        .is_none_or(|r| r.get::<Value, _>("input_config").get("sheet").is_none())
    {
        if let Some(previous)=sqlx::query(&crate::tenants::sql("SELECT workbook,options FROM platform_portfolio_assessments ORDER BY created_at DESC LIMIT 1")).fetch_optional(&app.pool).await? {
            let workbook:Value=previous.get("workbook");
            let options:Value=previous.get("options");
            settings["workbook"]=Value::Object(["drive_id","item_id","name","web_url","etag","modified_at"].iter().map(|k|(k.to_string(),workbook[*k].clone())).collect());
            for key in ["sheet","date_order","skip_blocked_rows","group_contracts","overrides","currency_policy","rules","input_schema"] {if let Some(value)=options.get(key){settings[key]=value.clone();}}
            recovered=true;
        }
    }
    let active = if settings["rules"].is_null() {
        builtin
    } else {
        settings["rules"].clone()
    };
    let builtin_schema = crate::portfolio_schema::builtin().await?;
    let active_schema = settings
        .get("input_schema")
        .filter(|v| !v.is_null())
        .cloned()
        .unwrap_or_else(|| builtin_schema.clone());
    let digest = format!("{:x}", Sha256::digest(active.to_string().as_bytes()));
    Ok(
        json!({"version":row.as_ref().map(|r|r.get::<i64,_>("version")).unwrap_or(0),"settings":settings,"active_rules":active,"active_schema":active_schema,"builtin_schema":builtin_schema,"rules_hash":digest,"recovered_from_assessment":recovered,"updated_by":row.as_ref().map(|r|r.get::<String,_>("actor")),"updated_at":row.as_ref().map(|r|r.get::<chrono::DateTime<chrono::Utc>,_>("updated_at"))}),
    )
}

pub async fn get(State(app): State<App>, headers: HeaderMap) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "collection.read").await?;
    if crate::identity(&app, &headers)?.role != "admin" || crate::tenants::current().is_some() {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Portfolio settings require a platform administrator.".into(),
        ));
    }
    Ok(Json(read(&app).await?))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    version: i64,
    settings: Value,
}
pub async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Json(input): Json<Save>,
) -> ApiResult<Json<Value>> {
    let actor = crate::ingestion_setup::admin(&app, &headers)?;
    validate(&input.settings, &builtin_rules().await?)?;
    if let Some(schema) = input.settings.get("input_schema").filter(|v| !v.is_null()) {
        crate::portfolio_schema::check(
            schema,
            None,
            input.settings["sheet"].as_str().unwrap_or("Inventory"),
        )
        .await?;
    }
    let mut tx = app.pool.begin().await?;
    let before=sqlx::query(&crate::tenants::sql("SELECT version,input_config FROM platform_ingestion_setups WHERE workspace='DSUS' AND source_id='sam' FOR UPDATE")).fetch_optional(&mut *tx).await?;
    let version = before
        .as_ref()
        .map(|r| r.get::<i64, _>("version"))
        .unwrap_or(0);
    if version != input.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Portfolio settings changed. Reload saved settings before saving.".into(),
        ));
    }
    let changed = if before.is_some() {
        sqlx::query(&crate::tenants::sql("UPDATE platform_ingestion_setups SET input_config=$1,version=version+1,actor=$2,updated_at=now() WHERE workspace='DSUS' AND source_id='sam' AND version=$3")).bind(&input.settings).bind(&actor.name).bind(version).execute(&mut *tx).await?
    } else {
        sqlx::query(&crate::tenants::sql("INSERT INTO platform_ingestion_setups(workspace,source_id,mode,actor,input_config) VALUES('DSUS','sam','static',$1,$2) ON CONFLICT DO NOTHING")).bind(&actor.name).bind(&input.settings).execute(&mut *tx).await?
    };
    if changed.rows_affected() != 1 {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Portfolio settings changed. Reload saved settings.".into(),
        ));
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('source-setup','sam',$1,'Save portfolio input settings',$2,$3)"))
        .bind(&actor.name).bind(before.map(|r|r.get::<Value,_>("input_config"))).bind(&input.settings).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(read(&app).await?))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn catalog() -> Value {
        json!({"SchemaVersion":"1.0","Rules":[{"Id":"DATE","Name":"Date","Issue":"Invalid date","Mode":"Automatic","Resolution":"Normalize","EvidenceRequired":"Original value"}]})
    }
    fn settings() -> Value {
        json!({"sheet":"Inventory","date_order":"MDY","skip_blocked_rows":false,"group_contracts":true,
            "workbook":{"drive_id":"drive","item_id":"item","name":"Tracker.xlsx","etag":"v1","web_url":"https://example.sharepoint.com/sites/team/Tracker.xlsx"}})
    }
    #[test]
    fn catalog_guidance_can_change_but_checks_cannot_be_removed_or_reclassified() {
        let original = catalog();
        let mut edited = original.clone();
        edited["Rules"][0]["Resolution"] = json!("Reviewed normalization guidance");
        assert!(validate_rules(&edited, &original).is_ok());
        edited["Rules"][0]["Mode"] = json!("Preserve");
        assert!(validate_rules(&edited, &original).is_err());
        edited["Rules"] = json!([]);
        assert!(validate_rules(&edited, &original).is_err());
    }
    #[test]
    fn settings_accept_workbook_and_policy_but_reject_credentials_and_invalid_locations() {
        assert!(validate(&settings(), &catalog()).is_ok());
        for url in [
            "http://example.sharepoint.com/file",
            "https://example.sharepoint.com.evil.test/file",
            "https://user:pass@example.sharepoint.com/file",
        ] {
            let mut value = settings();
            value["workbook"]["web_url"] = json!(url);
            assert!(validate(&value, &catalog()).is_err());
        }
        let mut value = settings();
        value["workbook"]["access_token"] = json!("not-a-real-token");
        assert!(validate(&value, &catalog()).is_err());
        let mut value = settings();
        value["access_token"] = json!("not-a-real-token");
        assert!(validate(&value, &catalog()).is_err());
        let mut value = settings();
        value["date_order"] = json!("guess");
        assert!(validate(&value, &catalog()).is_err());
    }
}
