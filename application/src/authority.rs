//! Optional authority observations. Directory, Exchange and writeback are separate facts.
use crate::{collection_contract::Inputs, graph::Graph};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Utc};
use serde_json::{json, Value};
use sqlx::{PgPool, Row};
use std::collections::{BTreeMap, BTreeSet};
use tokio::io::AsyncWriteExt;

#[derive(Default)]
pub struct Observations {
    sources: BTreeMap<String, Value>,
    records: BTreeMap<String, BTreeMap<String, Value>>,
}
impl Observations {
    pub async fn load_scoped(
        pool: &PgPool,
        tenant: &str,
        object_id: &str,
    ) -> Result<Self, sqlx::Error> {
        let rows = sqlx::query(&crate::tenants::sql("SELECT c.id,c.last_attempt_at,c.last_error,c.freshness_hours,r.data FROM source_connections c LEFT JOIN source_entity_current r ON r.source_id=c.id AND r.collection='Resources' AND r.object_id=c.id AND r.tenant_id=$1 WHERE c.id IN ('entra_soa','exchange_soa')"))
            .bind(tenant).fetch_all(pool).await?;
        let mut result = Self::default();
        for row in rows {
            let id: String = row.get("id");
            let data: Option<Value> = row.get("data");
            let data = data.unwrap_or(Value::Null);
            let error: Option<String> = row.get("last_error");
            let observed = data["ObservedAt"].clone();
            let stale = observed
                .as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
                .is_some_and(|t| {
                    Utc::now().signed_duration_since(t).num_hours()
                        >= row.get::<i64, _>("freshness_hours")
                });
            result.sources.insert(id.clone(), json!({"source":id,"observed_at":observed,"last_attempt_at":row.get::<Option<DateTime<Utc>>,_>("last_attempt_at"),"status":if error.is_some(){"Failed — retained evidence"}else if data.is_null(){"Not collected"}else if stale{"Stale"}else{"Collected"},"error":error}));
        }
        let records=sqlx::query(&crate::tenants::sql("SELECT a.source_id,a.object_id,a.data FROM source_authority_records a JOIN source_entity_current r ON r.row_id=a.row_id WHERE a.tenant_id=$1 AND a.object_id=$2"))
            .bind(tenant).bind(object_id).fetch_all(pool).await?;
        for row in records {
            result
                .records
                .entry(row.get("source_id"))
                .or_default()
                .insert(row.get("object_id"), row.get("data"));
        }
        Ok(result)
    }
    pub fn project(
        &self,
        kind: &str,
        id: &str,
        legacy: &Value,
        supplement: Option<&Value>,
    ) -> Value {
        let empty = Value::Null;
        let supplement = supplement.unwrap_or(&empty);
        let identity = self.observation(
            "entra_soa",
            kind,
            id,
            "IsCloudManaged",
            "is_cloud_managed",
            "entra_observed_at",
            legacy,
            supplement,
        );
        let exchange = if kind == "user" {
            self.observation(
                "exchange_soa",
                kind,
                id,
                "IsExchangeCloudManaged",
                "is_exchange_cloud_managed",
                "exchange_observed_at",
                &Value::Null,
                supplement,
            )
        } else {
            json!({"value":null,"status":"Not applicable","source":null,"observed_at":null})
        };
        json!({"identity":identity,"exchange":exchange})
    }
    #[allow(clippy::too_many_arguments)]
    fn observation(
        &self,
        source: &str,
        kind: &str,
        id: &str,
        key: &str,
        supplement_key: &str,
        time_key: &str,
        legacy: &Value,
        supplement: &Value,
    ) -> Value {
        let live = self
            .records
            .get(source)
            .and_then(|rows| rows.get(id))
            .filter(|r| r["Kind"] == kind);
        let receipt = self.sources.get(source).cloned().unwrap_or_else(||json!({"status":"Not collected","source":source,"last_attempt_at":null,"error":null}));
        let mut out = json!({"value":legacy,"source":"Historical Entra evidence","observed_at":null,"status":"Historical — observation time unknown","last_attempt_at":receipt["last_attempt_at"],"error":receipt["error"],"latest_collection_status":receipt["status"],"previous_value":null,"change_observed_at":null,"mailbox_in_cloud":null});
        if legacy.is_null() {
            out["source"] = Value::Null;
            out["status"] = json!("Unknown");
        }
        let supplemental_at = supplement
            .get(time_key)
            .filter(|t| !t.is_null())
            .unwrap_or(&supplement["observed_at"]);
        if supplement[supplement_key].is_boolean() {
            out["value"] = supplement[supplement_key].clone();
            out["source"] = json!("Supplemental CloudEvidence");
            out["observed_at"] = supplemental_at.clone();
            out["status"] = json!("Supplemental observation");
            out["evidence_ref"] = supplement["evidence_ref"].clone();
            out["mailbox_in_cloud"] = supplement["mailbox_in_cloud"].clone();
        }
        let timestamp = |v: &Value| {
            v.as_str()
                .and_then(|s| DateTime::parse_from_rfc3339(s).ok())
        };
        if let Some(live) = live {
            if timestamp(&receipt["observed_at"]) >= timestamp(&out["observed_at"]) {
                out["value"] = live[key].clone();
                out["source"] = json!(source);
                out["observed_at"] = receipt["observed_at"].clone();
                out["status"] = receipt["status"].clone();
                if live["ObservationStatus"] == "NotFound" {
                    out["status"] = json!("Unknown — sync behavior not found");
                    out["error"] = json!("Graph returned HTTP 404 for this object's sync behavior; authority is unknown.");
                }
                out["previous_value"] = live["PreviousValue"].clone();
                out["change_observed_at"] = live["ChangeObservedAt"].clone();
                out["mailbox_in_cloud"] = live["MailboxInCloud"].clone();
                out["evidence_ref"] = json!(format!("{source}/{id}"));
            }
        }
        out
    }
}

