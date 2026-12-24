//! Bounded report pages and stable, streamed exports over accepted workspace data.
use crate::{invalid, tenants, ApiResult, App};
use axum::{
    extract::{Query, State},
    http::HeaderMap,
    response::Response,
    Json,
};
use serde::Deserialize;
use serde_json::{json, Value};
use sqlx::Row;

#[derive(Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Report {
    pub report_name: Option<String>,
    pub kind: String,
    #[serde(default)]
    pub from: String,
    #[serde(default)]
    pub to: String,
    pub apps: Option<String>,
    pub outcome: Option<String>,
    pub attribute: Option<String>,
    pub value: Option<String>,
    pub filters: Option<String>,
    pub sort: Option<String>,
    pub direction: Option<String>,
    pub page: Option<i64>,
    pub page_size: Option<i64>,
    pub columns: Option<String>,
}

pub fn selected_columns(schema: &[String], selection: Option<&str>) -> ApiResult<Vec<String>> {
    let columns: Vec<String> = match selection {
        Some(s) => serde_json::from_str(s)
            .map_err(|_| invalid("Columns must be a JSON list of schema keys."))?,
        None => schema.to_vec(),
    };
    let distinct: std::collections::BTreeSet<_> = columns.iter().collect();
    if columns.is_empty()
        || distinct.len() != columns.len()
        || columns.iter().any(|c| !schema.contains(c))
    {
        return Err(invalid(
            "Select at least one unique column from the current report schema.",
        ));
    }
    Ok(columns)
}
pub fn page_size(value: Option<i64>) -> ApiResult<i64> {
    let size = value.unwrap_or(50);
    if ![25, 50, 100, 200].contains(&size) {
        return Err(invalid("Choose 25, 50, 100 or 200 rows per page."));
    }
    Ok(size)
}
pub fn filename(entity: &str, report: &str, extension: &str) -> String {
    fn clean(s: &str) -> String {
        let s = s
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' {
                    c
                } else {
                    '-'
                }
            })
            .collect::<String>();
        let s = s.trim_matches('-');
        if s.is_empty() {
            "report".into()
        } else {
            s.chars().take(100).collect()
        }
    }
    format!(
        "{}-{}-{}.{}",
        clean(entity),
        clean(report),
        chrono::Utc::now().format("%Y%m%dT%H%M%S%3fZ"),
        extension
    )
}
pub fn disposition(report: &str) -> String {
    let entity = tenants::current()
        .map(|t| t.code)
        .unwrap_or_else(|| "DSUS".into());
    format!(
        "attachment; filename=\"{}\"",
        filename(&entity, report, "csv")
    )
}

// Preserve set + attribute paths: identically named attributes in separate sets
// must never be collapsed. Values come only from this workspace's accepted users.
pub async fn attributes(app: &App) -> Result<Value, sqlx::Error> {
    let rows:Vec<Value>=sqlx::query_scalar(&crate::tenants::sql(r#"
      SELECT jsonb_build_object('path',jsonb_build_array(s.key,a.key),'label',s.key||' / '||a.key,
        'values',jsonb_agg(DISTINCT v.value ORDER BY v.value))
      FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
      CROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(r.data->'CustomSecurityAttributes')='object' THEN r.data->'CustomSecurityAttributes' ELSE '{}'::jsonb END) s
      CROSS JOIN LATERAL jsonb_each(CASE WHEN jsonb_typeof(s.value)='object' THEN s.value ELSE '{}'::jsonb END) a
      CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(a.value)='array' THEN a.value WHEN jsonb_typeof(a.value) IN ('string','number','boolean') THEN jsonb_build_array(a.value) ELSE '[]'::jsonb END) v
      WHERE r.source_id='users' AND r.collection='Users' AND d.metadata->>'collection_status'='Complete'
        AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id')
        AND s.key NOT LIKE '%@%' AND a.key NOT LIKE '%@%' AND v.value<>''
      GROUP BY s.key,a.key ORDER BY s.key,a.key
    "#)).fetch_all(&app.pool).await?;
    Ok(json!(rows))
}

