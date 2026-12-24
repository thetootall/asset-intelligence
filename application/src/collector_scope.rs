//! Versioned native scope. A run owns its snapshot; saved settings affect only future runs.
use crate::{invalid, ApiError, ApiResult, App};
use anyhow::{ensure, Context, Result};
use axum::{
    extract::{Path, State},
    http::{HeaderMap, StatusCode},
    Json,
};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::{PgConnection, PgPool};
use std::collections::BTreeSet;
use uuid::Uuid;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Scope {
    pub schema_version: u32,
    pub source_id: String,
    pub settings: Value,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub api_calls: Option<crate::connector_calls::Calls>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub graph_relationships: Option<Vec<crate::collection_enrichment::relationships::Recipe>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub registration_relationships:
        Option<Vec<crate::collection_enrichment::relationships::Recipe>>,
}

pub fn defaults(source: &str) -> Scope {
    Scope {
        schema_version: 1,
        source_id: source.into(),
        graph_relationships: crate::collection_enrichment::relationships::defaults(source),
        registration_relationships: (source == "enterprise").then(|| {
            crate::collection_enrichment::relationships::defaults("application_registrations")
                .unwrap_or_default()
        }),
        api_calls: (source != crate::jamf::SOURCE)
            .then(|| crate::connector_calls::defaults(source)),
        settings: match source {
            crate::defender::ENDPOINT => {
                json!({"domains":null,"window":crate::collector_window::QueryWindow::default()})
            }
            "m365" => json!({"periods":["D7"]}),
            _ if crate::collector_window::horizon(source).is_some() => {
                json!({"window":crate::collector_window::QueryWindow::default()})
            }
            _ => json!({}),
        },
    }
}

pub fn supported(source: &str) -> bool {
    crate::collection_contract::contracts()
        .iter()
        .any(|c| c["id"] == source)
}

impl Scope {
    pub fn validate(mut self, source: &str) -> Result<Self> {
        if matches!(source, "assignments" | "provisioning") {
            if let Some(calls) = &mut self.api_calls {
                let mut snapshot = serde_json::to_value(&*calls)?;
                crate::connector_calls::restore_service_principal_inventory(source, &mut snapshot);
                *calls = serde_json::from_value(snapshot)?;
            }
        }
        if let Some(recipes) = &self.graph_relationships {
            crate::collection_enrichment::relationships::validate(source, recipes)?;
        }
        if let Some(recipes) = &self.registration_relationships {
            ensure!(
                source == "enterprise",
                "Registration relationships belong to enterprise"
            );
            crate::collection_enrichment::relationships::validate(
                "application_registrations",
                recipes,
            )?;
        }
        if let Some(calls) = &self.api_calls {
            ensure!(
                source != crate::jamf::SOURCE,
                "Edit API calls in the Jamf connection profile"
            );
            crate::connector_calls::validate(source, calls)?;
        }
        ensure!(
            supported(source) && self.source_id == source && self.schema_version == 1,
            "Unsupported collector profile or schema version"
        );
        ensure!(
            self.settings.is_object(),
            "Collector settings must be a JSON object"
        );
        match source {
            crate::defender::ENDPOINT => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct Endpoint {
                    domains: Option<Vec<String>>,
                    #[serde(default)]
                    window: crate::collector_window::QueryWindow,
                }
                let scope: Endpoint = serde_json::from_value(self.settings)?;
                let domains = scope.domains.map(|domains| -> Result<Vec<String>> {
                    ensure!(!domains.is_empty() && domains.len() <= 5000, "Select 1–5,000 DNS domains, or null for the existing catalog selection");
                    let mut result = BTreeSet::new();
                    for domain in domains {
                        let domain = domain.to_ascii_lowercase();
                        ensure!(domain.len() <= 253 && domain.contains('.') && domain.split('.').all(|label|
                            !label.is_empty() && label.len() <= 63 && !label.starts_with('-') && !label.ends_with('-')
                            && label.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
                            && domain.parse::<std::net::IpAddr>().is_err(),
                            "Use DNS domains only, without URLs, wildcards, credentials or query text");
                        ensure!(result.insert(domain), "Duplicate domain");
                    }
                    Ok(result.into_iter().collect())
                }).transpose()?;
                scope.window.validate_for(source)?;
                self.settings = json!({"domains":domains,"window":scope.window});
            }
            "m365" => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct M365 { periods: Vec<String> }
                let scope: M365 = serde_json::from_value(self.settings)?;
                let mut periods = crate::m365_snapshots::requested_periods(Some(&scope.periods))?;
                periods.sort();
                self.settings = json!({"periods":periods});
            }
            _ if crate::collector_window::horizon(source).is_some() => {
                #[derive(Deserialize)]
                #[serde(deny_unknown_fields)]
                struct EventScope {
                    #[serde(default)]
                    window: crate::collector_window::QueryWindow,
                }
                let scope: EventScope = serde_json::from_value(self.settings)?;
                scope.window.validate_for(source)?;
                self.settings = json!({"window":scope.window});
            }
            _ => ensure!(self.settings.as_object().is_some_and(|s| s.is_empty()),
                "This collector uses its existing fixed collection contract; edit its connection or source-specific configuration profile"),
        }
        Ok(self)
    }
}