pub const SOURCES: &[&str] = &["entra_soa", "exchange_soa"];
const SCOPE: &str =
    "Accepted directory inventory; enabled users and, for Entra authority, accepted groups";
pub fn is_source(source: &str) -> bool {
    SOURCES.contains(&source)
}

pub fn validate(value: &Value) -> Result<()> {
    ensure!(
        value
            .as_object()
            .is_some_and(|object| object.keys().all(|key| [
                "Id",
                "Records",
                "ObservationStartedAt",
                "ObservedAt",
                "Scope"
            ]
            .contains(&key.as_str()))),
        "Unknown authority bundle field"
    );
    ensure!(
        value["Scope"] == SCOPE,
        "Authority scope is missing or unsupported"
    );
    let source = value["Id"].as_str().context("Authority source missing")?;
    ensure!(is_source(source), "Unknown authority source");
    let start = DateTime::parse_from_rfc3339(
        value["ObservationStartedAt"]
            .as_str()
            .context("Observation start missing")?,
    )?;
    let end = DateTime::parse_from_rfc3339(
        value["ObservedAt"]
            .as_str()
            .context("Observation completion missing")?,
    )?;
    ensure!(start <= end, "Authority observation interval is reversed");
    let mut ids = BTreeSet::new();
    for row in value["Records"]
        .as_array()
        .context("Authority records missing")?
    {
        let fields = if source == "entra_soa" {
            &[
                "Id",
                "Kind",
                "IsCloudManaged",
                "PreviousValue",
                "ChangeObservedAt",
            ][..]
        } else {
            &[
                "Id",
                "Kind",
                "MailboxInCloud",
                "IsExchangeCloudManaged",
                "PreviousValue",
                "ChangeObservedAt",
            ][..]
        };
        ensure!(
            row.as_object().is_some_and(|object| object.len()
                == fields.len()
                    + usize::from(
                        source == "entra_soa" && object.contains_key("ObservationStatus")
                    )
                && fields.iter().all(|key| object.contains_key(*key))),
            "Authority record fields do not match its source schema"
        );
        let id = crate::collection_contract::guid(row, "Id")?;
        ensure!(ids.insert(id), "Duplicate authority identity");
        ensure!(
            matches!(row["Kind"].as_str(), Some("user" | "group")),
            "Invalid authority kind"
        );
        if source == "entra_soa" {
            ensure!(
                if row.get("ObservationStatus").is_some() {
                    row["ObservationStatus"] == "NotFound" && row["IsCloudManaged"].is_null()
                } else {
                    row["IsCloudManaged"].is_boolean()
                },
                "Entra authority must be an explicit boolean or a documented missing resource"
            );
        } else {
            ensure!(
                row["Kind"] == "user"
                    && (row["MailboxInCloud"].is_boolean()
                        || row.get("MailboxInCloud") == Some(&Value::Null)),
                "Invalid Exchange mailbox observation"
            );
            ensure!(
                if row["MailboxInCloud"] == true {
                    row["IsExchangeCloudManaged"].is_boolean()
                } else {
                    row["IsExchangeCloudManaged"].is_null()
                },
                "Exchange authority missing or asserted without a mailbox"
            );
        }
        if !row["ChangeObservedAt"].is_null() || !row["PreviousValue"].is_null() {
            let key = if source == "entra_soa" {
                "IsCloudManaged"
            } else {
                "IsExchangeCloudManaged"
            };
            ensure!(
                row["PreviousValue"].is_boolean()
                    && row[key].is_boolean()
                    && row["PreviousValue"] != row[key],
                "Invalid authority change history"
            );
            let changed = DateTime::parse_from_rfc3339(
                row["ChangeObservedAt"]
                    .as_str()
                    .context("Change observation time missing")?,
            )?;
            ensure!(
                changed <= end,
                "Authority change observed after collection completed"
            );
        }
    }
    Ok(())
}