const ACCEPTED: &str = "r.source_id='enterprise' AND r.collection='Resources' AND r.tenant_id=$1 AND d.metadata->>'collection_status'='Complete'";
const USERS: &str = "SELECT r.object_id,min(r.data->>'DisplayName') AS name,min(r.data->>'UserPrincipalName') AS upn FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='users' AND r.collection='Users' AND r.tenant_id=$1 AND d.metadata->>'collection_status'='Complete' GROUP BY r.object_id";

pub(crate) fn definition(kind: &str) -> ApiResult<(String, Vec<String>, &'static str)> {
    let (sql, keys, scope)=match kind {
        "portfolio-ownership" => (include_str!("insights_portfolio_ownership.sql").to_owned(), vec!["application","business_unit","ownership_role","owner_type","ownership_type","owner_name","owner_email","owner_id","cost_center_code","cost_center_name","resolution","basis","lifecycle","owner_attestation","annual_cost","currency","asset_id","asset_version","workspace"], "Current portfolio ownership: one row per asset, role and owner, including unresolved and unassigned owners. Explicit reviewed lists override inventory labels. Cost centers are technical owners only. Annual cost repeats across owners; deduplicate by asset_id and keep currencies separate before totaling. Ownership does not imply Entra assignment or security approval."),
        "migration-readiness" => (String::new(), vec!["name","source_upn","destination_name","destination_upn","match_status","match_method","readiness","disposition","migration_progress","decision_reason","source_enabled","destination_enabled","source_app_count","destination_app_count","application_gap_count","application_access_gaps","source_apps","destination_apps","source_licenses","destination_licenses","source_m365","destination_m365","readiness_notes","source_collected_at","destination_collected_at","source_evidence_dates","destination_evidence_dates","user_id","source_workspace","destination_user_id","destination_workspace"], "VALU8 → DSUS migration assessment. All accepted VALU8 users are included, including unmatched, disabled and Not migrating. Saved Tenant Manager mappings take precedence; unique name-only matches require validation. App relationships include direct/group assignments and successful interactive logins in the selected UTC dates. Application gaps compare client IDs, not names; no gap does not prove matching roles or cutover readiness. Retained evidence may be stale; see collection dates."),
        "upn-impact" => (String::new(), vec!["name","current_upn","proposed_upn","application","impact","relationship_basis","account_enabled","user_type","onpremises_sync_enabled","mail","proxy_addresses","sso_mode","publisher","dynamic_group_rules","upn_mappings","upn_conflicts","mail_or_alias_conflicts","observed_successful_logins","last_observed_login","recommended_action","evidence_notes","directory_collected_at","evidence_dates","user_id","service_principal_id"], "What-if: change DSUS users from blueflame.ai or grata.com to datasite.com, retaining their UPN local part and object ID. One row per user/application relationship; users without observed apps remain visible. Includes direct/group assignments and successful interactive logins in selected UTC dates. Provisioning mappings referencing UPN are evidence of a dependency, not proof of failure. App-side identifiers and SAML claims are not collected. Mail/proxy addresses remain unchanged; this report performs no identity changes."),
        "guest-access" => (include_str!("insights_guest_access.sql").into(), vec!["name","userprincipalname","email","account_created_at","account_enabled","ticket_key","sponsor","requested_start_date","requested_end_date","access_action","requested_access","submitted_by","reporter","requested_for","ticket_status","ticket_created_at","ticket_updated_at","match_status","quality_flags","ticket_url","directory_collected_at","requests_collected_at","user_id"], "Enabled Entra guests matched by exact email to submitted SDHC Guest User Request forms. One row per guest and matching form; unmatched/ambiguous guests remain visible. Requested access dates are not proof of provisioning or revocation. Account creation is the Entra creation timestamp. Click a name for retained assignments and login evidence. Date range does not apply."),
        "user-authority" => (include_str!("insights_user_authority.sql").into(), vec!["name","userprincipalname","costcenter","iscloudmanaged","isexchangecloudmanaged","costcenter_name","entra_observed_at","exchange_observed_at","entra_status","exchange_status","user_id"], "Current retained directory users and collector authority observations; date range does not apply. Cost center uses the collected Workday code, then its code/name, then directory employee organization cost center. Missing authority is Unknown, not false. Failed syncs retain prior observations. Collection dates and status are available in Columns; legacy Entra values have no observation timestamp. Supplemental Classic AD imports are not included."),
        "daily-users" => (format!(r#"
          WITH apps AS (SELECT DISTINCT r.object_id,r.data->>'AppId' AS app_id,r.data->>'DisplayName' AS name FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE {ACCEPTED} AND r.object_id=ANY($4)),
          people AS ({USERS}), observed AS (
            SELECT e.activity_date AS day,a.object_id,a.app_id,a.name AS application,e.user_id,e.person_key,
              min(p.name) AS user_name,min(p.upn) AS upn,max(e.display_name) AS observed_name,
              sum(CASE $5 WHEN 'success' THEN e.successful_count WHEN 'failure' THEN e.failed_count ELSE e.event_count END)::bigint AS logins,
              sum(CASE WHEN $5='success' THEN 0 ELSE e.failed_count END)::bigint AS failures
            FROM source_signin_days e JOIN apps a ON a.app_id=e.app_id LEFT JOIN people p ON p.object_id=e.user_id
            WHERE e.tenant_id=$1 AND e.activity_date>=$2 AND e.activity_date<=$3
              AND (CASE $5 WHEN 'success' THEN e.successful_count WHEN 'failure' THEN e.failed_count ELSE e.event_count END)>0
            GROUP BY e.activity_date,a.object_id,a.app_id,a.name,e.user_id,e.person_key)
          SELECT jsonb_build_object('date',o.day,'application',o.application,'user_name',coalesce(o.user_name,o.observed_name),'upn',o.upn,'user_id',o.user_id,'service_principal_id',o.object_id,'unique_logins',o.logins,'failed_logins',o.failures,
            'coverage',CASE WHEN c.window_start<=o.day::date::timestamp AT TIME ZONE 'UTC' AND c.window_end>=(o.day::date+1)::timestamp AT TIME ZONE 'UTC' THEN 'Complete' WHEN c.day IS NOT NULL THEN 'Partial' ELSE 'Unknown' END) AS data,
            o.day||o.object_id||o.person_key AS stable_key
          FROM observed o LEFT JOIN collection.activity_days c ON c.tenant_id=$1 AND c.day=o.day::date
        "#), vec!["date","application","user_name","upn","unique_logins","failed_logins","coverage","user_id","service_principal_id"], "Observed interactive sign-ins by UTC day and user. Current accepted directory names are used when available; missing identities remain unattributed. Partial/unknown coverage is not a complete daily total."),
        "business-unit" => ("SELECT jsonb_build_object('application',coalesce(nullif(management->>'name',''),source->>'name'),'business_unit',coalesce(nullif(management->>'business_unit',''),nullif(source->>'business_unit',''),'Unknown'),'portfolio_id',id,'basis','Portfolio business unit') AS data,id AS stable_key FROM assets WHERE lower(coalesce(nullif(source->>'tenant',''),$13)) IN (lower($1),lower($13))".into(), vec!["business_unit","application","portfolio_id","basis"], "Portfolio business units are the source of truth. This lists portfolio entries, including entries without an Entra match."),
        "app-domain" => (format!(r#"
          WITH domains AS (
            SELECT r.object_id,r.data->>'DisplayName' AS application,
              lower(substring(trim(url.value) from '(?i)^https?://(?:[^/?#@]*@)?(\[[^]]+\]|[^:/?#]+)')) AS domain
            FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id
            CROSS JOIN LATERAL jsonb_each(r.data) field
            CROSS JOIN LATERAL jsonb_array_elements_text(CASE WHEN jsonb_typeof(field.value)='array' THEN field.value WHEN jsonb_typeof(field.value)='string' THEN jsonb_build_array(field.value) ELSE '[]'::jsonb END) v
            CROSS JOIN LATERAL regexp_split_to_table(v.value,CASE WHEN field.key IN ('SamlEntityIds','SamlReplyUrls') THEN ';' ELSE '(?!)' END) url(value)
            WHERE {ACCEPTED} AND field.key IN ('Homepage','HomePageUrl','LoginUrl','ReplyUrls','ServicePrincipalNames','SamlEntityIds','SamlReplyUrls','SamlSignOnUrl'))
          SELECT DISTINCT jsonb_build_object('domain',domain,'application',application,'service_principal_id',object_id,'basis','Collected application URLs') AS data,domain||object_id AS stable_key FROM domains WHERE domain IS NOT NULL AND ($7='' OR domain=$7)
        "#),vec!["domain","application","service_principal_id","basis"],"Application domains from collected homepage, sign-in, reply and service-principal URLs. Apps without a collected HTTP(S) URL have no domain row."),
        "user-domain" | "attribute" => (format!(r#"
          WITH apps AS (SELECT DISTINCT r.object_id,r.data->>'AppId' AS app_id,r.data->>'DisplayName' AS name FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE {ACCEPTED}),
          observed AS (SELECT DISTINCT app_id AS parent_id,user_id FROM source_signin_days WHERE tenant_id=$1 AND activity_date>=$2 AND activity_date<=$3 AND successful_count>0),
          people AS (SELECT r.object_id,r.data FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE r.source_id='users' AND r.collection='Users' AND r.tenant_id=$1 AND d.metadata->>'collection_status'='Complete'),
          grouped AS (SELECT a.object_id,a.name,coalesce(nullif(v.value,''),'Unknown') AS grouping,count(DISTINCT o.user_id) AS users FROM apps a JOIN observed o ON o.parent_id=a.app_id LEFT JOIN people p ON p.object_id=o.user_id
            LEFT JOIN LATERAL jsonb_array_elements_text(CASE WHEN cardinality($6::text[])=0 THEN jsonb_build_array(nullif(lower(split_part(p.data->>'UserPrincipalName','@',2)),'')) WHEN jsonb_typeof(p.data->'CustomSecurityAttributes' #> $6)='array' THEN p.data->'CustomSecurityAttributes' #> $6 ELSE jsonb_build_array(p.data->'CustomSecurityAttributes' #> $6) END) v ON true
            GROUP BY a.object_id,a.name,coalesce(nullif(v.value,''),'Unknown'))
          SELECT jsonb_build_object('group',grouping,'application',name,'active_users',users,'service_principal_id',object_id,'basis','Observed successful interactive sign-ins') AS data,grouping||object_id AS stable_key FROM grouped WHERE ($7='' OR grouping=$7)
        "#), vec!["group","application","active_users","service_principal_id","basis"], "Applications grouped by current user domain or collected custom attribute values, based on successful interactive sign-ins in the selected dates. This is observed usage, not assigned access. Multi-valued attributes can place an app/user in multiple groups."),
        _ => return Err(invalid("Unknown report kind.")),
    };
    Ok((sql, keys.into_iter().map(str::to_owned).collect(), scope))
}

async fn run(app: App, h: HeaderMap, q: Report, export: bool) -> ApiResult<Response> {
    use axum::response::IntoResponse;
    crate::insights::require(
        &app,
        &h,
        if matches!(q.kind.as_str(), "business-unit" | "portfolio-ownership") {
            "svr"
        } else if ["user-authority", "guest-access"].contains(&q.kind.as_str()) {
            "users"
        } else {
            "access"
        },
    )
    .await?;
    if q.kind == "guest-access" {
        if tenants::current().is_some() {
            return Err(invalid(
                "SDHC guest access is available in the Datasite (DSUS) workspace.",
            ));
        }
        crate::insights::require(&app, &h, "sdhc_guests").await?;
        let collected:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT EXISTS(SELECT 1 FROM source_documents WHERE id='sdhc_guests' AND metadata->>'collection_status'='Complete')")).fetch_one(&app.pool).await?;
        if !collected {
            return Err(invalid("Collect SDHC guest access in Collection Service for Datasite (DSUS), then generate this report."));
        }
    }
    if !["user-authority", "guest-access", "portfolio-ownership"].contains(&q.kind.as_str()) {
        crate::insights::dates(&q.from, &q.to)?;
    }
    let (mut base, mut schema, scope) = definition(&q.kind)?;
    if matches!(q.kind.as_str(), "migration-readiness" | "upn-impact") {
        base = crate::insights_impact::definition(&app, &h, &q.kind).await?;
    }
    if q.kind == "user-authority" {
        let collected: Option<Value> = sqlx::query_scalar(&crate::tenants::sql(
            "SELECT columns FROM source_collections WHERE source_id='users' AND name='Users'",
        ))
        .fetch_optional(&app.pool)
        .await?;
        if let Some(Value::Array(fields)) = collected {
            for field in fields.iter().filter_map(Value::as_str) {
                if !schema.iter().any(|key| key == field) {
                    schema.push(field.to_owned());
                }
            }
        }
    }
    let columns = selected_columns(&schema, q.columns.as_deref())?;
    let size = page_size(q.page_size)?;
    let page = q.page.unwrap_or(1).clamp(1, 1000000);
    let outcome = q.outcome.unwrap_or_else(|| "success".into());
    if !["success", "failure", "all"].contains(&outcome.as_str()) {
        return Err(invalid("Unknown sign-in outcome."));
    }
    let directory = tenants::directory_id(
        &app.pool,
        &tenants::current()
            .map(|t| t.code)
            .unwrap_or_else(|| "DSUS".into()),
    )
    .await?;
    let mut ids = Vec::new();
    if q.kind == "daily-users" {
        for id in q.apps.unwrap_or_default().split(',') {
            ids.push(
                uuid::Uuid::parse_str(id)
                    .map_err(|_| invalid("Choose two valid Entra application IDs."))?
                    .to_string(),
            );
        }
        if ids.len() != 2 || ids[0] == ids[1] {
            return Err(invalid("Choose two different Entra applications."));
        }
        let count:i64=sqlx::query_scalar(&crate::tenants::sql(&format!("SELECT count(DISTINCT r.data->>'AppId') FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE {ACCEPTED} AND r.object_id=ANY($2)"))).bind(&directory).bind(&ids).fetch_one(&app.pool).await?;
        if count != 2 {
            return Err(invalid(
                "Choose two accepted applications with distinct client IDs in this workspace.",
            ));
        }
    }
    let path: Vec<String> = if q.kind == "attribute" {
        let path: Vec<String> = serde_json::from_str(q.attribute.as_deref().unwrap_or(""))
            .map_err(|_| invalid("Select a collected custom attribute."))?;
        if !attributes(&app)
            .await?
            .as_array()
            .unwrap()
            .iter()
            .any(|a| a["path"] == json!(path))
        {
            return Err(invalid(
                "Attribute is absent from this workspace's accepted schema.",
            ));
        }
        path
    } else {
        vec![]
    };
    let filters = crate::table_query::parse(q.filters.as_deref())?;
    crate::table_query::columns(
        &filters,
        q.sort.as_deref(),
        &schema.iter().map(String::as_str).collect::<Vec<_>>(),
    )?;
    let predicate = if filters.as_array().is_some_and(Vec::is_empty) {
        "true".to_owned()
    } else {
        crate::table_query::predicate("data", "$8")
    };
    let order = if q.sort.as_deref().unwrap_or_default().is_empty() {
        "stable_key".to_owned()
    } else {
        format!(
            "{},stable_key",
            crate::table_query::order("data", "$9", q.direction.as_deref())
        )
    };
    // Explicit parameter types also cover report modes that do not use every input.
    let identity = if matches!(
        q.kind.as_str(),
        "daily-users" | "user-authority" | "guest-access"
    ) && !export
    {
        " || jsonb_build_object('__user_id',data->'user_id')"
    } else if q.kind == "portfolio-ownership" && !export {
        " || jsonb_build_object('__asset_id',data->'asset_id','__owner_id',data->'owner_id','__owner_type',data->'owner_type')"
    } else if q.kind == "upn-impact" && !export {
        " || jsonb_build_object('__user_id',data->'user_id','__app_id',data->'service_principal_id')"
    } else if q.kind == "migration-readiness" && !export {
        " || jsonb_build_object('__user_id',data->'user_id','__source_workspace',data->'source_workspace','__destination_user_id',data->'destination_user_id','__destination_workspace',data->'destination_workspace')"
    } else {
        ""
    };
    let query=format!("WITH inputs AS (SELECT $1::text,$2::text,$3::text,$4::text[],$5::text,$6::text[],$7::text,$8::jsonb,$9::text,$13::text), report AS ({base}) SELECT (SELECT jsonb_object_agg(k,data->k) FROM unnest($12::text[]) k){identity} AS data FROM report WHERE {predicate} ORDER BY {order} LIMIT $11 OFFSET $10");
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SET TRANSACTION ISOLATION LEVEL REPEATABLE READ READ ONLY",
    ))
    .execute(&mut *tx)
    .await?;
    // Bound report work even when the browser or upstream proxy disconnects.
    sqlx::query(&crate::tenants::sql("SET LOCAL statement_timeout = '30s'"))
        .execute(&mut *tx)
        .await?;
    if matches!(q.kind.as_str(), "migration-readiness" | "upn-impact") {
        // JSON collection estimates can select repeated nested scans and costly
        // JIT compilation. Keep this verified plan strategy local to impact reads.
        for setting in ["SET LOCAL enable_nestloop = off", "SET LOCAL jit = off"] {
            sqlx::query(&crate::tenants::sql(setting))
                .execute(&mut *tx)
                .await?;
        }
    }
    let sql = if export {
        format!("DECLARE insights_export NO SCROLL CURSOR FOR {query}")
    } else {
        query
    };

    let event_sql = crate::tenants::sql(&sql);
    let query = sqlx::query(&event_sql)
        .bind(&directory)
        .bind(&q.from)
        .bind(&q.to)
        .bind(ids)
        .bind(outcome)
        .bind(path)
        .bind(q.value.unwrap_or_default())
        .bind(filters)
        .bind(q.sort.unwrap_or_default())
        .bind(if export { 0 } else { (page - 1) * size })
        .bind(if export { None } else { Some(size + 1) })
        .bind(&columns)
        .bind(
            tenants::current()
                .map(|t| t.code)
                .unwrap_or_else(|| "DSUS".into()),
        );
    if export {
        query.execute(&mut *tx).await?;
        return Ok(crate::insights::csv_response(
            tx,
            columns,
            q.report_name.as_deref().unwrap_or(&q.kind),
        ));
    }
    let rows = query.fetch_all(&mut *tx).await.map_err(|error| {
        if error.as_database_error().and_then(|e| e.code()).as_deref() == Some("57014") {
            invalid("Report exceeded the 30-second query limit. Narrow the date range or filters and retry.")
        } else {
            error.into()
        }
    })?;
    let more = rows.len() > size as usize;
    let rows: Vec<Value> = rows
        .into_iter()
        .take(size as usize)
        .map(|r| r.get("data"))
        .collect();
    tx.commit().await?;
    Ok(Json(json!({"rows":rows,"columns":columns,"schema":schema,"has_more":more,"page":page,"page_size":size,"scope":scope})).into_response())
}
pub async fn report(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Report>,
) -> ApiResult<Response> {
    run(app, h, q, false).await
}
pub async fn export(
    State(app): State<App>,
    h: HeaderMap,
    Query(q): Query<Report>,
) -> ApiResult<Response> {
    run(app, h, q, true).await
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn schema_and_batch_bounds() {
        let schema = vec!["Name".into(), "Details".into()];
        assert_eq!(
            selected_columns(&schema, Some("[\"Name\"]")).unwrap(),
            vec!["Name"]
        );
        for s in ["[]", "[\"Name\",\"Name\"]", "[\"secret\"]"] {
            assert!(selected_columns(&schema, Some(s)).is_err());
        }
        assert_eq!(page_size(None).unwrap(), 50);
        assert!(page_size(Some(10000)).is_err());
        assert!(!filename("DSUS", "report\r\n/evil", "csv").contains('/'));
    }
}
