//! The executable collection job contract. Scheduler columns remain compatible indexes.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sqlx::PgPool;
use uuid::Uuid;

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Configuration {
    pub schema_version: u32,
    #[serde(default)]
    pub legacy: bool,
    pub sources: Vec<String>,
    pub requested_sources: Vec<String>,
    pub m365_periods: Vec<String>,
    pub profiles: Value,
}
impl Configuration {
    pub fn new(
        sources: &[String],
        requested: &[String],
        periods: &[String],
        profiles: Value,
    ) -> Self {
        Self {
            schema_version: 1,
            legacy: false,
            sources: sources.to_vec(),
            requested_sources: requested.to_vec(),
            m365_periods: periods.to_vec(),
            profiles,
        }
    }
    pub fn validate(&self) -> Result<()> {
        ensure!(
            self.schema_version == 1 && self.profiles.is_object(),
            "Unsupported job configuration schema"
        );
        let mut seen = std::collections::BTreeSet::new();
        ensure!(
            self.sources.iter().all(|s| seen.insert(s)),
            "Duplicate job source"
        );
        crate::m365_snapshots::requested_periods(Some(&self.m365_periods))?;
        if !self.legacy {
            for source in &self.sources {
                let profile = &self.profiles[source];
                ensure!(
                    profile["version"].as_i64().is_some_and(|v| v >= 0),
                    "Job profile version missing: {source}"
                );
                if crate::collector_scope::supported(source) {
                    let scope: crate::collector_scope::Scope =
                        serde_json::from_value(profile["scope"].clone())?;
                    scope.validate(source)?;
                }
            }
        }
        Ok(())
    }
}
pub async fn load(pool: &PgPool, run: Uuid) -> Result<Configuration> {
    let value:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT CASE WHEN configuration='{}'::jsonb THEN jsonb_build_object('schema_version',1,'legacy',true,'sources',sources,'requested_sources',requested_sources,'m365_periods',m365_periods,'profiles',collector_scopes) ELSE configuration END FROM collection.runs WHERE id=$1"))
        .bind(run).fetch_one(pool).await?;
    let config: Configuration = serde_json::from_value(value)?;
    config.validate()?;
    Ok(config)
}
/// Job visibility must not grant the administrator-only Jira configuration access.
pub fn redact_jira(run: &mut Value) {
    for path in ["/configuration/profiles", "/collector_scopes"] {
        if let Some(profiles) = run.pointer_mut(path).and_then(Value::as_object_mut) {
            for source in ["svr", "sdhc_guests"] {
                if let Some(connector) = profiles
                    .get_mut(source)
                    .and_then(|p| p.get_mut("connector"))
                    .and_then(Value::as_object_mut)
                {
                    if connector.remove("configuration").is_some() {
                        connector.insert(
                            "configuration_access".into(),
                            json!("DSUS administrator required"),
                        );
                    }
                }
            }
        }
    }
}
pub async fn inherit(
    connection: &mut sqlx::PgConnection,
    parent: Uuid,
    child: Uuid,
    source: &str,
) -> Result<()> {
    // A follow-up is part of the original request; never read today's settings.
    let value:Value=sqlx::query_scalar(&crate::tenants::sql("SELECT CASE WHEN configuration='{}'::jsonb THEN jsonb_build_object('schema_version',1,'legacy',true,'sources',sources,'requested_sources',requested_sources,'m365_periods',m365_periods,'profiles',collector_scopes) ELSE configuration END FROM collection.runs WHERE id=$1"))
        .bind(parent).fetch_one(&mut *connection).await?;
    let mut config: Configuration = serde_json::from_value(value)?;
    config.sources = vec![source.into()];
    config.requested_sources = config.sources.clone();
    config.validate()?;
    sqlx::query(&crate::tenants::sql("UPDATE collection.runs SET configuration=$2,collector_scopes=$3,m365_periods=$4 WHERE id=$1"))
        .bind(child).bind(json!(config)).bind(&config.profiles).bind(json!(config.m365_periods)).execute(connection).await?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn job_visibility_retains_scope_without_granting_jira_configuration() {
        let profiles = json!({"svr":{"version":7,"connector":{"version":7,"configuration":{"secret_name":"reference"}}},"defender_endpoint":{"version":2,"scope":{"settings":{"domains":["example.com"]}}}});
        let mut public = json!({"configuration":{"profiles":profiles},"collector_scopes":profiles});
        redact_jira(&mut public);
        assert!(public["configuration"]["profiles"]["svr"]["connector"]
            .get("configuration")
            .is_none());
        assert!(public["collector_scopes"]["svr"]["connector"]
            .get("configuration")
            .is_none());
        assert_eq!(
            public["configuration"]["profiles"]["svr"]["connector"]["version"],
            7
        );
        assert_eq!(
            public["configuration"]["profiles"]["defender_endpoint"],
            profiles["defender_endpoint"]
        );
        assert!(profiles["svr"]["connector"]["configuration"].is_object());
    }
}