/// Observation times refresh without manufacturing source-value changes.
pub fn facts(value: &Value) -> Value {
    let mut result = value.clone();
    if let Some(map) = result.as_object_mut() {
        map.remove("ObservedAt");
        map.remove("ObservationStartedAt");
        map.remove("PreviousValue");
        map.remove("ChangeObservedAt");
    }
    result
}

// A missing per-object sync-behavior resource is an unknown observation, not
// evidence of deletion or a false authority flag. Other failures remain fatal.
fn entra_record(kind: &str, id: &str, response: Result<Value>) -> Result<Value> {
    let value = match response {
        Ok(value) => value,
        Err(error)
            if error
                .downcast_ref::<crate::graph::GraphStatus>()
                .is_some_and(|s| s.0 == 404) =>
        {
            return Ok(
                json!({"Id":id,"Kind":kind,"IsCloudManaged":null,"ObservationStatus":"NotFound"}),
            );
        }
        Err(error) => return Err(error),
    };
    let value = value.get("value").unwrap_or(&value);
    ensure!(value.is_object(), "SoA response is not an object");
    if let Some(returned) = value.get("id") {
        ensure!(
            returned
                .as_str()
                .and_then(|s| uuid::Uuid::parse_str(s).ok())
                .map(|u| u.to_string())
                .as_deref()
                == Some(id),
            "SoA returned another identity"
        );
    }
    let managed = value["isCloudManaged"]
        .as_bool()
        .context("SoA response omitted isCloudManaged; previous evidence retained")?;
    Ok(json!({"Id":id,"Kind":kind,"IsCloudManaged":managed}))
}

