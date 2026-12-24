//! Select Portfolio identities from compact current fields before enrichment.
use crate::{invalid, ApiError, ApiResult, App};
use axum::{
    extract::{Path, Query, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, Row};

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct GridQuery {
    pub view: Option<String>,
    pub search: Option<String>,
    pub business_unit: Option<String>,
    pub lifecycle: Option<String>,
    pub relationship: Option<String>,
    pub owner: Option<String>,
    pub tenant: Option<String>,
    pub review_status: Option<String>,
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
    pub source_offset: Option<i64>,
}
fn bind<'a>(
    query: sqlx::query::Query<'a, sqlx::Postgres, sqlx::postgres::PgArguments>,
    q: &GridQuery,
) -> sqlx::query::Query<'a, sqlx::Postgres, sqlx::postgres::PgArguments> {
    query
        .bind(q.search.clone().unwrap_or_default())
        .bind(q.business_unit.clone().unwrap_or_default())
        .bind(q.lifecycle.clone().unwrap_or_default())
        .bind(q.relationship.clone().unwrap_or_default())
        .bind(q.owner.clone().unwrap_or_default())
        .bind(q.tenant.clone().unwrap_or_default())
        .bind(q.view.clone().unwrap_or_else(|| "portfolio".into()))
        .bind(crate::tenants::workspace_key("DSUS"))
        .bind(q.review_status.clone().unwrap_or_else(|| "open".into()))
        .bind(
            serde_json::from_str::<Value>(q.filters.as_deref().unwrap_or("[]"))
                .unwrap_or(json!([])),
        )
        .bind(q.sort.clone().unwrap_or_else(|| {
            if q.view.as_deref() == Some("reviews") {
                "title"
            } else if q.view.as_deref() == Some("renewals") {
                "renewal"
            } else {
                "name"
            }
            .into()
        }))
}
const ASSETS:&str="SELECT a.*,(SELECT id FROM snapshots WHERE kind='SAM' AND metadata->>'tenant'=a.source->>'tenant' ORDER BY imported_at DESC,id DESC LIMIT 1) AS latest_snapshot_id FROM assets a";
pub async fn enrich(c: &mut PgConnection, ids: &[String]) -> ApiResult<Vec<Value>> {
    let rows = sqlx::query(&crate::tenants::sql(&format!(
        "{ASSETS} WHERE a.id=ANY($1) ORDER BY array_position($1,a.id)"
    )))
    .bind(ids)
    .fetch_all(&mut *c)
    .await?;
    let mut assets: Vec<_> = rows.iter().map(crate::asset_json).collect();
    let mut catalogs = Vec::new();
    let mut inferred = Vec::new();
    let mut app_ids = std::collections::BTreeSet::new();
    for a in &assets {
        let catalog =
            crate::portfolio::Catalog::references(c, &a["source"], &a["management"]).await?;
        let m = catalog.inferred_management(&a["source"], &a["management"]);
        for v in [&m, &a["source"]] {
            for id in crate::collection_contract::array(v, "service_principal_ids")
                .iter()
                .filter_map(Value::as_str)
            {
                app_ids.insert(id.to_owned());
            }
        }
        catalogs.push(catalog);
        inferred.push(m);
    }
    let current =
        crate::technical::Current::load_for_portfolio(c, &app_ids.into_iter().collect::<Vec<_>>())
            .await?;
    for ((a, catalog), m) in assets.iter_mut().zip(catalogs).zip(inferred) {
        a["owners"] = catalog.owners(&a["source"], &a["management"]);
        a["technical_evidence"] = current.project(&a["source"], &m);
        // Stable identity URLs survive renamed or duplicate application names.
        a["path"] = json!(format!("/portfolio/{}", a["id"].as_str().unwrap_or("")));
    }
    Ok(assets)
}
pub async fn bootstrap(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<GridQuery>,
) -> ApiResult<Json<Value>> {
    let user = crate::permissions::identity(&app, &h)?;
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "name",
            "lifecycle",
            "owner",
            "mapping",
            "cost",
            "renewal",
            "notice",
            "review",
            "completeness",
            "missing",
            "warnings",
            "title",
            "severity",
            "status",
            "assignee",
            "due",
        ],
    )?;
    let limit = q.limit.unwrap_or(50);
    let offset = q.offset.unwrap_or(0);
    let source_offset = q.source_offset.unwrap_or(0);
    if !(1..=200).contains(&limit)
        || !(0..=1_000_000).contains(&offset)
        || !(0..=1_000_000).contains(&source_offset)
        || q.search.as_ref().is_some_and(|s| s.len() > 1000)
        || !matches!(
            q.view.as_deref().unwrap_or("portfolio"),
            "portfolio" | "reviews" | "renewals" | "quality" | "approvals"
        )
        || !matches!(
            q.relationship.as_deref().unwrap_or(""),
            "" | "owner" | "unmapped" | "connected"
        )
    {
        return Err(invalid("Invalid Portfolio page or filter."));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout='10s'"))
        .execute(&mut *tx)
        .await?;
    let grid = include_str!("portfolio_grid.sql");
    let predicate = crate::table_query::predicate("fields", "$10");
    let order = crate::table_query::order("fields", "$11", q.direction.as_deref());
    let sql=format!("{grid} SELECT id,asset_id,count(*) OVER() total FROM grid WHERE {predicate} ORDER BY {order},id LIMIT $12 OFFSET $13");
    let keys = bind(sqlx::query(&crate::tenants::sql(&sql)), &q)
        .bind(limit)
        .bind(offset)
        .fetch_all(&mut *tx)
        .await?;
    let total = if let Some(row) = keys.first() {
        row.get::<i64, _>("total")
    } else {
        let sql = format!(
            "{grid} SELECT count(*) total FROM grid WHERE {predicate} AND $11::text IS NOT NULL"
        );
        bind(sqlx::query(&crate::tenants::sql(&sql)), &q)
            .fetch_one(&mut *tx)
            .await?
            .get("total")
    };
    let ids: Vec<String> = keys
        .iter()
        .map(|r| r.get("asset_id"))
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect();
    let mut assets = enrich(&mut tx, &ids).await?;
    // Preserve the requested identity ordering, not enrichment's alphabetical order.
    if q.view.as_deref() != Some("reviews") {
        let order: Vec<String> = keys.iter().map(|r| r.get("id")).collect();
        assets.sort_by_key(|a| {
            order
                .iter()
                .position(|id| Some(id.as_str()) == a["id"].as_str())
        });
    }
    let findings = if q.view.as_deref() == Some("reviews") {
        let ids: Vec<String> = keys.iter().map(|r| r.get("id")).collect();
        sqlx::query(&crate::tenants::sql(
            "SELECT * FROM findings WHERE id=ANY($1) ORDER BY array_position($1,id)",
        ))
        .bind(ids)
        .fetch_all(&mut *tx)
        .await?
        .iter()
        .map(crate::finding_json)
        .collect::<Vec<_>>()
    } else {
        vec![]
    };
    let sql = format!(
        r#"{grid}, chosen AS (SELECT a.* FROM selected_assets a WHERE $7='reviews' OR a.asset_id IN (SELECT asset_id FROM grid WHERE {predicate}))
 SELECT jsonb_build_object('count',count(*),'attested',count(*) FILTER(WHERE fields->>'attestation'='Accepted'),
 'active',count(*) FILTER(WHERE fields->>'lifecycle'='Active'),'unknown',count(*) FILTER(WHERE fields->>'lifecycle'='Unknown'),
 'renewals',count(*) FILTER(WHERE fields->>'renewal'>=to_char(current_date,'YYYY-MM-DD') AND fields->>'renewal'<=to_char(current_date+90,'YYYY-MM-DD') AND fields->>'lifecycle'<>'Retired'),
 'missing_dates',count(*) FILTER(WHERE coalesce(fields->>'renewal','')=''),'missing',count(*) FILTER(WHERE (fields->>'missing')::int>0),'warnings',count(*) FILTER(WHERE (fields->>'warnings')::int>0),
 'unmapped',count(*) FILTER(WHERE fields->>'mapping' NOT IN ('Accepted','Not applicable')),
 'lifecycle',(SELECT coalesce(jsonb_object_agg(stage,n),'{{}}') FROM (SELECT fields->>'lifecycle' stage,count(*) n FROM chosen GROUP BY 1) x),
 'open',(SELECT count(*) FROM findings f JOIN chosen a ON a.asset_id=f.asset_id WHERE f.status<>'Closed'),
 'closed',(SELECT count(*) FROM findings f JOIN chosen a ON a.asset_id=f.asset_id WHERE f.status='Closed')) stats FROM chosen WHERE $11::text IS NOT NULL"#
    );
    let stats: Value = bind(sqlx::query(&crate::tenants::sql(&sql)), &q)
        .fetch_one(&mut *tx)
        .await?
        .get("stats");
    let units:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT coalesce(nullif(fields->>'business_unit',''),'Unknown') FROM portfolio_asset_index ORDER BY 1")).fetch_all(&mut *tx).await?;
    let sources:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql("SELECT to_jsonb(s)-'data' FROM snapshots s ORDER BY imported_at DESC,id DESC LIMIT 50 OFFSET $1")).bind(source_offset).fetch_all(&mut *tx).await?;
    let metadata:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('source_total',(SELECT count(*) FROM snapshots),'source_latest',(SELECT max(imported_at) FROM snapshots),'demo',EXISTS(SELECT 1 FROM snapshots WHERE kind='Demo'),'asset_total',(SELECT count(*) FROM portfolio_asset_index),'open_reviews',(SELECT count(*) FROM findings WHERE status<>'Closed'))")).fetch_one(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(
        json!({"permissions":crate::permissions::effective(&app,&h).await?["permissions"],"user":user,"read_only":app.read_only,"local_mode":app.auth=="local","demo":metadata["demo"],
 "assets":assets,"findings":findings,"sources":sources,"source_offset":source_offset,"source_total":metadata["source_total"],"source_latest":metadata["source_latest"],"asset_total":metadata["asset_total"],"open_reviews":metadata["open_reviews"],"stats":stats,"business_units":units,"paged":true,"total":total,"offset":offset,"limit":limit}),
    ))
}
pub async fn detail(
    State(app): State<App>,
    h: HeaderMap,
    Path(id): Path<String>,
) -> ApiResult<Json<Value>> {
    crate::permissions::identity(&app, &h)?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    // Exact ID wins. Legacy name URLs remain valid when unambiguous, including old duplicate suffixes.
    let mut ids: Vec<String> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT asset_id FROM portfolio_asset_index WHERE asset_id=$1 LIMIT 1",
    ))
    .bind(&id)
    .fetch_all(&mut *tx)
    .await?;
    if ids.is_empty() {
        let (slug, suffix) = id.rsplit_once("--").unwrap_or((&id, ""));
        ids=sqlx::query_scalar(&crate::tenants::sql("SELECT asset_id FROM portfolio_asset_index WHERE slug=$1 AND ($2='' OR starts_with(asset_id,$2)) ORDER BY asset_id LIMIT 2")).bind(slug).bind(suffix).fetch_all(&mut *tx).await?;
    }
    if ids.len() != 1 {
        return Err(ApiError(
            if ids.is_empty() {
                StatusCode::NOT_FOUND
            } else {
                StatusCode::CONFLICT
            },
            "Select an unambiguous portfolio record from the catalog.".into(),
        ));
    }
    let assets = enrich(&mut tx, &ids).await?;
    let asset = &assets[0];
    let snapshot: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
        "SELECT to_jsonb(s)-'data' FROM snapshots s WHERE id=$1",
    ))
    .bind(asset["snapshot_id"].as_str().unwrap_or(""))
    .fetch_optional(&mut *tx)
    .await?;
    let findings = sqlx::query(&crate::tenants::sql(
        "SELECT * FROM findings WHERE asset_id=$1 ORDER BY id LIMIT 200",
    ))
    .bind(&ids[0])
    .fetch_all(&mut *tx)
    .await?
    .iter()
    .map(crate::finding_json)
    .collect::<Vec<_>>();
    tx.commit().await?;
    Ok(Json(
        json!({"asset":asset,"snapshot":snapshot,"findings":findings}),
    ))
}