pub async fn current(connection: &mut PgConnection, source: &str) -> Result<Value, sqlx::Error> {
    let mut value: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'scope',scope) FROM collector_scope_settings WHERE source_id=$1"))
        .bind(source).fetch_optional(connection).await?.unwrap_or_else(||json!({"version":0,"scope":defaults(source)}));
    if source != crate::jamf::SOURCE && value["scope"]["api_calls"].is_null() {
        value["scope"]["api_calls"] = json!(crate::connector_calls::defaults(source));
    }
    if value["scope"].get("graph_relationships").is_none() {
        if let Some(recipes) = crate::collection_enrichment::relationships::defaults(source) {
            value["scope"]["graph_relationships"] = json!(recipes);
        }
    }
    if source == "enterprise" && value["scope"].get("registration_relationships").is_none() {
        value["scope"]["registration_relationships"] =
            json!(defaults(source).registration_relationships);
    }
    if let Some(calls) = value["scope"].get_mut("api_calls") {
        crate::connector_calls::restore_service_principal_inventory(source, calls);
    }
    if crate::collector_window::horizon(source).is_some()
        && value["scope"]["settings"].get("window").is_none()
    {
        value["scope"]["settings"]["window"] =
            json!(crate::collector_window::QueryWindow::default());
    }
    Ok(value)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Change {
    pub version: i64,
    pub scope: Scope,
}

pub async fn get(
    State(app): State<App>,
    headers: HeaderMap,
    Path(source): Path<String>,
) -> ApiResult<Json<Value>> {
    crate::permissions::require(&app, &headers, "collection.read").await?;
    if !supported(&source) {
        return Err(invalid("Unsupported collector profile"));
    }
    Ok(Json(
        current(&mut *app.pool.acquire().await?, &source).await?,
    ))
}

pub async fn save(
    State(app): State<App>,
    headers: HeaderMap,
    Path(source): Path<String>,
    Json(change): Json<Change>,
) -> ApiResult<Json<Value>> {
    let user = crate::collector_editor::authorize(&app, &headers).await?;
    let mut scope = change
        .scope
        .validate(&source)
        .map_err(|e| invalid(&e.to_string()))?;
    if change.version < 0 {
        return Err(invalid("Invalid scope version"));
    }
    let mut tx = app.pool.begin().await?;
    sqlx::query(&crate::tenants::sql(
        "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
    ))
    .bind(crate::collection_schedule::key("collector-scope", &source))
    .execute(&mut *tx)
    .await?;
    let before = current(&mut tx, &source).await?;
    if before["version"] != change.version {
        return Err(ApiError(
            StatusCode::CONFLICT,
            "Collector scope changed. Reload before saving.".into(),
        ));
    }
    if scope.api_calls.is_none() && source != crate::jamf::SOURCE {
        scope.api_calls = Some(
            serde_json::from_value(before["scope"]["api_calls"].clone())
                .map_err(|e| invalid(&e.to_string()))?,
        );
    }
    if scope.graph_relationships.is_none() {
        scope.graph_relationships =
            serde_json::from_value(before["scope"]["graph_relationships"].clone())
                .map_err(|e| invalid(&e.to_string()))?;
    }
    if scope.registration_relationships.is_none() {
        scope.registration_relationships =
            serde_json::from_value(before["scope"]["registration_relationships"].clone())
                .map_err(|e| invalid(&e.to_string()))?;
    }
    let version = change.version + 1;
    sqlx::query(&crate::tenants::sql("INSERT INTO collector_scope_settings(source_id,version,scope,updated_by) VALUES($1,$2,$3,$4) ON CONFLICT(source_id) DO UPDATE SET version=EXCLUDED.version,scope=EXCLUDED.scope,updated_by=EXCLUDED.updated_by,updated_at=now()"))
        .bind(&source).bind(version).bind(json!(scope)).bind(&user.name).execute(&mut *tx).await?;
    sqlx::query(&crate::tenants::sql("INSERT INTO audit(entity_type,entity_id,actor,action,before_data,after_data) VALUES('collector-scope',$1,$2,'Save collector scope',$3,$4)"))
        .bind(&source).bind(&user.name).bind(before).bind(json!({"version":version,"scope":scope})).execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(Json(json!({"saved":true,"version":version})))
}