pub async fn collect(
    source: &str,
    graph: &mut Graph,
    inputs: &Inputs,
    previous: Option<&Value>,
    pool: &PgPool,
    run: uuid::Uuid,
) -> Result<Value> {
    let started = Utc::now().to_rfc3339();
    let records = if source == "entra_soa" {
        let mut identities = Vec::new();
        for (input, kind, key) in [("users", "user", "Id"), ("groups", "group", "ResourceId")] {
            for row in inputs.values(input) {
                identities.push((kind, crate::collection_contract::guid(row, key)?));
            }
        }
        let mut records = Vec::new();
        record_progress(
            pool,
            run,
            source,
            0,
            identities.len(),
            json!({
                "users":identities.iter().filter(|(kind,_)| *kind=="user").count(),
                "groups":identities.iter().filter(|(kind,_)| *kind=="group").count()
            }),
        )
        .await?;
        for chunk in identities.chunks(8) {
            graph.authenticate().await?;
            let work = chunk.iter().map(|(kind, id)| {
                let mut client = graph.clone();
                async move {
                    let response = client
                        .get(&format!(
                            "{kind}s/{id}/onPremisesSyncBehavior?$select=isCloudManaged"
                        ))
                        .await;
                    entra_record(kind, id, response)
                }
            });
            records.extend(futures_util::future::try_join_all(work).await?);
            record_progress(
                pool,
                run,
                source,
                records.len(),
                identities.len(),
                json!({"unknown":records.iter().filter(|r| r["IsCloudManaged"].is_null()).count()}),
            )
            .await?;
        }
        records
    } else {
        ensure!(source == "exchange_soa", "Unknown authority source");
        record_progress(
            pool,
            run,
            source,
            0,
            inputs.values("users").count(),
            json!({}),
        )
        .await?;
        let mailbox_rows = if std::env::var("APP_ENV").as_deref() == Ok("development")
            && std::env::var("SAM_GRAPH_TEST_URL").is_ok()
        {
            graph.get("test/exchange-authority").await?
        } else {
            let organizations = graph
                .pages("organization?$select=id,verifiedDomains")
                .await?
                .0;
            let tenant = crate::delta::tenant()?;
            ensure!(
                organizations.len() == 1 && organizations[0]["id"].as_str() == Some(&tenant),
                "Exchange organization does not match collection tenant"
            );
            let domain = organizations[0]["verifiedDomains"]
                .as_array()
                .context("Organization domains missing")?
                .iter()
                .find(|d| d["isInitial"] == true)
                .and_then(|d| d["name"].as_str())
                .context("Initial Exchange organization domain missing")?;
            let token = graph.exchange_token().await?;
            exchange_read(&token, domain, graph.exchange_command()?).await?
        };
        let rows = mailbox_rows.get("Mailboxes").unwrap_or(&mailbox_rows);
        if mailbox_rows.is_object() {
            let total = mailbox_rows["MailboxCount"]
                .as_u64()
                .context("Exchange mailbox count missing")?;
            let unlinked = mailbox_rows["UnlinkedMailboxCount"]
                .as_u64()
                .context("Exchange unlinked count missing")?;
            ensure!(
                rows.as_array()
                    .is_some_and(|r| r.len() as u64 + unlinked == total),
                "Exchange mailbox counts do not match the completed read"
            );
        }
        let records = exchange_records(
            rows,
            inputs
                .values("users")
                .map(|u| crate::collection_contract::guid(u, "Id"))
                .collect::<Result<Vec<_>>>()?,
        )?;
        record_progress(pool, run, source, records.len(), records.len(), json!({
            "mailboxes_read":mailbox_rows.get("MailboxCount").cloned().unwrap_or_else(||json!(rows.as_array().map(Vec::len))),
            "unlinked_mailboxes":mailbox_rows.get("UnlinkedMailboxCount").cloned().unwrap_or(json!(0)),
            "matched_mailboxes":records.iter().filter(|r|r["MailboxInCloud"]==true).count(),
            "unknown":records.iter().filter(|r|r["IsExchangeCloudManaged"].is_null()).count()
        })).await?;
        records
    };
    let mut records = records;
    records.sort_by(|a, b| a["Id"].as_str().cmp(&b["Id"].as_str()));
    let observed = Utc::now().to_rfc3339();
    record_changes(source, &mut records, previous, &observed);
    let value = json!({"Id":source,"Records":records,"ObservationStartedAt":started,"ObservedAt":observed,"Scope":SCOPE});
    validate(&value)?;
    Ok(value)
}

