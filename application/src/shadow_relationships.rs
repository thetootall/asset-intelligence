//! Reviewed relationships are governance overlays, never mutations of source facts.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::{HeaderMap, StatusCode},
    routing::get,
    Json, Router,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgConnection;
use std::collections::BTreeSet;

pub(crate) async fn generation(c: &mut PgConnection) -> Result<String, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT md5(coalesce(jsonb_agg(jsonb_build_array(app_id,version) ORDER BY app_id)::text,'')) FROM platform_shadow_relationships WHERE workspace=$1"))
        .bind(crate::tenants::workspace_key("DSUS")).fetch_one(c).await
}
pub(crate) async fn load(c: &mut PgConnection) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(l) FROM platform_shadow_relationships l WHERE workspace=$1 ORDER BY app_id"))
        .bind(crate::tenants::workspace_key("DSUS")).fetch_all(c).await
}
async fn tenant(c: &mut PgConnection) -> Result<String, sqlx::Error> {
    Ok(sqlx::query_scalar::<_,Option<String>>(&crate::tenants::sql("SELECT coalesce(metadata->>'tenant_id',metadata->>'TenantCode') FROM source_documents WHERE id='users' AND metadata->>'collection_status'='Complete'"))
        .fetch_optional(c).await?.flatten().unwrap_or_default())
}
async fn choices(
    c: &mut PgConnection,
    tenant: &str,
    assets: Vec<String>,
    apps: Vec<String>,
) -> ApiResult<Value> {
    let mut response = json!({"assets":[],"applications":[],"remote":true});
    for (key, kind, ids) in [
        ("assets", "asset", assets),
        ("applications", "application", apps),
    ] {
        if ids.is_empty() {
            continue;
        }
        let scope = if kind == "asset" {
            vec![tenant.to_owned(), crate::tenants::workspace_key("DSUS")]
        } else {
            vec![tenant.to_owned()]
        };
        let result = crate::catalog_choices::read(
            c,
            &crate::catalog_choices::Query {
                kind: Some(kind.into()),
                ids: Some(json!(ids).to_string()),
                tenants: Some(scope),
                limit: Some(200),
                ..Default::default()
            },
        )
        .await?;
        response[key] = result["records"].clone();
    }
    Ok(response)
}
fn array<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v[key].as_array().map(Vec::as_slice).unwrap_or_default()
}
fn resolve(ids: &[Value], rows: &[Value], id_key: &str, name_key: &str) -> Vec<Value> {
    ids.iter().map(|id| {
        let record=rows.iter().find(|r| r[id_key]==*id);
        json!({"id":id,"name":record.map(|r|r[name_key].clone()).unwrap_or_else(||id.clone()),"app_id":record.map(|r|r["AppId"].clone()),"basis":"Reviewed link","missing":record.is_none()})
    }).collect()
}
/// Keep the computed candidates separate so a saved review can be compared/reset.
pub(crate) fn apply(report: &mut Value, links: &[Value], enterprise: &[Value], assets: &[Value]) {
    let asset_choices:Vec<Value>=assets.iter().map(|a|json!({"id":a["id"],"name":crate::portfolio::effective(&a["source"],&a["management"],"name")})).collect();
    for app in report["apps"].as_array_mut().into_iter().flatten() {
        let Some(link) = links.iter().find(|l| l["app_id"] == app["id"]) else {
            continue;
        };
        app["relationships"] = link.clone();
        if link["mode"] != "Reviewed" {
            continue;
        }
        app["automatic_entra_applications"] = app["entra_applications"].clone();
        app["automatic_portfolio_applications"] = app["portfolio_applications"].clone();
        app["entra_applications"] = json!(resolve(
            array(link, "service_principal_ids"),
            enterprise,
            "ServicePrincipalId",
            "DisplayName"
        ));
        app["portfolio_applications"] = json!(resolve(
            array(link, "asset_ids"),
            &asset_choices,
            "id",
            "name"
        ));
        app["entra_match"] = json!(if array(link, "service_principal_ids").is_empty() {
            "Reviewed: no match"
        } else {
            "Reviewed"
        });
        app["inventory_category"] = json!(if !array(link, "asset_ids").is_empty() {
            "Portfolio"
        } else if !array(link, "service_principal_ids").is_empty() {
            "Catalog"
        } else {
            "Unmatched"
        });
        app["inventory_basis"]=json!("Reviewed relationships. SVR is authoritative for security approval; implemented SSO is authoritative for deployment. A saved relationship alone does not establish either.");
    }
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    app_id: Option<String>,
    asset_id: Option<String>,
    #[serde(default)]
    offset: i64,
    #[serde(default)]
    choices: bool,
    kind: Option<String>,
    q: Option<String>,
    ids: Option<String>,
    limit: Option<i64>,
}
async fn read(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Read>,
) -> ApiResult<Json<Value>> {
    for p in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, p).await?;
    }
    if !(0..=1_000_000).contains(&q.offset)
        || q.app_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 256)
        || q.asset_id
            .as_ref()
            .is_some_and(|id| uuid::Uuid::parse_str(id).is_err())
    {
        return Err(invalid("Invalid relationship query."));
    }
    if q.choices && q.app_id.is_none() {
        return Err(invalid(
            "Choose a Shadow AI app before loading its selected relationships.",
        ));
    }
    let permissions = crate::permissions::effective(&app, &h).await?;
    let can_write = !app.read_only
        && array(&permissions, "permissions")
            .iter()
            .any(|p| p == "portfolio.write");
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    if let Some(kind) = &q.kind {
        if !["asset", "application"].contains(&kind.as_str()) {
            return Err(invalid("Choose an asset or application."));
        }
        let tenant = tenant(&mut tx).await?;
        let scope = if kind == "asset" {
            vec![tenant, crate::tenants::workspace_key("DSUS")]
        } else {
            vec![tenant]
        };
        let response = crate::catalog_choices::read(
            &mut tx,
            &crate::catalog_choices::Query {
                kind: q.kind,
                tenants: Some(scope),
                q: q.q,
                ids: q.ids,
                limit: q.limit,
                offset: Some(q.offset),
                ..Default::default()
            },
        )
        .await?;
        tx.commit().await?;
        return Ok(Json(response));
    }
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(l) FROM platform_shadow_relationships l WHERE workspace=$1 AND ($2::text IS NULL OR app_id=$2) AND ($3::text IS NULL OR (mode='Reviewed' AND asset_ids ? $3)) ORDER BY app_id LIMIT 101 OFFSET $4"))
        .bind(crate::tenants::workspace_key("DSUS")).bind(&q.app_id).bind(&q.asset_id).bind(q.offset).fetch_all(&mut *tx).await?;
    let history: Vec<Value> = if let Some(id) = &q.app_id {
        sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(a) FROM audit a WHERE entity_type='shadow_relationships' AND entity_id=$1 ORDER BY at DESC,id DESC LIMIT 200")).bind(id).fetch_all(&mut *tx).await?
    } else {
        vec![]
    };
    let unsaved=q.app_id.as_ref().filter(|_|rows.is_empty()&&q.offset==0&&q.asset_id.is_none()).map(|id|json!({"app_id":id,"version":0,"mode":"Automatic","service_principal_ids":[],"asset_ids":[]}));
    let options = if q.choices {
        let tenant = tenant(&mut tx).await?;
        choices(
            &mut tx,
            &tenant,
            rows.iter()
                .flat_map(|r| array(r, "asset_ids"))
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
            rows.iter()
                .flat_map(|r| array(r, "service_principal_ids"))
                .filter_map(Value::as_str)
                .map(str::to_owned)
                .collect(),
        )
        .await?
    } else {
        Value::Null
    };
    tx.commit().await?;
    Ok(Json(
        json!({"records":rows.iter().take(100).collect::<Vec<_>>(),"next_offset":if rows.len()>100{Some(q.offset+100)}else{None},"unsaved":unsaved,"history":history,"choices":options,"can_write":can_write}),
    ))
}
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    app_id: String,
    version: i64,
    mode: String,
    service_principal_ids: Vec<String>,
    asset_ids: Vec<String>,
    reason: String,
    evidence: String,
}
fn validate(q: &Save) -> ApiResult<()> {
    if q.app_id.is_empty()
        || q.app_id.len() > 256
        || q.version < 0
        || q.version == i64::MAX
        || !["Automatic", "Reviewed"].contains(&q.mode.as_str())
        || q.reason.trim().is_empty()
        || q.reason.len() > 4000
        || q.evidence.trim().is_empty()
        || q.evidence.len() > 4000
    {
        return Err(invalid(
            "Supply an app, current version, review mode, reason and evidence.",
        ));
    }
    for ids in [&q.service_principal_ids, &q.asset_ids] {
        if ids.len() > 100
            || ids
                .iter()
                .any(|id| uuid::Uuid::parse_str(id).is_err() || id != &id.to_lowercase())
            || ids.iter().collect::<BTreeSet<_>>().len() != ids.len()
            || (q.mode == "Automatic" && !ids.is_empty())
        {
            return Err(invalid("Supply up to 100 distinct lowercase UUIDs per relationship. Automatic reset requires empty lists."));
        }
    }
    Ok(())
}
async fn save(State(app): State<App>, h: HeaderMap, Json(q): Json<Save>) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::write(&app, &h, "portfolio.write").await?;
    for p in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, p).await?;
    }
    validate(&q)?;
    let workspace = crate::tenants::workspace_key("DSUS");
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("shadow-relationships:{workspace}:{}", q.app_id))
    .execute(&mut *tx)
    .await?;
    let before: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(l) FROM platform_shadow_relationships l WHERE workspace=$1 AND app_id=$2",
    ))
    .bind(&workspace)
    .bind(&q.app_id)
    .fetch_optional(&mut *tx)
    .await?;
    if before
        .as_ref()
        .and_then(|v| v["version"].as_i64())
        .unwrap_or(0)
        != q.version
    {
        return Err(ApiError(StatusCode::CONFLICT,"Relationships changed. Refresh and review before saving; your draft has not been saved.".into()));
    }
    let tenant = tenant(&mut tx).await?;
    let accepted:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.tenant_id=$1 AND r.collection='Resources' AND d.metadata->>'collection_status'='Complete' AND d.sha256<>'' AND ((r.source_id='defender_cloud_apps' AND r.object_id='000-manifest' AND r.data->>'Source'='defender_cloud_apps' AND r.data->>'Kind'='Manifest') OR (r.source_id='shadow_ai' AND r.object_id='shadow_ai')))"))
        .bind(&tenant).fetch_one(&mut *tx).await?;
    let catalog_app = crate::defender::catalog_app(&mut tx, &tenant, &q.app_id).await?;
    if !(accepted && catalog_app.is_some() || q.mode == "Automatic" && before.is_some()) {
        return Err(invalid(
            "Choose an application from this workspace's accepted Defender catalog.",
        ));
    }
    let app_name = catalog_app
        .as_ref()
        .and_then(|a| a["name"].as_str().or_else(|| a["displayName"].as_str()))
        .map(str::to_owned)
        .or_else(|| {
            before
                .as_ref()
                .and_then(|b| b["app_name"].as_str())
                .map(str::to_owned)
        })
        .unwrap_or_else(|| q.app_id.clone());
    let options = choices(
        &mut tx,
        &tenant,
        q.asset_ids.clone(),
        q.service_principal_ids.clone(),
    )
    .await?;
    for (ids, key) in [
        (&q.service_principal_ids, "applications"),
        (&q.asset_ids, "assets"),
    ] {
        if ids
            .iter()
            .any(|id| !array(&options, key).iter().any(|r| r["id"] == *id))
        {
            return Err(invalid("Every linked record must exist in this workspace's accepted Entra catalog or asset inventory."));
        }
    }
    let after:Value=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO platform_shadow_relationships AS l(workspace,app_id,version,mode,service_principal_ids,asset_ids,reason,evidence,updated_by,app_name) VALUES($1,$2,$3,$4,$5,$6,$7,$8,$9,$10) ON CONFLICT(workspace,app_id) DO UPDATE SET app_name=EXCLUDED.app_name,version=EXCLUDED.version,mode=EXCLUDED.mode,service_principal_ids=EXCLUDED.service_principal_ids,asset_ids=EXCLUDED.asset_ids,reason=EXCLUDED.reason,evidence=EXCLUDED.evidence,updated_by=EXCLUDED.updated_by,updated_at=clock_timestamp() RETURNING to_jsonb(l)"))
        .bind(&workspace).bind(&q.app_id).bind(q.version+1).bind(&q.mode).bind(json!(q.service_principal_ids)).bind(json!(q.asset_ids)).bind(q.reason.trim()).bind(q.evidence.trim()).bind(&actor.name).bind(&app_name).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('shadow_relationships',$1,$2,'Reviewed Shadow AI relationships',$3,$4)"))
        .bind(&q.app_id).bind(&actor.name).bind(before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}