/// The creation transaction and configuration saves share locks, including first writes.
pub async fn freeze(connection: &mut PgConnection, sources: &BTreeSet<String>) -> Result<Value> {
    let mut result = serde_json::Map::new();
    // Hold the existing selection writer lock until the queue transaction commits.
    crate::shadow_ai::lock_selection(connection).await?;
    for source in sources.iter().filter(|s| supported(s)) {
        sqlx::query(&crate::tenants::sql(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        ))
        .bind(crate::collection_schedule::key("collector-scope", source))
        .execute(&mut *connection)
        .await?;
        let mut value = current(connection, source).await?;
        let scope: Scope = serde_json::from_value(value["scope"].clone())?;
        scope.validate(source)?;
        value["contract"] = crate::service::contracts()
            .into_iter()
            .find(|c| c["id"] == *source)
            .unwrap_or(Value::Null);
        value["connection"]=sqlx::query_scalar::<_,Value>(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'enabled',enabled,'freshness_hours',freshness_hours) FROM source_connections WHERE id=$1"))
            .bind(source).fetch_optional(&mut *connection).await?.unwrap_or(Value::Null);
        if crate::defender::is_source(source) || source == crate::entra_devices::SOURCE {
            value["selection"] = crate::shadow_ai::selection(connection).await?;
        }
        result.insert(source.clone(), value);
    }
    if sources.contains(crate::jamf::SOURCE) {
        sqlx::query(&crate::tenants::sql(
            "SELECT pg_advisory_xact_lock(hashtextextended($1,0))",
        ))
        .bind(crate::collection_schedule::key("configuration", "jamf"))
        .execute(&mut *connection)
        .await?;
        let mut saved: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('version',version,'configuration',config) FROM jamf_configuration WHERE id"))
            .fetch_one(&mut *connection).await?;
        saved["configuration"] = crate::connector_calls::expand_configuration(
            crate::jamf::SOURCE,
            saved["configuration"].clone(),
        );
        let config: crate::jamf::Config = serde_json::from_value(saved["configuration"].clone())?;
        config.validate()?;
        ensure!(config.enabled, "Jamf is disabled");
        result
            .get_mut(crate::jamf::SOURCE)
            .context("Jamf scope missing")?["connector"] = saved;
    }
    Ok(Value::Object(result))
}

fn legacy_defaults(source: &str) -> Scope {
    let mut scope = defaults(source);
    scope.graph_relationships = None;
    scope.registration_relationships = None;
    if let Some(calls) = scope.api_calls.as_mut() {
        if matches!(source, "users" | "groups") {
            calls.remove(&format!("{source}.directory_audit"));
        }
    }
    scope
}

pub async fn run_scope(pool: &PgPool, run: Uuid, source: &str) -> Result<Value> {
    let saved = crate::job_configuration::load(pool, run).await?.profiles;
    // Legacy jobs must never adopt settings saved after they were queued.
    Ok(saved
        .get(source)
        .cloned()
        .unwrap_or_else(|| json!({"version":0,"scope":legacy_defaults(source),"legacy":true})))
}

pub async fn jamf_run_config(pool: &PgPool, run: Uuid) -> Result<crate::jamf::Config> {
    let saved = run_scope(pool, run, crate::jamf::SOURCE).await?;
    if saved["legacy"] == true {
        return Ok(crate::jamf_service::configuration(pool).await?.0);
    }
    let config: crate::jamf::Config =
        serde_json::from_value(saved["connector"]["configuration"].clone())?;
    config.validate()?;
    Ok(config)
}