async fn record_progress(
    pool: &PgPool,
    run: uuid::Uuid,
    source: &str,
    checked: usize,
    total: usize,
    extra: Value,
) -> Result<()> {
    let value = json!({"discovered":total,"checked":checked});
    sqlx::query(&crate::tenants::sql("UPDATE collection.plans SET record_progress=coalesce(record_progress,'{}') || $3 || $4 WHERE run_id=$1 AND source_id=$2"))
        .bind(run).bind(source).bind(value).bind(extra).execute(pool).await?;
    crate::delta::progress(pool,run,source,"Hydrating",checked,total,"Reading authority records; accepted evidence is retained until the complete source passes validation").await
}

/// One history row per identity, independent of the atomic publication envelope.
pub fn changes(before: Option<&Value>, after: Option<&Value>) -> Vec<Value> {
    fn records(value: Option<&Value>) -> BTreeMap<String, Value> {
        value
            .and_then(|v| v["Records"].as_array())
            .into_iter()
            .flatten()
            .filter_map(|r| r["Id"].as_str().map(|id| (id.to_owned(), r.clone())))
            .collect()
    }
    let before = records(before);
    let after = records(after);
    before.keys().chain(after.keys()).collect::<BTreeSet<_>>().into_iter().filter_map(|id| {
        let old=before.get(id); let new=after.get(id);
        if old.map(facts)==new.map(facts){return None;}
        Some(json!({"object_id":id,"change_type":if old.is_none(){"Added"}else if new.is_none(){"Removed"}else{"Changed"},"before_data":old,"after_data":new}))
    }).collect()
}

fn record_changes(source: &str, records: &mut [Value], previous: Option<&Value>, observed: &str) {
    let key = if source == "entra_soa" {
        "IsCloudManaged"
    } else {
        "IsExchangeCloudManaged"
    };
    let prior: BTreeMap<&str, &Value> = previous
        .and_then(|p| p["Records"].as_array())
        .into_iter()
        .flatten()
        .filter_map(|r| r["Id"].as_str().map(|id| (id, r)))
        .collect();
    for row in records {
        let old = prior.get(row["Id"].as_str().unwrap_or_default());
        row["PreviousValue"] = Value::Null;
        row["ChangeObservedAt"] = Value::Null;
        if let Some(old) = old {
            if old[key].is_boolean() && row[key].is_boolean() && old[key] != row[key] {
                row["PreviousValue"] = old[key].clone();
                row["ChangeObservedAt"] = json!(observed);
            } else if old[key] == row[key] {
                row["PreviousValue"] = old["PreviousValue"].clone();
                row["ChangeObservedAt"] = old["ChangeObservedAt"].clone();
            }
        }
    }
}

fn exchange_records(mailboxes: &Value, users: Vec<String>) -> Result<Vec<Value>> {
    let mut by_id = BTreeMap::new();
    for mailbox in mailboxes
        .as_array()
        .context("Exchange mailbox response must be an array")?
    {
        let id = crate::collection_contract::guid(mailbox, "ExternalDirectoryObjectId")?;
        let managed = mailbox["IsExchangeCloudManaged"].as_bool().context(
            "Exchange did not return IsExchangeCloudManaged; previous evidence retained",
        )?;
        ensure!(
            by_id.insert(id, managed).is_none(),
            "Duplicate Exchange directory identity"
        );
    }
    // A scoped Exchange RBAC assignment may hide a mailbox. Absence from a
    // successful query is unknown, never proof that the user has no mailbox.
    Ok(users.into_iter().map(|id| json!({"Id":id,"Kind":"user","MailboxInCloud":by_id.get(&id).map(|_|true),"IsExchangeCloudManaged":by_id.get(&id)})).collect())
}

