//! Reviewed workspace-local links; collected Defender/SVR evidence remains immutable.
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

pub(crate) async fn load(connection: &mut PgConnection) -> Result<Vec<Value>, sqlx::Error> {
    sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(l) FROM platform_shadow_svr_links l WHERE workspace=$1 ORDER BY app_id",
    ))
    .bind(crate::tenants::workspace_key("DSUS"))
    .fetch_all(connection)
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Read {
    app_id: Option<String>,
    #[serde(default)]
    offset: i64,
}
async fn read(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Read>,
) -> ApiResult<Json<Value>> {
    for permission in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, permission).await?;
    }
    if !(0..=1_000_000).contains(&q.offset)
        || q.app_id
            .as_ref()
            .is_some_and(|id| id.is_empty() || id.len() > 256)
    {
        return Err(invalid("Invalid link query."));
    }
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(l) FROM platform_shadow_svr_links l WHERE workspace=$1 AND ($2::text IS NULL OR app_id=$2) ORDER BY app_id LIMIT 101 OFFSET $3"))
        .bind(crate::tenants::workspace_key("DSUS")).bind(&q.app_id).bind(q.offset).fetch_all(&app.pool).await?;
    let default = if rows.is_empty() && q.offset == 0 {
        q.app_id
            .as_ref()
            .map(|id| json!({"app_id":id,"version":0,"mode":"Automatic","svr_keys":[]}))
    } else {
        None
    };
    let history: Vec<Value> = if let Some(id) = &q.app_id {
        sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(a) FROM audit a WHERE entity_type='shadow_svr_links' AND entity_id=$1 ORDER BY at DESC,id DESC LIMIT 200"))
            .bind(id).fetch_all(&app.pool).await?
    } else {
        vec![]
    };
    Ok(Json(
        json!({"records":rows.iter().take(100).collect::<Vec<_>>(),"next_offset":if rows.len()>100 {Some(q.offset+100)}else{None},"unsaved":default,"history":history}),
    ))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Save {
    app_id: String,
    version: i64,
    mode: String,
    svr_keys: Vec<String>,
    reason: String,
    evidence: String,
}
fn validate(q: &Save) -> ApiResult<()> {
    if q.app_id.is_empty()
        || q.app_id.len() > 256
        || q.version < 0
        || q.version == i64::MAX
        || !["Reviewed", "Automatic"].contains(&q.mode.as_str())
        || q.svr_keys.len() > 100
        || q.svr_keys
            .iter()
            .any(|k| k.trim() != k || k.is_empty() || k.len() > 256)
        || q.svr_keys.iter().collect::<BTreeSet<_>>().len() != q.svr_keys.len()
        || (q.mode == "Automatic" && !q.svr_keys.is_empty())
        || q.reason.trim().is_empty()
        || q.reason.len() > 4000
        || q.evidence.trim().is_empty()
        || q.evidence.len() > 4000
    {
        return Err(invalid("Supply the current version, a reason and evidence, and up to 100 distinct SVR keys. Automatic mode requires an empty key list."));
    }
    Ok(())
}
async fn save(State(app): State<App>, h: HeaderMap, Json(q): Json<Save>) -> ApiResult<Json<Value>> {
    let actor = crate::permissions::write(&app, &h, "portfolio.write").await?;
    for permission in ["portfolio.read", "evidence.read"] {
        crate::permissions::require(&app, &h, permission).await?;
    }
    validate(&q)?;
    let workspace = crate::tenants::workspace_key("DSUS");
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(format!("shadow-svr:{workspace}:{}", q.app_id))
    .execute(&mut *tx)
    .await?;
    let before: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(l) FROM platform_shadow_svr_links l WHERE workspace=$1 AND app_id=$2",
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
        return Err(ApiError(
            StatusCode::CONFLICT,
            "These links changed. Refresh and review them before saving.".into(),
        ));
    }
    let tenant:Option<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT COALESCE(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id='users' AND metadata->>'collection_status'='Complete'"))
        .fetch_optional(&mut *tx).await?.flatten();
    let tenant = tenant.unwrap_or_default();
    let accepted:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.tenant_id=$1 AND r.collection='Resources' AND d.metadata->>'collection_status'='Complete' AND d.sha256<>'' AND ((r.source_id='defender_cloud_apps' AND r.object_id='000-manifest' AND r.data->>'Source'='defender_cloud_apps' AND r.data->>'Kind'='Manifest') OR (r.source_id='shadow_ai' AND r.object_id='shadow_ai')))"))
        .bind(&tenant).fetch_one(&mut *tx).await?;
    let known = accepted
        && crate::defender::catalog_app(&mut tx, &tenant, &q.app_id)
            .await?
            .is_some();
    // A reset can retire an old review after an app disappears from discovery.
    if !(known || q.mode == "Automatic" && before.is_some()) {
        return Err(invalid(
            "Choose an application from this workspace's accepted Defender catalog.",
        ));
    }
    if !q.svr_keys.is_empty() {
        let keys:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT r.data->>'SvrRequestKey' FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='svr' AND r.collection='Records' AND r.tenant_id IN ($1,$2,'') AND d.sha256<>'' AND d.metadata->>'collection_status' IS DISTINCT FROM 'Pending' AND r.data->>'SvrRequestKey'=ANY($3)"))
            .bind(&tenant).bind(&workspace).bind(&q.svr_keys).fetch_all(&mut *tx).await?;
        if keys.len() != q.svr_keys.len() {
            return Err(invalid(
                "Every SVR key must exist in this workspace's accepted SVR evidence.",
            ));
        }
    }
    let after:Value=sqlx::query_scalar(&crate::tenants::sql("INSERT INTO platform_shadow_svr_links AS l(workspace,app_id,version,mode,svr_keys,reason,evidence,updated_by) VALUES($1,$2,$3,$4,$5,$6,$7,$8) ON CONFLICT(workspace,app_id) DO UPDATE SET version=EXCLUDED.version,mode=EXCLUDED.mode,svr_keys=EXCLUDED.svr_keys,reason=EXCLUDED.reason,evidence=EXCLUDED.evidence,updated_by=EXCLUDED.updated_by,updated_at=clock_timestamp() RETURNING to_jsonb(l)"))
        .bind(&workspace).bind(&q.app_id).bind(q.version+1).bind(&q.mode).bind(json!(q.svr_keys)).bind(q.reason.trim()).bind(q.evidence.trim()).bind(&actor.name).fetch_one(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('shadow_svr_links',$1,$2,'Reviewed SVR links',$3,$4)"))
        .bind(&q.app_id).bind(&actor.name).bind(before).bind(&after).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(after))
}

pub fn routes() -> Router<App> {
    Router::new().route("/api/shadow-ai/links", get(read).put(save))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn explicit_review_and_reset_shapes() {
        let mut q:Save=serde_json::from_value(json!({"app_id":"app","version":0,"mode":"Reviewed","svr_keys":[],"reason":"Reviewed","evidence":"ticket"})).unwrap();
        assert!(validate(&q).is_ok());
        q.svr_keys = vec!["SVR-1".into(), "SVR-1".into()];
        assert!(validate(&q).is_err());
        q.svr_keys.pop();
        q.mode = "Automatic".into();
        assert!(validate(&q).is_err());
        q.svr_keys.clear();
        assert!(validate(&q).is_ok());
        q.reason.clear();
        assert!(validate(&q).is_err());
    }
}
