//! Read-only migration and UPN scenarios over accepted, scoped evidence.
use crate::{invalid, tenants, ApiResult, App};
use axum::http::HeaderMap;

pub async fn definition(app: &App, h: &HeaderMap, kind: &str) -> ApiResult<String> {
    if tenants::current().is_some() {
        return Err(invalid(
            "Select Datasite (DSUS) for these integration impact reports.",
        ));
    }
    crate::insights::require(app, h, "users").await?;
    let accepted_users = "SELECT EXISTS(SELECT 1 FROM source_documents WHERE id='users' AND metadata->>'collection_status'='Complete')";
    let ready: bool = sqlx::query_scalar(&crate::tenants::sql(accepted_users))
        .fetch_one(&app.pool)
        .await?;
    if !ready {
        return Err(invalid(
            "Collect DSUS directory users before generating this report.",
        ));
    }
    let root = "SELECT 'DSUS'::text AS workspace,r.*,d.source_completed_at AS collected_at,d.metadata AS source_meta FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') AND ((r.source_id='users' AND r.collection='Users') OR (r.source_id IN ('enterprise','provisioning') AND r.collection='Resources') OR (r.source_id='assignments' AND r.collection='Records') OR (r.source_id='groups' AND r.collection IN ('Resources','Members')) OR (r.source_id='m365' AND r.collection='UserMetrics'))";
    // Accepted live sign-ins store canonical lowercase GUIDs; use the existing
    // user-login index rather than applying a function to its indexed value.
    let logins = "SELECT 'DSUS'::text AS workspace,r.* FROM source_documents d JOIN report_people u ON u.workspace='DSUS' JOIN source_signin_days r ON r.user_id=lower(u.id) WHERE d.id='access' AND d.metadata->>'collection_status'='Complete' AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') AND r.activity_date>=$2 AND r.activity_date<=$3";
    // Read health once per accepted source, not once per evidence row. LIMIT 1
    // keeps these existence probes bounded without materializing login history.
    let accepted_health = "SELECT 'DSUS'::text AS workspace,d.id AS source_id,d.source_completed_at AS collected_at,d.metadata AS source_meta,CASE WHEN d.id='groups' AND EXISTS(SELECT 1 FROM source_entity_current g WHERE g.source_id='groups' AND g.collection='Resources' AND g.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') AND nullif(g.data->>'MemberFetchNote','') IS NOT NULL) THEN 'Incomplete group membership' END AS member_note FROM source_documents d JOIN LATERAL (SELECT 1 FROM source_entity_current r WHERE r.source_id=d.id AND r.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') AND ((r.source_id='users' AND r.collection='Users') OR (r.source_id IN ('enterprise','provisioning') AND r.collection='Resources') OR (r.source_id='assignments' AND r.collection='Records') OR (r.source_id='groups' AND r.collection IN ('Resources','Members')) OR (r.source_id='m365' AND r.collection='UserMetrics') ) UNION ALL SELECT 1 FROM source_signin_days a WHERE d.id='access' AND a.tenant_id=COALESCE(d.metadata->>'TenantCode',d.metadata->>'tenant_id') AND a.activity_date>=$2 AND a.activity_date<=$3 LIMIT 1) found ON true WHERE d.metadata->>'collection_status'='Complete' AND d.id IN ('users','enterprise','provisioning','assignments','groups','m365','access')";
    let mut login_sql = logins.to_owned();
    let mut health_sql = accepted_health.to_owned();
    let evidence = if matches!(kind, "migration-readiness" | "migration-summary") {
        crate::permissions::require(app, h, "integration.read").await?;
        let target = tenants::accessible(app, h, "VALU8", false).await?;
        let event_sql = tenants::scoped_sql(&target, accepted_users);
        let ready: bool = sqlx::query_scalar(&event_sql).fetch_one(&app.pool).await?;
        if !ready {
            return Err(invalid(
                "Collect VALU8 directory users before generating this report.",
            ));
        }
        let target_sql =
            tenants::scoped_sql(&target, &root.replace("'DSUS'::text", "'VALU8'::text"));
        login_sql = format!(
            "{logins} UNION ALL {}",
            tenants::scoped_sql(&target, &logins.replace("'DSUS'::text", "'VALU8'::text"))
        );
        health_sql = format!(
            "{accepted_health} UNION ALL {}",
            tenants::scoped_sql(
                &target,
                &accepted_health.replace("'DSUS'::text", "'VALU8'::text")
            )
        );
        format!("{root} UNION ALL {target_sql}")
    } else {
        root.to_owned()
    };
    let body = if matches!(kind, "migration-readiness" | "migration-summary") {
        if kind == "migration-summary" {
            include_str!("insights_migration_summary.sql")
        } else {
            include_str!("insights_migration_readiness.sql")
        }
    } else {
        include_str!("insights_upn_impact.sql")
    };
    let report_people = if matches!(kind, "migration-readiness" | "migration-summary") {
        "SELECT * FROM people WHERE workspace='VALU8' OR (workspace='DSUS' AND id IN (SELECT d.id FROM people s JOIN people d ON d.workspace='DSUS' AND d.upn_key=nullif(s.upn_key,'') WHERE s.workspace='VALU8' UNION SELECT d.id FROM people s JOIN people d ON d.workspace='DSUS' AND d.mail_key=nullif(s.mail_key,'') WHERE s.workspace='VALU8' UNION SELECT d.id FROM people s JOIN people d ON d.workspace='DSUS' AND d.name_key=nullif(s.name_key,'') WHERE s.workspace='VALU8' UNION SELECT destination_user_id::text FROM tenant_integration_user_mappings WHERE tenant_code='VALU8'))"
    } else {
        "SELECT * FROM people WHERE workspace='DSUS' AND lower(split_part(trim(data->>'UserPrincipalName'),'@',2)) IN ('blueflame.ai','grata.com')"
    };
    let mapping = if matches!(kind, "migration-readiness" | "migration-summary") {
        include_str!("insights_migration_mappings.sql")
    } else {
        ""
    };
    Ok(format!(
        "WITH evidence AS NOT MATERIALIZED ({evidence}), accepted_health AS ({health_sql}), {} {mapping} {body}",
        include_str!("insights_impact_facts.sql")
            .replace("__REPORT_PEOPLE__", report_people)
            .replace("__LOGIN_SQL__", &login_sql)
    ))
}
