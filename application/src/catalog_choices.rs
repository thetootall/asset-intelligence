//! Bounded choices and exact-reference enrichment shared by forms and MCP.
use crate::{invalid, ApiResult};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::PgConnection;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
pub struct Query {
    pub kind: Option<String>,
    pub tenant: Option<String>,
    pub q: Option<String>,
    pub ids: Option<String>,
    pub names: Option<String>,
    pub limit: Option<i64>,
    pub offset: Option<i64>,
    pub enabled: Option<bool>,
    // Caller-enforced logical tenant scope within the already selected workspace.
    #[serde(skip)]
    pub tenants: Option<Vec<String>>,
}
const ACCEPTED: &str = "(c.source_id IS NULL OR EXISTS(SELECT 1 FROM source_documents d WHERE d.id=c.source_id AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'collection_contract_version'='2'))";
fn values(input: Option<&str>) -> ApiResult<Vec<String>> {
    let values: Vec<String> = serde_json::from_str(input.unwrap_or("[]"))
        .map_err(|_| invalid("Catalog identities and names must be JSON string arrays."))?;
    if values.len() > 200 || values.iter().any(|s| s.len() > 1000) {
        return Err(invalid(
            "Choose at most 200 catalog identities per request.",
        ));
    }
    Ok(values.into_iter().map(|v| v.to_lowercase()).collect())
}
pub async fn read(c: &mut PgConnection, q: &Query) -> ApiResult<Value> {
    let kind = q.kind.as_deref().unwrap_or("");
    if !["", "user", "group", "application", "asset", "cost_center"].contains(&kind) {
        return Err(invalid("Unknown catalog kind."));
    }
    let term = q.q.as_deref().unwrap_or("").trim().to_lowercase();
    let ids = values(q.ids.as_deref())?;
    let names = values(q.names.as_deref())?;
    let limit = q.limit.unwrap_or(50);
    let offset = q.offset.unwrap_or(0);
    if !(1..=200).contains(&limit)
        || !(0..=1_000_000).contains(&offset)
        || term.len() > 200
        || (!term.is_empty() && term.chars().count() < 2)
    {
        return Err(invalid(
            "Use 2–200 search characters and a catalog page of at most 200.",
        ));
    }
    let workspace = crate::tenants::workspace_key("DSUS");
    let tenant = q.tenant.as_deref().unwrap_or("");
    let tenant = if tenant.eq_ignore_ascii_case(&workspace) {
        ""
    } else {
        tenant
    };
    // Distinct only the narrow choice identities (e.g. a cost center observed on many users).
    // Payload and source timestamps are constructed after the bounded identity page.
    let sql = format!(
        r#"WITH choices AS (
      SELECT DISTINCT ON(c.kind,lower(c.id),CASE WHEN c.tenant_id ~* '^[0-9a-f-]{{36}}$' THEN $9 ELSE c.tenant_id END)
       c.kind,c.tenant_id,c.id,c.name,c.upn,c.mail,c.app_id,c.source_id,c.data
      FROM catalog_choices c WHERE {ACCEPTED}
       AND ($1='' OR c.kind=$1) AND ($2='' OR lower(c.tenant_id)=lower($2))
       AND ($3='' OR (public.catalog_grams(c.name||' '||c.upn||' '||c.mail||' '||c.app_id||' '||c.id) @> public.catalog_grams($3)
         AND strpos(lower(c.name||' '||c.upn||' '||c.mail||' '||c.app_id||' '||c.id),$3)>0))
       AND (cardinality($4::text[])=0 AND cardinality($5::text[])=0 OR lower(c.id)=ANY($4)
         OR lower(c.name)=ANY($5) OR lower(c.upn)=ANY($5) OR lower(c.mail)=ANY($5)
         OR (c.kind='application' AND public.catalog_normalized_name(c.name)=ANY(SELECT public.catalog_normalized_name(n) FROM unnest($5::text[]) n)))
       AND ($10::boolean IS NULL OR c.enabled=$10)
       AND ($11::text[] IS NULL OR lower(c.tenant_id)=ANY($11))
      ORDER BY c.kind,lower(c.id),CASE WHEN c.tenant_id ~* '^[0-9a-f-]{{36}}$' THEN $9 ELSE c.tenant_id END,c.origin,c.origin_id
    ), page AS MATERIALIZED (SELECT * FROM choices ORDER BY lower(name),kind,id LIMIT $6 OFFSET $7)
    SELECT data||jsonb_build_object('kind',kind,'tenant',CASE WHEN tenant_id ~* '^[0-9a-f-]{{36}}$' THEN $9 ELSE tenant_id END,
      'directory_id',tenant_id,'id',id,'name',name,'upn',upn,'mail',mail,'app_id',app_id,
      'collected_at',(SELECT source_completed_at FROM source_documents WHERE id=page.source_id))
    FROM page WHERE $8::text IS NOT NULL ORDER BY lower(name),kind,id"#
    );
    let mut rows: Vec<Value> = sqlx::query_scalar(&crate::tenants::sql(&sql))
        .bind(kind)
        .bind(tenant)
        .bind(&term)
        .bind(ids)
        .bind(names)
        .bind(limit + 1)
        .bind(offset)
        .bind("")
        .bind(&workspace)
        .bind(q.enabled)
        .bind(
            q.tenants
                .as_ref()
                .map(|ts| ts.iter().map(|t| t.to_lowercase()).collect::<Vec<_>>()),
        )
        .fetch_all(&mut *c)
        .await?;
    let more = rows.len() > limit as usize;
    rows.truncate(limit as usize);
    let tenants:Vec<String>=sqlx::query_scalar(&crate::tenants::sql("SELECT DISTINCT coalesce(metadata->>'TenantCode',metadata->>'tenant_id') FROM source_documents WHERE id IN ('enterprise','users','groups') AND metadata->>'collection_status'='Complete' AND metadata->>'collection_contract_version'='2' AND coalesce(metadata->>'TenantCode',metadata->>'tenant_id','')<>''"))
        .fetch_all(c).await?;
    let tenants: std::collections::BTreeSet<_> = tenants
        .iter()
        .map(|t| crate::tenants::workspace_key(t))
        .collect();
    Ok(
        json!({"records":rows,"has_more":more,"next_offset":if more{Some(offset+limit)}else{None},"tenants":tenants}),
    )
}