async fn exchange_read(token: &str, organization: &str, operation: Value) -> Result<Value> {
    // Fixed read-only program; neither shell arguments nor logs contain the token.
    let mut child = tokio::process::Command::new("pwsh")
        // PowerShell initializes user directories even in noninteractive mode.
        // Keep them in this Job's disposable writable mount, never a CLI cache.
        .env("HOME", "/tmp/sam-exchange")
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", include_str!("../scripts/Read-ExchangeAuthority.ps1")])
        .stdin(std::process::Stdio::piped()).stdout(std::process::Stdio::piped()).stderr(std::process::Stdio::null())
        .kill_on_drop(true).spawn().context("Exchange reader unavailable; image must include PowerShell and ExchangeOnlineManagement")?;
    let mut stdin = child
        .stdin
        .take()
        .context("Exchange reader stdin unavailable")?;
    stdin
        .write_all(
            serde_json::to_string(
                &json!({"access_token":token,"organization":organization,"operation":operation}),
            )?
            .as_bytes(),
        )
        .await?;
    drop(stdin);
    let output = tokio::time::timeout(
        std::time::Duration::from_secs(1800),
        child.wait_with_output(),
    )
    .await
    .context("Exchange read timed out; previous evidence retained")??;
    if !output.status.success() {
        let response: Value = serde_json::from_slice(&output.stdout).unwrap_or(Value::Null);
        let reason=match response["Error"].as_str() {
            Some("ModuleUnavailable")=>"packaged Exchange module could not load",
            Some("ConnectionFailed")=>"Exchange connection failed; check application consent, Exchange RBAC and connectivity",
            Some("MailboxReadFailed")=>"Get-Mailbox failed before the complete result was read",
            Some("AuthorityFieldMissing")=>"a linked mailbox has missing or invalid IsExchangeCloudManaged",
            Some("DirectoryIdInvalid")=>"a mailbox has a nonempty malformed ExternalDirectoryObjectId",
            _=>"reader process failed before returning a recognized diagnostic",
        };
        anyhow::bail!("Exchange read failed: {reason}. Previous evidence retained");
    }
    serde_json::from_slice(&output.stdout).context("Exchange reader returned malformed evidence")
}

#[cfg(test)]
mod tests {
    use super::*;
    const ID: &str = "aaaaaaaa-aaaa-4aaa-8aaa-aaaaaaaaaaaa";
    #[test]
    fn exchange_reader_requires_the_packaged_module_version() {
        let packaged = include_str!("../Dockerfile")
            .lines()
            .find(|line| line.contains("Save-Module ExchangeOnlineManagement"))
            .and_then(|line| line.split("-RequiredVersion ").nth(1))
            .and_then(|suffix| suffix.split_whitespace().next())
            .expect("Image must pin its Exchange module version");
        let reader = include_str!("../scripts/Read-ExchangeAuthority.ps1")
            .lines()
            .find(|line| {
                line.trim_start()
                    .starts_with("Import-Module ExchangeOnlineManagement")
            })
            .and_then(|line| line.split("-RequiredVersion ").nth(1))
            .and_then(|suffix| suffix.split_whitespace().next())
            .expect("Reader must require the packaged Exchange module version");
        assert_eq!(
            reader, packaged,
            "Exchange reader and runtime image versions drifted"
        );
    }