/// Metadata-only coverage evaluation; never reads historical evidence payloads.
pub async fn compatibility(pool: &PgPool, source: &str, scope: &Scope) -> Result<Value> {
    if source != crate::defender::ENDPOINT {
        return Ok(
            json!({"status":"Source-specific checkpoint validation","note":"Existing publication and resume checks remain authoritative."}),
        );
    }
    let domains = &scope.settings["domains"];
    if domains.is_null() {
        return Ok(
            json!({"status":"Catalog selection","note":"Domains resolve from the run's frozen app selection and prerequisite catalog when its plan is created. Only exactly matching accepted intervals can be reused."}),
        );
    }
    let coverage: Value = sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('matching_intervals',count(*) FILTER(WHERE i.metadata->'Domains'=$1),'incompatible_intervals',count(*) FILTER(WHERE i.metadata->'Domains' IS DISTINCT FROM $1),'matching_coverage_end',max(i.metadata->>'WindowEnd') FILTER(WHERE i.metadata->'Domains'=$1)) FROM source_interval_index i JOIN source_documents d ON d.id=i.source_id WHERE i.source_id='defender_endpoint' AND i.retired_at IS NULL AND d.metadata->>'collection_status'='Complete' AND d.metadata->>'tenant_id'=i.tenant_id"))
        .bind(domains).fetch_one(pool).await?;
    Ok(
        json!({"status":if coverage["matching_intervals"] == 0 {"Backfill required"} else {"Matching coverage available; query uncovered intervals"},"coverage":coverage,"note":"Only the identical normalized domain set is reusable. New scope queries available gaps within the upstream 30-day window; older unavailable coverage remains a gap. Saving retains accepted evidence."}),
    )
}

