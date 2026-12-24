//! Current accepted technical claims, separate from imported business facts and reviews.
use crate::collection_contract::{array, text};
use serde_json::{json, Value};
use sqlx::{PgConnection, Row};
use std::collections::{BTreeMap, BTreeSet};

pub struct Current {
    records: BTreeMap<(String, String, String), Value>,
    active: BTreeMap<(String, String), BTreeSet<String>>,
    generations: Value,
}
impl Current {
    pub async fn load(connection: &mut PgConnection) -> Result<Self, sqlx::Error> {
        Self::load_scoped(connection, None, &[]).await
    }
    pub async fn load_for_apps(
        connection: &mut PgConnection,
        tenant: &str,
        ids: &[String],
    ) -> Result<Self, sqlx::Error> {
        Self::load_scoped(connection, Some(tenant), ids).await
    }
    pub async fn load_for_portfolio(
        connection: &mut PgConnection,
        ids: &[String],
    ) -> Result<Self, sqlx::Error> {
        Self::load_scoped(connection, Some("*workspace*"), ids).await
    }
    async fn load_scoped(
        connection: &mut PgConnection,
        tenant: Option<&str>,
        ids: &[String],
    ) -> Result<Self, sqlx::Error> {
        let rows=sqlx::query(&crate::tenants::sql("SELECT r.source_id,r.tenant_id,r.object_id,CASE r.source_id WHEN 'enterprise' THEN jsonb_build_object('AppId',data->'AppId','DisplayName',data->'DisplayName','SsoType',coalesce(data->'PreferredSingleSignOnMode',data->'SsoType'),'OwnerDisplayNames',data->'OwnerDisplayNames','SamlCertificateStatus',data->'SamlCertificateStatus') WHEN 'provisioning' THEN jsonb_build_object('UserIds',data#>'{Provisioning,UserDataEnrichment,UserIds}','JobCount',data#>'{Provisioning,JobCount}') ELSE jsonb_build_object('AppId',data->'AppId','SignIns',data->'ThirtyDayInteractiveSignInCount','Window',jsonb_build_object('Start',d.metadata->'ThirtyDayWindowStartUtc','End',d.metadata->'ThirtyDayWindowEndUtc')) END AS facts FROM source_entity_current r JOIN source_documents d ON d.id=r.source_id WHERE ((r.source_id IN ('enterprise','provisioning') AND r.collection='Resources') OR (r.source_id='access' AND r.collection='Records')) AND d.metadata->>'collection_contract_version'=$1 AND d.metadata->>'collection_status'='Complete' AND ($2::text IS NULL OR (($2='*workspace*' OR r.tenant_id=$2) AND r.object_id=ANY($3)))"))
            .bind(crate::collection_contract::VERSION.to_string()).bind(tenant).bind(ids).fetch_all(&mut *connection).await?;
        let app_ids: Vec<String> = rows
            .iter()
            .filter_map(|r| {
                r.get::<Value, _>("facts")["AppId"]
                    .as_str()
                    .map(str::to_lowercase)
            })
            .collect();
        let records = rows
            .into_iter()
            .map(|r| {
                (
                    (
                        r.get("source_id"),
                        crate::tenants::workspace_key(&r.get::<String, _>("tenant_id"))
                            .to_lowercase(),
                        r.get("object_id"),
                    ),
                    r.get("facts"),
                )
            })
            .collect();
        let rows=sqlx::query(&crate::tenants::sql("SELECT DISTINCT r.tenant_id,r.app_id AS parent_id,r.user_id AS object_id FROM source_user_activity r JOIN source_documents d ON d.id='access' WHERE r.retired_at IS NULL AND d.metadata->>'UserActivityAvailable'='true' AND d.metadata->>'collection_contract_version'='2' AND d.metadata->>'collection_status'='Complete' AND r.activity_date>=left(d.metadata->>'ThirtyDayWindowStartUtc',10) AND r.activity_date<=left(d.metadata->>'ThirtyDayWindowEndUtc',10) AND r.successful_sign_in_count>0 AND ($1::text IS NULL OR (($1='*workspace*' OR r.tenant_id=$1) AND r.app_id=ANY($2)))")).bind(tenant).bind(&app_ids).fetch_all(&mut *connection).await?;
        let mut active: BTreeMap<(String, String), BTreeSet<String>> = BTreeMap::new();
        for r in rows {
            active
                .entry((
                    crate::tenants::workspace_key(&r.get::<String, _>("tenant_id")).to_lowercase(),
                    r.get("parent_id"),
                ))
                .or_default()
                .insert(r.get("object_id"));
        }
        let generations:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT coalesce(jsonb_object_agg(id,jsonb_build_object('collected_at',source_completed_at,'accepted_at',imported_at,'contract_version',metadata->'collection_contract_version','user_activity_available',metadata->'UserActivityAvailable','dependencies',metadata->'DependencyManifest')),'{}') FROM source_documents WHERE id IN ('enterprise','users','groups','assignments','provisioning','packages','governance','access')")).fetch_one(&mut *connection).await?;
        Ok(Self {
            records,
            active,
            generations,
        })
    }
    pub fn project(&self, source: &Value, management: &Value) -> Value {
        let reviewed = management["mapping_status"] == "Accepted";
        let selected = !array(management, "service_principal_ids").is_empty();
        let suppressed = management["mapping_status"] == "Rejected"
            || management["mapping_status"] == "Not applicable";
        let empty = json!({});
        let ids = array(
            if suppressed {
                &empty
            } else if reviewed || selected {
                management
            } else {
                source
            },
            "service_principal_ids",
        );
        let tenant = crate::tenants::workspace_key(text(source, "tenant")).to_lowercase();
        let mut users = BTreeSet::new();
        let mut active = BTreeSet::new();
        let mut appids = BTreeSet::new();
        let mut applications = Vec::new();
        let mut reach_complete = !ids.is_empty();
        let mut activity_complete = !ids.is_empty();
        let mut events = 0u64;
        for id in ids.iter().filter_map(Value::as_str).map(str::to_lowercase) {
            let get = |kind: &str| {
                self.records
                    .get(&(kind.to_owned(), tenant.clone(), id.clone()))
            };
            let enterprise = get("enterprise");
            let provisioning = get("provisioning");
            if let Some(p) = provisioning.filter(|p| p["UserIds"].is_array()) {
                for u in array(p, "UserIds").iter().filter_map(Value::as_str) {
                    users.insert(u.to_lowercase());
                }
            } else {
                reach_complete = false;
            }
            if let Some(a) = get("access").filter(|a| a["SignIns"].is_u64()) {
                let appid = text(a, "AppId").to_lowercase();
                if appids.insert(appid.clone()) {
                    events += a["SignIns"].as_u64().unwrap();
                    if let Some(ids) = self.active.get(&(tenant.clone(), appid)) {
                        active.extend(ids.iter().cloned());
                    }
                }
            } else {
                activity_complete = false;
            }
            applications.push(json!({"service_principal_id":id,"enterprise":enterprise,"provisioning":provisioning,"activity":get("access")}));
        }
        json!({"mapping_basis":if suppressed{"No accepted application relationship"}else if management["mapping_status"]=="Auto-resolved"{"Unique exact Entra application match"}else if reviewed{"Reviewed mapping"}else if selected{"Selected applications; mapping review pending"}else{"Source candidate mapping; requires review"},"total_users":if reach_complete{json!(users.len())}else{Value::Null},"active_users_30d":if activity_complete && self.generations["access"]["user_activity_available"]==true{json!(active.len())}else{Value::Null},"sign_ins_30d":if activity_complete{json!(events)}else{Value::Null},"applications":applications,"sources":self.generations,"note":"Accepted technical evidence is app-wide, not a business-unit allocation. Imported business facts and reviewed decisions are unchanged."})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn reviewed_mapping_wins_and_people_are_unioned_across_apps() {
        let mut current = Current {
            records: BTreeMap::new(),
            active: BTreeMap::new(),
            generations: json!({"access":{"user_activity_available":true}}),
        };
        for sp in ["one", "two"] {
            current.records.insert(
                ("provisioning".into(), "tenant".into(), sp.into()),
                json!({"UserIds":["shared","second"]}),
            );
            current.records.insert(
                ("access".into(), "tenant".into(), sp.into()),
                json!({"AppId":sp,"SignIns":5}),
            );
            current.active.insert(
                ("tenant".into(), sp.into()),
                BTreeSet::from(["shared".into()]),
            );
        }
        let source = json!({"tenant":"tenant","service_principal_ids":["unreviewed"],"business_owner":"Source owner"});
        let management = json!({"mapping_status":"Accepted","service_principal_ids":["one","two"],"business_owner":"Reviewed owner"});
        let facts = current.project(&source, &management);
        assert_eq!(facts["total_users"], 2);
        assert_eq!(facts["active_users_30d"], 1);
        assert_eq!(facts["sign_ins_30d"], 10);
        assert_eq!(source["business_owner"], "Source owner");
        assert_eq!(management["business_owner"], "Reviewed owner");
        assert!(
            current.project(&source, &json!({"mapping_status":"Unreviewed"}))["total_users"]
                .is_null()
        );
    }

    #[test]
    fn root_portfolio_code_reads_guid_keyed_collector_facts() {
        let mut current = Current {
            records: BTreeMap::new(),
            active: BTreeMap::new(),
            generations: json!({"access":{"user_activity_available":true}}),
        };
        current.records.insert(
            ("enterprise".into(), "dsus".into(), "app".into()),
            json!({"DisplayName":"15Five"}),
        );
        current.records.insert(
            ("access".into(), "dsus".into(), "app".into()),
            json!({"AppId":"app","SignIns":3}),
        );
        let source = json!({"tenant":"617c6097-e5ba-42f8-b131-11b4d05a73ca"});
        let management = json!({"mapping_status":"Auto-resolved","service_principal_ids":["app"]});
        let facts = current.project(&source, &management);
        assert_eq!(
            facts["mapping_basis"],
            "Unique exact Entra application match"
        );
        assert_eq!(facts["sign_ins_30d"], 3);
        assert_eq!(
            facts["applications"][0]["enterprise"]["DisplayName"],
            "15Five"
        );
    }
}