    #[test]
    fn missing_sync_behavior_is_unknown_but_other_failures_remain_fatal() {
        let missing = entra_record(
            "user",
            ID,
            Err(anyhow::Error::new(crate::graph::GraphStatus(404)).context("Graph GET")),
        )
        .unwrap();
        assert!(missing["IsCloudManaged"].is_null());
        assert_eq!(missing["ObservationStatus"], "NotFound");
        for status in [401, 403, 429, 500] {
            assert!(
                entra_record("user", ID, Err(crate::graph::GraphStatus(status).into())).is_err()
            );
        }
        assert!(entra_record("user", ID, Err(anyhow::anyhow!("transport failed"))).is_err());
        assert!(entra_record("user", ID, Ok(json!({}))).is_err());
        assert!(entra_record(
            "user",
            ID,
            Ok(json!({"id":"bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb","isCloudManaged":true}))
        )
        .is_err());
        let known = entra_record(
            "group",
            "bbbbbbbb-bbbb-4bbb-8bbb-bbbbbbbbbbbb",
            Ok(json!({"value":{"isCloudManaged":false}})),
        )
        .unwrap();
        let previous = json!({"Records":[{"Id":ID,"IsCloudManaged":true}]});
        let mut rows = vec![missing, known];
        record_changes(
            "entra_soa",
            &mut rows,
            Some(&previous),
            "2026-11-03T01:00:00Z",
        );
        assert!(
            rows[0]["ChangeObservedAt"].is_null(),
            "A missing resource must not fabricate an authority transfer"
        );
        let mut bundle = json!({"Id":"entra_soa","Records":rows,"Scope":SCOPE,"ObservationStartedAt":"2026-11-03T00:00:00Z","ObservedAt":"2026-11-03T01:00:00Z"});
        validate(&bundle).unwrap();
        let mut observations = Observations::default();
        observations.sources.insert(
            "entra_soa".into(),
            json!({"observed_at":bundle["ObservedAt"],"status":"Collected"}),
        );
        observations.records.insert(
            "entra_soa".into(),
            BTreeMap::from([(ID.into(), bundle["Records"][0].clone())]),
        );
        let projected = observations.project("user", ID, &json!(true), None);
        assert!(projected["identity"]["value"].is_null());
        assert_eq!(
            projected["identity"]["status"],
            "Unknown — sync behavior not found"
        );
        bundle["Records"][0]["IsCloudManaged"] = json!(false);
        assert!(validate(&bundle).is_err(), "NotFound cannot assert false");
        bundle["Records"][0]["IsCloudManaged"] = Value::Null;
        bundle["Records"][0]["ObservationStatus"] = json!("Forbidden");
        assert!(
            validate(&bundle).is_err(),
            "Permission failures cannot be accepted as missing"
        );
    }

