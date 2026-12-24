//! Bounded people pages for one retained relationship identity.
use crate::{invalid, ApiResult, App};
use axum::{
    body::Body,
    extract::{Query, State},
    http::{header, HeaderMap},
    response::{IntoResponse, Response},
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::{PgConnection, Row};
#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct PeopleQuery {
    #[serde(rename = "type")]
    pub kind: String,
    pub id: String,
    pub tenant: String,
    pub search: Option<String>,
    pub department: Option<String>,
    pub evidence: Option<String>,
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub offset: Option<i64>,
    pub limit: Option<i64>,
    pub format: Option<String>,
}
const GRID: &str = include_str!("relationship_people.sql");
const ROW:&str="jsonb_build_object('id',user_id,'display_name',name,'upn',upn,'mail',mail,'department',department,'business_unit',business_unit,'business_unit_code',business_unit_code,'direct_assignment',direct_assignment,'group_member',group_member,'assigned',assigned,'activity_observed',activity_observed,'sign_in_count',sign_in_count,'successful_sign_in_count',successful_sign_in_count,'recorded_days',recorded_days,'last_sign_in_at',last_sign_in_at,'group_ids',coalesce(context.group_ids,'[]'),'group_names',coalesce(context.group_names,'[]'))";
const CONTEXT:&str="context AS MATERIALIZED (SELECT e.user_id,jsonb_agg(DISTINCT e.group_id) FILTER(WHERE e.group_id<>'') group_ids,jsonb_agg(DISTINCT coalesce(g.data->>'DisplayName',e.group_id)) FILTER(WHERE e.group_id<>'') group_names FROM edges e JOIN page ON page.user_id=e.user_id LEFT JOIN source_entity_current g ON g.source_id='groups' AND g.collection='Resources' AND g.tenant_id=$1 AND g.object_id=e.group_id GROUP BY e.user_id)";
fn checked(q: &PeopleQuery) -> ApiResult<(Value, String, String)> {
    if !["application", "group", "package", "business-unit"].contains(&q.kind.as_str())
        || q.id.is_empty()
        || q.id.len() > 200
        || !(1..=200).contains(&q.limit.unwrap_or(75))
        || !(0..=1_000_000).contains(&q.offset.unwrap_or(0))
        || q.search.as_ref().is_some_and(|s| s.len() > 1000)
        || q.department.as_ref().is_some_and(|s| s.len() > 1000)
        || q.format.as_ref().is_some_and(|s| s != "csv")
    {
        return Err(invalid("Select a relationship and 1–200 people per page."));
    }
    if !["", "all", "direct", "group", "activity"].contains(&q.evidence.as_deref().unwrap_or("")) {
        return Err(invalid("Unknown relationship filter."));
    }
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &[
            "id",
            "name",
            "upn",
            "department",
            "evidence",
            "signins",
            "successful",
            "days",
            "last",
        ],
    )?;
    let predicate=format!("($4='' OR strpos(lower(search),lower($4))>0) AND ($5='' OR department=$5 OR $5='__unknown' AND department='') AND ($6 IN ('','all') OR $6='direct' AND direct_assignment OR $6='group' AND group_member OR $6='activity' AND activity_observed) AND {}",crate::table_query::predicate("fields","$7"));
    let order = crate::table_query::order("fields", "$8", q.direction.as_deref());
    Ok((filters, predicate, order))
}
macro_rules! bound {
    ($sql:expr,$q:expr,$filters:expr) => {
        sqlx::query(&crate::tenants::sql($sql))
            .bind(&$q.tenant)
            .bind(&$q.kind)
            .bind(&$q.id)
            .bind($q.search.as_deref().unwrap_or(""))
            .bind($q.department.as_deref().unwrap_or(""))
            .bind($q.evidence.as_deref().unwrap_or(""))
            .bind($filters)
            .bind($q.sort.as_deref().unwrap_or("name"))
    };
}
pub async fn page(c: &mut PgConnection, q: &PeopleQuery) -> ApiResult<Value> {
    let (filters, predicate, order) = checked(q)?;
    let rows=bound!(&format!("{GRID},page AS MATERIALIZED(SELECT *,count(*) OVER() total FROM grid WHERE {predicate} ORDER BY {order},user_id LIMIT $9 OFFSET $10), {CONTEXT} SELECT {ROW} data,total FROM page LEFT JOIN context USING(user_id) ORDER BY {order},user_id"),q,&filters).bind(q.limit.unwrap_or(75)).bind(q.offset.unwrap_or(0)).fetch_all(&mut *c).await?;
    let total = if let Some(row) = rows.first() {
        row.get::<i64, _>("total")
    } else {
        bound!(
            &format!(
                "{GRID} SELECT count(*) total FROM grid WHERE {predicate} AND $8::text IS NOT NULL"
            ),
            q,
            &filters
        )
        .fetch_one(&mut *c)
        .await?
        .get("total")
    };
    let stats:Value=sqlx::query_scalar(&crate::tenants::sql(&format!("{GRID} SELECT jsonb_build_object('people',count(*),'assigned',count(*) FILTER(WHERE assigned),'activity',count(*) FILTER(WHERE activity_observed),'direct',count(*) FILTER(WHERE direct_assignment),'group',count(*) FILTER(WHERE group_member),'departments',coalesce(jsonb_agg(DISTINCT department ORDER BY department) FILTER(WHERE department<>''),'[]')) FROM grid"))).bind(&q.tenant).bind(&q.kind).bind(&q.id).fetch_one(c).await?;
    let people: Vec<Value> = rows.iter().map(|r| r.get("data")).collect();
    Ok(
        json!({"people":people,"total":total,"stats":stats,"paged":true,"offset":q.offset.unwrap_or(0),"limit":q.limit.unwrap_or(75)}),
    )
}
pub async fn read(
    State(app): State<App>,
    headers: HeaderMap,
    Query(mut q): Query<PeopleQuery>,
) -> ApiResult<Response> {
    crate::permissions::require(&app, &headers, "evidence.read").await?;
    q.tenant = crate::tenants::directory_id(&app.pool, &q.tenant).await?;
    if q.kind != "business-unit" {
        q.id = uuid::Uuid::parse_str(&q.id)
            .map_err(|_| invalid("Select a valid relationship object ID."))?
            .to_string();
    }
    let (filters, predicate, order) = checked(&q)?;
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    sqlx::query(&crate::tenants::sql(
        "SET LOCAL statement_timeout='10000ms'",
    ))
    .execute(&mut *tx)
    .await?;
    if q.format.as_deref() == Some("csv") {
        bound!(&format!("DECLARE relationship_export NO SCROLL CURSOR FOR {GRID},page AS(SELECT * FROM grid WHERE {predicate}), {CONTEXT} SELECT {ROW} data FROM page LEFT JOIN context USING(user_id) ORDER BY {order},user_id"),q,&filters).execute(&mut *tx).await?;
        let columns = [
            "id",
            "display_name",
            "upn",
            "mail",
            "department",
            "business_unit",
            "direct_assignment",
            "group_ids",
            "group_names",
            "sign_in_count",
            "successful_sign_in_count",
            "recorded_days",
            "last_sign_in_at",
        ];
        let heading = columns.join(",") + "\r\n";
        let stream = futures_util::stream::try_unfold(
            (tx, Some(heading)),
            move |(mut tx, heading)| async move {
                if let Some(h) = heading {
                    return Ok::<_, std::io::Error>(Some((h, (tx, None))));
                }
                let rows = sqlx::query(&crate::tenants::sql(
                    "FETCH FORWARD 200 FROM relationship_export",
                ))
                .fetch_all(&mut *tx)
                .await
                .map_err(std::io::Error::other)?;
                if rows.is_empty() {
                    tx.rollback().await.map_err(std::io::Error::other)?;
                    return Ok(None);
                }
                let mut csv = String::new();
                for r in rows {
                    let data: Value = r.get("data");
                    csv.push_str(
                        &columns
                            .iter()
                            .map(|k| crate::csv_cell(&data[*k]))
                            .collect::<Vec<_>>()
                            .join(","),
                    );
                    csv.push_str("\r\n");
                }
                Ok(Some((csv, (tx, None))))
            },
        );
        return Ok((
            [
                (header::CONTENT_TYPE, "text/csv; charset=utf-8"),
                (
                    header::CONTENT_DISPOSITION,
                    "attachment; filename=relationship-people.csv",
                ),
            ],
            Body::from_stream(stream),
        )
            .into_response());
    }
    let result = page(&mut tx, &q).await?;
    tx.commit().await?;
    Ok(Json(result).into_response())
}