pub fn routes() -> Router<App> {
    Router::new().route("/api/shadow-ai/relationships", get(read).put(save))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_links_override_but_preserve_candidates_and_missing_records() {
        let mut report = json!({"apps":[{"id":"ai","entra_applications":[{"id":"candidate"}],"portfolio_applications":[{"id":"candidate-asset"}]}]});
        apply(
            &mut report,
            &[
                json!({"app_id":"ai","mode":"Reviewed","service_principal_ids":["gone"],"asset_ids":["asset"]}),
            ],
            &[],
            &[json!({"id":"asset","source":{"name":"Asset"},"management":{}})],
        );
        assert_eq!(report["apps"][0]["entra_applications"][0]["missing"], true);
        assert_eq!(
            report["apps"][0]["automatic_entra_applications"][0]["id"],
            "candidate"
        );
        assert_eq!(
            report["apps"][0]["portfolio_applications"][0]["name"],
            "Asset"
        );
        assert_eq!(report["apps"][0]["inventory_category"], "Portfolio");
        apply(
            &mut report,
            &[json!({"app_id":"ai","mode":"Reviewed","service_principal_ids":[],"asset_ids":[]})],
            &[],
            &[],
        );
        assert_eq!(report["apps"][0]["entra_match"], "Reviewed: no match");
    }
    #[test]
    fn reject_invalid_duplicates_and_nonempty_reset() {
        let mut q:Save=serde_json::from_value(json!({"app_id":"ai","version":0,"mode":"Reviewed","service_principal_ids":[],"asset_ids":[],"reason":"review","evidence":"ticket"})).unwrap();
        assert!(validate(&q).is_ok());
        q.asset_ids = vec!["00000000-0000-0000-0000-000000000001".into(); 2];
        assert!(validate(&q).is_err());
        q.asset_ids.pop();
        assert!(validate(&q).is_ok());
        q.mode = "Automatic".into();
        assert!(validate(&q).is_err());
        q.asset_ids.clear();
        assert!(validate(&q).is_ok());
        q.version = i64::MAX;
        assert!(validate(&q).is_err());
    }
}