#[cfg(test)]
mod tests {
    #[test]
    fn legacy_defaults_do_not_acquire_new_optional_reads() {
        for source in ["enterprise", "groups", "users"] {
            let old = super::legacy_defaults(source);
            assert!(old.graph_relationships.is_none());
            assert!(old.registration_relationships.is_none());
            assert!(!old
                .api_calls
                .unwrap()
                .contains_key(&format!("{source}.directory_audit")));
        }
        assert!(super::defaults("enterprise")
            .registration_relationships
            .is_some());
    }
    use super::*;
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn collector_scope_legacy_migration() -> Result<()> {
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            let mut initial = sqlx::migrate!("./migrations");
            initial.migrations = initial.iter().filter(|m| m.version < 82).cloned().collect::<Vec<_>>().into();
            initial.run(&pool).await?;
            let run = Uuid::new_v4();
            let config = crate::jamf::tests::config();
            sqlx::query(&crate::tenants::sql("INSERT INTO jamf_configuration(id,config,version,updated_by) VALUES(true,$1,7,'fixture')")).bind(json!(config)).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.runs(id,actor,sources,requested_sources,status,m365_periods) VALUES($1,'fixture','[\"jamf_devices\",\"m365\",\"defender_endpoint\"]','[\"jamf_devices\",\"m365\",\"defender_endpoint\"]','Failed','[\"D30\"]')")).bind(run).execute(&pool).await?;
            let selected=json!({"version":8,"app_ids":["fixture"],"categories":[]});
            sqlx::query(&crate::tenants::sql("INSERT INTO platform_defender_run_scopes(workspace,run_id,selection) VALUES('DSUS',$1,$2)")).bind(run).bind(&selected).execute(&pool).await?;
            crate::jamf_service::freeze(&pool,run,&config).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO source_ingestion_runs(id,source_label,actor,kind,status) VALUES('legacy-import','Fixture','fixture','Source ingestion','Running')")).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO platform_tenants(id,code,name,directory_id,client_id,status,created_by) VALUES($1,'ACME','Fixture',$2,$3,'Ready','fixture')")).bind(Uuid::new_v4()).bind(Uuid::new_v4()).bind(Uuid::new_v4()).execute(&pool).await?;
            sqlx::raw_sql(&crate::tenants::sql("CREATE TABLE collection.acme_runs (LIKE collection.runs INCLUDING ALL); CREATE TABLE acme_source_ingestion_runs (LIKE source_ingestion_runs INCLUDING ALL); CREATE TABLE acme_jamf_configuration (LIKE jamf_configuration INCLUDING ALL); INSERT INTO collection.acme_runs SELECT * FROM collection.runs; INSERT INTO acme_source_ingestion_runs SELECT * FROM source_ingestion_runs; INSERT INTO acme_jamf_configuration SELECT * FROM jamf_configuration;")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let saved=crate::job_configuration::load(&pool,run).await?;
            assert!(saved.legacy);assert_eq!(saved.m365_periods,vec!["D30"]);
            assert_eq!(saved.profiles["defender_endpoint"]["selection"],selected);
            assert_eq!(json!(jamf_run_config(&pool,run).await?),json!(config));
            let mut newer=json!(config);newer["site_ids"]=json!(["12"]);
            sqlx::query(&crate::tenants::sql("UPDATE jamf_configuration SET config=$1,version=8 WHERE id")).bind(newer).execute(&pool).await?;
            assert_eq!(json!(jamf_run_config(&pool,run).await?),json!(config));
            crate::jamf_service::freeze(&pool,run,&jamf_run_config(&pool,run).await?).await?;
            let import:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT jsonb_build_object('status',status,'configuration',configuration) FROM source_ingestion_runs WHERE id='legacy-import'")).fetch_one(&pool).await?;
            assert_eq!(import["status"],"Running");assert_eq!(import["configuration"]["legacy"],true);
            // Format migration cannot reconstruct historical definitions that were never retained.
            assert!(import["configuration"].get("definition").is_none());
            let isolated:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT configuration FROM collection.acme_runs WHERE id=$1")).bind(run).fetch_one(&pool).await?;
            assert_eq!(isolated["schema_version"],1);assert_eq!(isolated["profiles"]["jamf_devices"]["connector"]["version"],7);
            let created:bool=sqlx::query_scalar(&crate::tenants::sql("SELECT to_regclass('acme_collector_scope_settings') IS NOT NULL")).fetch_one(&pool).await?;
            assert!(created);
            Ok(())
        }).await
    }
    #[tokio::test]
    #[ignore = "requires disposable SAM_INCREMENTAL_TEST_DATABASE_URL"]
    async fn collector_scope_lifecycle() -> Result<()> {
        use crate::collector_editor::tests::{headers, http};
        crate::schema_bootstrap::test_database(|pool| async move {
            sqlx::query(&crate::tenants::sql("CREATE SCHEMA collection")).execute(&pool).await?;
            crate::schema_bootstrap::run_migrations(&pool).await?;
            let app=App{pool:pool.clone(),auth:"proxy".into(),read_only:false,source_root:None};
            let source=crate::defender::ENDPOINT;
            let path=format!("/service/api/collector-scopes/{source}");
            let scope=json!({"schema_version":1,"source_id":source,"settings":{"domains":["old.example"]}});
            let change=json!({"version":0,"scope":scope});
            assert_eq!(http(&app,headers(true),"PUT",&path,change.clone()).await.0,StatusCode::FORBIDDEN);
            sqlx::query(&crate::tenants::sql("INSERT INTO permission_policies(subject_type,subject,permissions,updated_by) VALUES('user','editor@example.invalid','[\"collection.read\",\"collection.sources.edit\"]','fixture')")).execute(&pool).await?;
            assert_eq!(http(&app,headers(false),"PUT",&path,change.clone()).await.0,StatusCode::OK);
            assert_eq!(http(&app,headers(false),"PUT",&path,change).await.0,StatusCode::CONFLICT);
            let counts:(i64,i64,i64)=sqlx::query_as(&crate::tenants::sql("SELECT (SELECT count(*) FROM collection.runs),(SELECT count(*) FROM source_records),(SELECT count(*) FROM audit WHERE entity_type='collector-scope')")).fetch_one(&pool).await?;
            assert_eq!(counts,(0,0,1));
            let tenant="22222222-2222-4222-8222-222222222222";
            for contract in crate::collection_contract::contracts() {
                let id=contract["id"].as_str().unwrap();
                sqlx::query(&crate::tenants::sql("INSERT INTO source_connections(id,label,kind,enabled,freshness_hours) VALUES($1,$1,$1,true,24)")).bind(id).execute(&pool).await?;
                sqlx::query(&crate::tenants::sql("INSERT INTO source_documents(id,label,kind,sha256,metadata) VALUES($1,$1,$1,'fixture',$2)")).bind(id).bind(json!({"tenant_id":tenant,"collection_status":"Complete","collection_contract_version":crate::collection_contract::VERSION})).execute(&pool).await?;
            }
            let run=crate::delta::enqueue(&pool,&[source.into()],"fixture").await?;
            let frozen=crate::job_configuration::load(&pool,run).await?;
            assert!(!frozen.legacy);assert_eq!(frozen.profiles[source]["version"],1);
            // Save a later version while this run owns staged work and is active.
            sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Running' WHERE id=$1")).bind(run).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO collection.partitions(run_id,source_id,object_id,sha256) VALUES($1,$2,'retained-day','retained-hash')")).bind(run).bind(source).execute(&pool).await?;
            let newer=json!({"version":1,"scope":{"schema_version":1,"source_id":source,"settings":{"domains":["new.example"]}}});
            let preview=http(&app,headers(false),"POST",&format!("/service/api/configuration-profiles/{source}/preview"),json!({"kind":"collection scope","version":1,"configuration":newer["scope"]})).await;
            assert_eq!(preview.0,StatusCode::OK,"{}",preview.1);
            assert_eq!(preview.1["compatibility"]["status"],"Backfill required");
            assert_eq!(preview.1["changes"][0]["path"],"/settings/domains");
            assert_eq!(http(&app,headers(false),"PUT",&path,newer).await.0,StatusCode::OK);
            assert_eq!(json!(crate::job_configuration::load(&pool,run).await?),json!(frozen));
            sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Failed' WHERE id=$1")).bind(run).execute(&pool).await?;
            assert_eq!(http(&app,headers(true),"POST",&format!("/api/collection/jobs/{run}/resume"),json!({})).await.0,StatusCode::ACCEPTED);
            assert_eq!(json!(crate::job_configuration::load(&pool,run).await?),json!(frozen));
            let retained:String=sqlx::query_scalar(&crate::tenants::sql("SELECT sha256 FROM collection.partitions WHERE run_id=$1 AND source_id=$2 AND object_id='retained-day'")).bind(run).bind(source).fetch_one(&pool).await?;
            assert_eq!(retained,"retained-hash");
            let next=crate::delta::enqueue(&pool,&[source.into()],"fixture").await?;
            assert_eq!(crate::job_configuration::load(&pool,next).await?.profiles[source]["version"],2);
            let mut graph=crate::graph::Graph::fixture("http://127.0.0.1:1".into())?;
            let inputs=crate::collection_contract::Inputs{
                rows:std::collections::BTreeMap::from([(crate::defender::CLOUD.into(),std::collections::BTreeMap::from([(crate::defender::MANIFEST.into(),json!({"Kind":"Manifest"}))]))]),
                versions:json!({crate::defender::CLOUD:"fixture"}),..Default::default()
            };
            let old_plan=crate::defender::plan(&mut graph,&pool,run,source,&inputs,tenant).await?;
            let next_plan=crate::defender::plan(&mut graph,&pool,next,source,&inputs,tenant).await?;
            assert_eq!(old_plan["Records"][crate::defender::MANIFEST]["Domains"],json!(["old.example"]));
            assert_eq!(next_plan["Records"][crate::defender::MANIFEST]["Domains"],json!(["new.example"]));
            // Accepted intervals for an old scope are never relabeled as new coverage.
            let end=chrono::Utc::now();let start=end-chrono::Duration::days(1);
            let accepted=vec![json!({"Id":"old-day","Kind":"Day","Domains":["old.example"],"WindowStart":start.to_rfc3339(),"WindowEnd":end.to_rfc3339(),"_ReuseHash":"hash","_ReuseGeneration":"generation"})];
            let incompatible=crate::defender::retained_intervals(start,end,&json!(["new.example"]),accepted.clone())?;
            assert!(incompatible.values().all(|v|v.get("_ReuseHash").is_none()));
            let matching=crate::defender::retained_intervals(start,end,&json!(["old.example"]),accepted)?;
            assert!(matching.values().any(|v|v["_ReuseHash"]=="hash"));
            // A scheduled reservation enters the same JSON queue; follow-ups inherit.
            let parent=crate::delta::enqueue_reserved(&pool,&[crate::defender::CLOUD.into(),source.into()],"nightly",Uuid::new_v4()).await?;
            sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET status='Succeeded' WHERE id=$1")).bind(parent).execute(&pool).await?;
            let child=crate::enhancements::next(&pool).await?.context("Follow-up missing")?;
            assert_eq!(crate::job_configuration::load(&pool,child).await?.profiles[source],crate::job_configuration::load(&pool,parent).await?.profiles[source]);
            // Full Jamf configurations survive queueing and later edits.
            let jamf=crate::jamf::tests::config();
            sqlx::query(&crate::tenants::sql("INSERT INTO jamf_configuration(id,config,version,updated_by) VALUES(true,$1,7,'fixture')")).bind(json!(jamf)).execute(&pool).await?;
            let jamf_run=crate::delta::enqueue(&pool,&[crate::jamf::SOURCE.into()],"fixture").await?;
            let mut updated=json!(jamf);updated["site_ids"]=json!(["12"]);
            assert_eq!(http(&app,headers(false),"PUT","/service/api/jamf",json!({"version":7,"config":updated})).await.0,StatusCode::OK);
            assert_eq!(json!(jamf_run_config(&pool,jamf_run).await?),crate::connector_calls::expand_configuration(crate::jamf::SOURCE,json!(jamf)));
            assert_eq!(jamf_run_config(&pool,jamf_run).await?.fingerprint(),jamf.fingerprint());
            let m365_scope=json!({"schema_version":1,"source_id":"m365","settings":{"periods":["D90","D30"]}});
            assert_eq!(http(&app,headers(false),"PUT","/service/api/collector-scopes/m365",json!({"version":0,"scope":m365_scope})).await.0,StatusCode::OK);
            let m365_run=crate::delta::enqueue(&pool,&["m365".into()],"fixture").await?;
            assert_eq!(crate::job_configuration::load(&pool,m365_run).await?.m365_periods,vec!["D30","D90"]);
            // Full nested schemas are returned unchanged; the generic editor must not flatten layouts.
            let catalog=json!({"sheet":"Inventory","input_schema":{"SchemaVersion":"1.0","Version":"3","Layouts":[{"Id":"four-section","Sections":[{"Fields":["Name","Owner"]}]},{"Id":"modern"},{"Id":"legacy"}]},"rules":null,"overrides":null});
            sqlx::query(&crate::tenants::sql("INSERT INTO platform_ingestion_setups(workspace,source_id,version,mode,actor,input_config) VALUES('DSUS','sam',34,'static','fixture',$1)")).bind(&catalog).execute(&pool).await?;
            sqlx::query(&crate::tenants::sql("INSERT INTO permission_policies(subject_type,subject,permissions,updated_by) VALUES('user','admin@example.invalid','[\"collection.read\",\"collection.sources.edit\"]','fixture')")).execute(&pool).await?;
            let profiles=http(&app,headers(true),"GET","/service/api/configuration-profiles/sam",Value::Null).await;
            assert_eq!(profiles.0,StatusCode::OK,"{}",profiles.1);
            let inventory=profiles.1["sections"].as_array().unwrap().iter().find(|s|s["kind"]=="inventory catalog").unwrap();
            assert_eq!(inventory["version"],34);assert_eq!(inventory["configuration"],catalog);
            // A real worker's shared ingestion lock must not prevent configuration edits.
            let mut worker=pool.begin().await?;
            sqlx::query(&crate::tenants::sql("SELECT pg_advisory_xact_lock_shared(724631909)")).execute(&mut *worker).await?;
            let jira=json!({"site":"https://fixture.atlassian.net","email":"fixture@example.invalid","cloud_id":null,"filter_id":null,"jql":"project = FIXTURE","vault_name":"fixture-vault","secret_name":"fixture-reference","fields":{}});
            let saved=http(&app,headers(true),"POST","/service/api/jira",json!({"version":0,"configuration":jira})).await;
            assert_eq!(saved.0,StatusCode::OK,"{}",saved.1);
            sqlx::query(&crate::tenants::sql("INSERT INTO jira_checks(id,config_version,status,actor,completed_at) VALUES($1,1,'Passed','fixture',now())")).bind(Uuid::new_v4()).execute(&pool).await?;
            let jira_run=crate::delta::enqueue(&pool,&["svr".into()],"fixture").await?;
            let mut updated=jira.clone();updated["jql"]=json!("project = CHANGED");
            assert_eq!(http(&app,headers(true),"POST","/service/api/jira",json!({"version":1,"configuration":updated})).await.0,StatusCode::OK);
            assert_eq!(crate::job_configuration::load(&pool,jira_run).await?.profiles["svr"]["connector"]["configuration"],crate::connector_calls::expand_configuration("jira",jira));
            worker.rollback().await?;
            // Revocation, read-only and request verification remain effective.
            let mut readonly=app.clone();readonly.read_only=true;
            assert_eq!(http(&readonly,headers(false),"PUT",&path,json!({"version":2,"scope":scope})).await.0,StatusCode::FORBIDDEN);
            let mut unverified=headers(false);unverified.remove("x-requested-with");
            assert_eq!(http(&app,unverified,"PUT",&path,json!({"version":2,"scope":scope})).await.0,StatusCode::FORBIDDEN);
            sqlx::query(&crate::tenants::sql("DELETE FROM permission_policies WHERE subject='editor@example.invalid'")).execute(&pool).await?;
            assert_eq!(http(&app,headers(false),"PUT",&path,json!({"version":2,"scope":scope})).await.0,StatusCode::FORBIDDEN);
            Ok(())
        }).await
    }
    #[test]
    fn hunting_profiles_accept_only_their_shared_window_setting() {
        for source in [
            crate::peripherals::SOURCE,
            crate::binary_evidence::SOURCE,
            crate::identity_logons::SOURCE,
            crate::identity_logons::QUERIES,
        ] {
            let scope = defaults(source).validate(source).unwrap();
            assert_eq!(scope.settings["window"]["mode"], "since_last_success");
            let mut custom = scope.clone();
            custom.settings = json!({"window":{"mode":"lookback","hours":6}});
            assert_eq!(
                custom.validate(source).unwrap().settings["window"]["hours"],
                6
            );
            let mut invalid = scope;
            invalid.settings = json!({"window":{"mode":"since_last_success"},"query":"anything"});
            assert!(invalid.validate(source).is_err());
        }
        let mut fixed = defaults(crate::defender::CLOUD);
        fixed.settings = json!({"window":{"mode":"since_last_success"}});
        assert!(fixed.validate(crate::defender::CLOUD).is_err());
    }

    #[test]
    fn strict_versioned_scopes_preserve_defaults() {
        for c in crate::collection_contract::contracts() {
            let source = c["id"].as_str().unwrap();
            defaults(source).validate(source).unwrap();
        }
        let mut scope = defaults(crate::defender::ENDPOINT);
        scope.settings = json!({"domains":["B.example","a.example"]});
        assert_eq!(
            scope
                .clone()
                .validate(crate::defender::ENDPOINT)
                .unwrap()
                .settings,
            json!({"domains":["a.example","b.example"],"window":{"mode":"since_last_success"}})
        );
        for domains in [
            json!([]),
            json!(["https://a.example"]),
            json!(["*.example"]),
            json!(["a.example", "A.example"]),
            json!(["127.0.0.1"]),
            json!(["a.example/path"]),
        ] {
            scope.settings = json!({"domains":domains});
            assert!(scope.clone().validate(crate::defender::ENDPOINT).is_err());
        }
        scope.settings = json!({"domains":null,"window":{"mode":"lookback","hours":6}});
        assert!(scope.clone().validate(crate::defender::ENDPOINT).is_ok());
        for window in [
            json!({"mode":"lookback","hours":0}),
            json!({"mode":"lookback","hours":721}),
            json!({"mode":"lookback","hours":6,"from_utc":"2026-11-12T00:00:00Z"}),
            json!({"mode":"fixed","from_utc":"2026-11-12T00:00:00Z","to_utc":"2026-11-11T00:00:00Z"}),
        ] {
            scope.settings = json!({"domains":null,"window":window});
            assert!(scope.clone().validate(crate::defender::ENDPOINT).is_err());
        }
        scope.settings = json!({"domains":null,"query":"DeviceNetworkEvents"});
        assert!(scope.clone().validate(crate::defender::ENDPOINT).is_err());
        scope = defaults("users");
        scope.settings = json!({"endpoint":"https://example.com"});
        assert!(scope.validate("users").is_err());
        scope = defaults("m365");
        scope.schema_version = 2;
        assert!(scope.validate("m365").is_err());
    }
}
