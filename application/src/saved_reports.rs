//! Shared, versioned report criteria. Saving never executes a report or changes evidence.
use crate::{invalid, permissions, ApiError, ApiResult, App};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::Row;
use uuid::Uuid;

#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Definition {
    name: String,
    kind: String,
    apps: Vec<String>,
    source: String,
    source_key: Option<Source>,
    time: String,
    from: String,
    to: String,
    outcome: String,
    compare: bool,
    attribute: String,
    value: String,
    page_size: i64,
    columns: Vec<String>,
    query: Grid,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Source {
    source: String,
    collection: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Grid {
    filters: Vec<Filter>,
    sort: String,
    direction: String,
}
#[derive(Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Filter {
    column: String,
    r#type: String,
    op: String,
    value: String,
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Save {
    definition: Definition,
    version: i64,
}

pub fn workspace() -> String {
    crate::tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into())
}
pub async fn write_access(app: &App, h: &HeaderMap) -> ApiResult<crate::User> {
    let actor = permissions::require(app, h, "insights.manage").await?;
    permissions::require(app, h, "insights.read").await?;
    if app.read_only {
        return Err(ApiError(
            StatusCode::FORBIDDEN,
            "Writes are disabled.".into(),
        ));
    }
    Ok(actor)
}
fn basic(d: &Definition) -> ApiResult<()> {
    if d.name.trim().is_empty()
        || d.name.len() > 100
        || d.name.chars().any(char::is_control)
        || serde_json::to_vec(d)
            .map_err(|_| invalid("Invalid report JSON."))?
            .len()
            > 100000
    {
        return Err(invalid(
            "Use a name of 1–100 characters and report JSON under 100,000 bytes.",
        ));
    }
    crate::insights_reports::page_size(Some(d.page_size))?;
    if !["success", "failure", "all"].contains(&d.outcome.as_str())
        || !["asc", "desc"].contains(&d.query.direction.as_str())
    {
        return Err(invalid("Unsupported outcome or sort direction."));
    }
    if !d.from.is_empty() || !d.to.is_empty() {
        crate::insights::dates(&d.from, &d.to)?;
    }
    if d.apps.len() > 2
        || d.apps.iter().any(|id| Uuid::parse_str(id).is_err())
        || (d.kind.starts_with("daily")
            && !d.apps.is_empty()
            && (d.apps.len() != 2 || d.apps[0] == d.apps[1]))
    {
        return Err(invalid(
            "Choose two different application IDs, or clear apps for a reusable report.",
        ));
    }
    if d.compare && d.kind != "daily" {
        return Err(invalid(
            "Prior-period comparison applies to daily reports only.",
        ));
    }
    Ok(())
}
async fn validate(app: &App, h: &HeaderMap, d: &mut Definition) -> ApiResult<()> {
    d.name = d.name.trim().to_owned();
    basic(d)?;
    let Json(catalog) = crate::insights::catalog(State(app.clone()), h.clone()).await?;
    let sources = catalog["sources"].as_array().unwrap();
    let mut columns = if d.kind == "source" {
        let key = d
            .source_key
            .as_ref()
            .ok_or_else(|| invalid("Choose a sourceKey from the workspace catalog."))?;
        crate::insights::require(app, h, &key.source).await?;
        let (index, source) = sources
            .iter()
            .enumerate()
            .find(|(_, s)| s["source"] == key.source && s["collection"] == key.collection)
            .ok_or_else(|| invalid("Source is unavailable in this workspace catalog."))?;
        d.source = index.to_string();
        serde_json::from_value::<Vec<String>>(source["columns"].clone())
            .map_err(|_| invalid("Invalid source schema."))?
    } else {
        permissions::require(
            app,
            h,
            if d.kind == "portfolio-ownership" {
                "portfolio.read"
            } else {
                "evidence.read"
            },
        )
        .await?;
        if d.kind == "guest-access" {
            permissions::require(app, h, "portfolio.read").await?;
        }
        if ["migration-readiness", "upn-impact"].contains(&d.kind.as_str()) && workspace() != "DSUS"
        {
            return Err(invalid("This report belongs in the DSUS workspace."));
        }
        if d.kind == "migration-readiness" {
            permissions::require(app, h, "integration.read").await?;
        }
        if d.kind == "daily" {
            [
                "date",
                "application",
                "coverage",
                "unique_logins",
                "unique_users",
                "failed_logins",
            ]
            .map(String::from)
            .to_vec()
        } else {
            crate::insights_reports::definition(&d.kind)?.1
        }
    };
    if d.kind == "user-authority" {
        if let Some(s) = sources
            .iter()
            .find(|s| s["source"] == "users" && s["collection"] == "Users")
        {
            columns.extend(
                serde_json::from_value::<Vec<String>>(s["columns"].clone())
                    .map_err(|_| invalid("Invalid user schema."))?,
            );
        }
    }
    if d.compare {
        columns.extend(["comparison_date", "previous_users", "user_change"].map(String::from));
    }
    if d.kind == "source" && !d.time.is_empty() && !columns.contains(&d.time) {
        return Err(invalid("Unknown time column."));
    }
    if d.kind.starts_with("daily")
        && d.apps.iter().any(|id| {
            !catalog["applications"]
                .as_array()
                .unwrap()
                .iter()
                .any(|a| a["id"] == *id)
        })
    {
        return Err(invalid(
            "Choose application IDs from the current workspace catalog.",
        ));
    }
    if d.kind == "attribute" {
        let path: Value =
            serde_json::from_str(&d.attribute).map_err(|_| invalid("Invalid attribute path."))?;
        let a = catalog["attributes"]
            .as_array()
            .unwrap()
            .iter()
            .find(|a| a["path"] == path)
            .ok_or_else(|| invalid("Choose a collected custom attribute."))?;
        if !d.value.is_empty()
            && !a["values"].as_array().unwrap().iter().any(|v| {
                v.as_str()
                    .map(str::to_owned)
                    .unwrap_or_else(|| v.to_string())
                    == d.value
            })
        {
            return Err(invalid("Choose a collected attribute value."));
        }
    }
    crate::insights_reports::selected_columns(
        &columns,
        Some(&serde_json::to_string(&d.columns).unwrap()),
    )?;
    let filters =
        crate::table_query::parse(Some(&serde_json::to_string(&d.query.filters).unwrap()))?;
    crate::table_query::columns(
        &filters,
        Some(&d.query.sort),
        &columns.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    Ok(())
}
pub async fn list(State(app): State<App>, h: HeaderMap) -> ApiResult<Json<Value>> {
    permissions::require(&app, &h, "insights.read").await?;
    let scope = workspace();
    let access = permissions::effective(&app, &h).await?;
    let can_manage = !app.read_only
        && access["permissions"]
            .as_array()
            .unwrap()
            .iter()
            .any(|p| p == "insights.manage");
    let rows=sqlx::query(&crate::tenants::sql("SELECT id,definition,version,updated_by,updated_at FROM platform_insights_reports WHERE workspace=$1 ORDER BY lower(definition->>'name'),id"))
        .bind(&scope).fetch_all(&app.pool).await?;
    let reports:Vec<Value>=rows.iter().map(|r|json!({"id":r.get::<Uuid,_>("id"),"definition":r.get::<Value,_>("definition"),"version":r.get::<i64,_>("version"),"updated_by":r.get::<String,_>("updated_by"),"updated_at":r.get::<chrono::DateTime<chrono::Utc>,_>("updated_at")})).collect();
    Ok(Json(
        json!({"reports":reports,"workspace":scope,"can_manage":can_manage}),
    ))
}
pub async fn create(
    State(app): State<App>,
    h: HeaderMap,
    Json(body): Json<Save>,
) -> ApiResult<Json<Value>> {
    crate::verify_request(&app, &h)?;
    save(app, h, None, body).await
}
pub async fn update(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<Uuid>,
    Json(body): Json<Save>,
) -> ApiResult<Json<Value>> {
    crate::verify_request(&app, &h)?;
    save(app, h, Some(id), body).await
}
// MCP calls this only after bearer authentication; browser handlers also require CSRF verification.
pub async fn save(
    app: App,
    h: HeaderMap,
    id: Option<Uuid>,
    mut body: Save,
) -> ApiResult<Json<Value>> {
    let actor = write_access(&app, &h).await?;
    validate(&app, &h, &mut body.definition).await?;
    if (id.is_none() && body.version != 0) || (id.is_some() && body.version < 1) {
        return Err(invalid(
            "Use version zero for creation or the current saved version for an update.",
        ));
    }
    let scope = workspace();
    let new = id.is_none();
    let id = id.unwrap_or_else(Uuid::new_v4);
    let definition =
        serde_json::to_value(body.definition).map_err(|_| invalid("Invalid report JSON."))?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended('insights-reports:'||$1,0))",
    ))
    .bind(&scope)
    .execute(&mut *tx)
    .await?;
    let before=sqlx::query(&crate::tenants::sql("SELECT definition,version FROM platform_insights_reports WHERE workspace=$1 AND id=$2 FOR UPDATE")).bind(&scope).bind(id).fetch_optional(&mut *tx).await?;
    if !new && before.is_none() {
        return Err(ApiError(
            StatusCode::NOT_FOUND,
            "Report was not found in this workspace.".into(),
        ));
    }
    if before
        .as_ref()
        .is_some_and(|r| r.get::<i64, _>("version") != body.version)
    {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Report changed in another session. Reload before updating or save a new copy.".into(),
        ));
    }
    let duplicate:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM platform_insights_reports WHERE workspace=$1 AND lower(definition->>'name')=lower($2) AND id<>$3)"))
        .bind(&scope).bind(definition["name"].as_str().unwrap()).bind(id).fetch_one(&mut *tx).await?;
    if duplicate {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "A saved report with this name already exists. Choose another name.".into(),
        ));
    }
    if new {
        let count: i64 = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT count(*) FROM platform_insights_reports WHERE workspace=$1",
        ))
        .bind(&scope)
        .fetch_one(&mut *tx)
        .await?;
        if count >= 500 {
            return Err(invalid(
                "This workspace has 500 saved reports. Update an existing report.",
            ));
        }
        sqlx::query(&crate::tenants::sql("INSERT INTO platform_insights_reports(id,workspace,definition,updated_by) VALUES($1,$2,$3,$4)"))
            .bind(id).bind(&scope).bind(&definition).bind(&actor.name).execute(&mut *tx).await?;
    } else {
        sqlx::query(&crate::tenants::sql("UPDATE platform_insights_reports SET definition=$3,version=version+1,updated_by=$4,updated_at=now() WHERE workspace=$1 AND id=$2"))
            .bind(&scope).bind(id).bind(&definition).bind(&actor.name).execute(&mut *tx).await?;
    }
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('insights_report',$1,$2,'Save report definition',$3,$4)"))
        .bind(id.to_string()).bind(&actor.name).bind(before.map(|r|r.get::<Value,_>("definition"))).bind(&definition).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"id":id,"definition":definition,"version":body.version+1,"updated_by":actor.name}),
    ))
}