    #[test]
    fn changes_count_identities_and_ignore_observation_history() {
        let old = json!({"Records":[{"Id":"a","IsCloudManaged":false},{"Id":"b","IsCloudManaged":true},{"Id":"d","IsCloudManaged":true,"PreviousValue":false}]});
        let new = json!({"Records":[{"Id":"a","IsCloudManaged":true},{"Id":"c","IsCloudManaged":false},{"Id":"d","IsCloudManaged":true,"PreviousValue":true}]});
        let differences = changes(Some(&old), Some(&new));
        assert_eq!(differences.len(), 3);
        assert_eq!(differences[0]["change_type"], "Changed");
        assert_eq!(differences[1]["change_type"], "Removed");
        assert_eq!(differences[2]["change_type"], "Added");
        assert_eq!(changes(None, Some(&new)).len(), 3);
        assert!(changes(Some(&new), Some(&new)).is_empty());
        assert_eq!(
            changes(
                Some(&json!({"Records":[{"Id":"a","IsExchangeCloudManaged":null}]})),
                Some(&json!({"Records":[{"Id":"a","IsExchangeCloudManaged":false}]}))
            )
            .len(),
            1
        );
    }
    #[test]
    fn exchange_missing_false_and_empty_are_distinct() {
        assert!(
            exchange_records(&json!([{"ExternalDirectoryObjectId":ID}]), vec![ID.into()]).is_err()
        );
        let rows = exchange_records(
            &json!([{"ExternalDirectoryObjectId":ID,"IsExchangeCloudManaged":false}]),
            vec![ID.into()],
        )
        .unwrap();
        assert_eq!(rows[0]["MailboxInCloud"], true);
        assert_eq!(rows[0]["IsExchangeCloudManaged"], false);
        let empty = exchange_records(&json!([]), vec![ID.into()]).unwrap();
        assert!(empty[0]["MailboxInCloud"].is_null());
        assert!(empty[0]["IsExchangeCloudManaged"].is_null());
        assert!(exchange_records(&json!({}), vec![]).is_err());
    }
    #[test]
    fn timestamps_are_not_authority_changes() {
        let mut old = json!({"Id":"entra_soa","Records":[{"Id":ID,"Kind":"user","IsCloudManaged":false,"PreviousValue":null,"ChangeObservedAt":null}],"ObservationStartedAt":"2026-10-15T00:00:00Z","ObservedAt":"2026-10-15T00:01:00Z","Scope":SCOPE});
        validate(&old).unwrap();
        let previous = old.clone();
        old["ObservedAt"] = json!("2026-10-15T00:02:00Z");
        assert_eq!(facts(&old), facts(&previous));
        old["Records"][0]["IsCloudManaged"] = json!(true);
        assert_ne!(facts(&old), facts(&previous));
        old["Records"][0]["IsCloudManaged"] = Value::Null;
        assert!(validate(&old).is_err());
    }
    #[test]
    fn first_observation_is_not_a_transfer_and_rollback_is_observable() {
        let mut rows = vec![json!({"Id":ID,"Kind":"user","IsCloudManaged":true})];
        record_changes("entra_soa", &mut rows, None, "2026-10-15T00:00:00Z");
        assert!(rows[0]["ChangeObservedAt"].is_null());
        let previous = json!({"Records":rows});
        rows[0]["IsCloudManaged"] = json!(false);
        record_changes(
            "entra_soa",
            &mut rows,
            Some(&previous),
            "2026-10-15T01:00:00Z",
        );
        assert_eq!(rows[0]["PreviousValue"], true);
        assert_eq!(rows[0]["ChangeObservedAt"], "2026-10-15T01:00:00Z");
        let previous = json!({"Records":rows});
        record_changes(
            "entra_soa",
            &mut rows,
            Some(&previous),
            "2026-10-15T02:00:00Z",
        );
        assert_eq!(rows[0]["ChangeObservedAt"], "2026-10-15T01:00:00Z");
    }
    #[test]
    fn projection_keeps_provenance_failure_and_unknown_distinct() {
        let mut observations = Observations::default();
        let legacy = observations.project("user", ID, &json!(true), None);
        assert!(legacy["identity"]["observed_at"].is_null());
        assert_eq!(
            legacy["identity"]["status"],
            "Historical — observation time unknown"
        );
        observations.sources.insert("entra_soa".into(),json!({"observed_at":"2026-10-15T01:00:00Z","status":"Failed — retained evidence","error":"403","last_attempt_at":"2026-10-15T02:00:00Z"}));
        observations.records.insert(
            "entra_soa".into(),
            BTreeMap::from([(
                ID.into(),
                json!({"Id":ID,"Kind":"user","IsCloudManaged":false}),
            )]),
        );
        let v = observations.project("user", ID, &json!(true), None);
        assert_eq!(v["identity"]["value"], false);
        assert_eq!(v["identity"]["observed_at"], "2026-10-15T01:00:00Z");
        assert_eq!(
            v["identity"]["latest_collection_status"],
            "Failed — retained evidence"
        );
        let supplemental = json!({"observed_at":"2026-10-15T03:00:00Z","is_cloud_managed":true});
        assert_eq!(
            observations.project("user", ID, &Value::Null, Some(&supplemental))["identity"]
                ["value"],
            true
        );
        assert!(
            observations.project("group", ID, &Value::Null, None)["identity"]["value"].is_null()
        );
    }
}
