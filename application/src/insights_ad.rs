//! Read-only projection of the accepted Classic AD snapshot for Insights.
//! Platform snapshots take precedence over legacy collector evidence, as in ad::inventory.
use crate::{ApiResult, App};
use serde_json::{json, Value};
use sqlx::Row;

// Keep every reference unqualified so the workspace SQL mapper scopes both storage formats.
// Attribute names are data (JSON keys), never interpolated SQL identifiers.
const ACCEPTED: &str = "((storage='platform' AND EXISTS(SELECT 1 FROM platform_ad_snapshot WHERE singleton)) OR (storage='source' AND NOT EXISTS(SELECT 1 FROM platform_ad_snapshot WHERE singleton) AND lower(tenant_id)=(SELECT lower(metadata->>'tenant_id') FROM source_documents WHERE id='onprem_ad')))";
pub const RELATION: &str = "(SELECT 'onprem_ad'::text source_id,collection,ordinal row_id,data FROM ad_query_records WHERE (storage='platform' AND EXISTS(SELECT 1 FROM platform_ad_snapshot WHERE singleton)) OR (storage='source' AND NOT EXISTS(SELECT 1 FROM platform_ad_snapshot WHERE singleton) AND lower(tenant_id)=(SELECT lower(metadata->>'tenant_id') FROM source_documents WHERE id='onprem_ad'))) report_records";

pub fn schema_sql() -> String {
    format!("SELECT jsonb_agg(DISTINCT name ORDER BY name) FROM ad_query_fields WHERE $1='onprem_ad' AND collection=$2 AND {ACCEPTED} GROUP BY collection")
}

pub async fn catalog(app: &App) -> ApiResult<Vec<Value>> {
    let sql = format!("WITH counts AS (SELECT collection,count(DISTINCT ordinal) count FROM ad_query_records WHERE {ACCEPTED} GROUP BY collection), fields AS (SELECT collection,jsonb_agg(DISTINCT name ORDER BY name) columns FROM ad_query_fields WHERE {ACCEPTED} GROUP BY collection) SELECT c.collection,c.count,f.columns FROM counts c JOIN fields f USING(collection) ORDER BY c.collection");
    let rows = sqlx::query(&crate::tenants::sql(&sql))
        .fetch_all(&app.pool)
        .await?;
    Ok(rows.iter().map(|row| json!({
        "source":"onprem_ad", "label":"Classic AD (on-premises)",
        "collection":row.get::<String,_>("collection"),
        "columns":row.get::<Value,_>("columns"), "count":row.get::<i64,_>("count"),
        "scope":"Accepted Classic AD snapshot; attributes.* and multi_value_attributes.* expose collected LDAP fields. No live directory query."
    })).collect())
}
