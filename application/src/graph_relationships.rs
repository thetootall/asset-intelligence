//! Bounded read-only relationship presence, configured in the frozen collector profile.
use anyhow::{ensure, Result};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) type Presence = BTreeMap<String, Evidence>;

/// Old staged snapshots stored booleans. Read them without inventing names.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(untagged)]
pub(crate) enum Evidence {
    Legacy(bool),
    Named {
        names: Vec<String>,
        unreadable: usize,
    },
}

impl Evidence {
    fn present(&self) -> bool {
        match self {
            Self::Legacy(present) => *present,
            Self::Named { names, unreadable } => !names.is_empty() || *unreadable > 0,
        }
    }
}

fn owner_evidence(rows: &[Value]) -> Option<Evidence> {
    let mut owners = BTreeMap::new();
    for row in rows {
        let id = crate::collection_contract::guid(row, "id")
            .or_else(|_| crate::collection_contract::guid(row, "Id"))
            .ok()?;
        let name = row
            .get("displayName")
            .or_else(|| row.get("DisplayName"))
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|s| !s.is_empty());
        // Deduplicate pages by identity without storing the identifiers.
        let entry = owners.entry(id).or_insert(None);
        if entry.is_none() {
            *entry = name;
        }
    }
    let unreadable = owners.values().filter(|name| name.is_none()).count();
    let mut names: Vec<String> = owners
        .values()
        .flatten()
        .map(|name| (*name).to_owned())
        .collect();
    names.sort();
    Some(Evidence::Named { names, unreadable })
}

fn project_owner_names(data: &mut Value, key: &str, evidence: Option<&Evidence>) {
    let (names, unreadable) = match evidence {
        Some(Evidence::Named { names, unreadable }) => (
            if names.is_empty() {
                Value::Null
            } else {
                json!(names.join("; "))
            },
            json!(unreadable),
        ),
        _ => (Value::Null, Value::Null),
    };
    data[format!("GraphRelationshipDisplayNames_{key}")] = names;
    data[format!("GraphRelationshipUnreadableNameCount_{key}")] = unreadable;
}

pub(crate) fn project_complete_owners(data: &mut Value, key: &str, rows: Option<&[Value]>) {
    let evidence = rows.and_then(owner_evidence);
    project_named_snapshot(data, key, evidence.as_ref(), true);
}

pub(crate) fn project_named_snapshot(
    data: &mut Value,
    key: &str,
    evidence: Option<&Evidence>,
    assess_empty: bool,
) {
    data[format!("GraphRelationshipStatus_{key}")] = json!(status(evidence, assess_empty));
    project_owner_names(data, key, evidence);
}

fn status(evidence: Option<&Evidence>, assess_empty: bool) -> &'static str {
    match evidence {
        Some(result) if result.present() => "Observed",
        Some(_) if assess_empty => "NotReturned",
        _ => "Unknown",
    }
}
pub(crate) type Snapshot = BTreeMap<String, Option<Presence>>;

#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Recipe {
    key: String,
    navigation: String,
    #[serde(default = "default_page_size")]
    page_size: u16,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    parent_filter: BTreeMap<String, bool>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    empty_when: BTreeMap<String, Value>,
    #[serde(default, skip_serializing_if = "is_false")]
    include_display_names: bool,
}

fn is_false(value: &bool) -> bool {
    !*value
}

fn default_page_size() -> u16 {
    100
}

pub fn defaults(source: &str) -> Option<Vec<Recipe>> {
    let catalog: BTreeMap<String, Vec<Recipe>> =
        serde_json::from_str(include_str!("../config/graph-relationships.json"))
            .expect("Embedded Graph relationship catalog");
    catalog.get(source).cloned()
}

pub fn collection(source: &str) -> Option<&'static str> {
    match source {
        "application_registrations" => Some("applications"),
        "groups" => Some("groups"),
        "enterprise" => Some("servicePrincipals"),
        _ => None,
    }
}

pub fn validate(source: &str, recipes: &[Recipe]) -> Result<()> {
    ensure!(
        recipes.len() <= 4,
        "At most four Graph relationships per source"
    );
    let mut keys = BTreeSet::new();
    for recipe in recipes {
        ensure!(
            matches!(
                (source, recipe.navigation.as_str()),
                ("groups", "owners" | "members")
                    | ("enterprise", "owners")
                    | ("application_registrations", "owners")
            ),
            "Graph relationship is not supported by this source"
        );
        ensure!(
            !recipe.include_display_names || recipe.navigation == "owners",
            "Only owner relationships can publish display names"
        );
        ensure!(
            !recipe.key.is_empty()
                && recipe.key.len() <= 64
                && recipe.key.as_bytes()[0].is_ascii_alphabetic()
                && recipe
                    .key
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'_')
                && keys.insert(&recipe.key),
            "Graph relationship output keys must be unique identifiers"
        );
        ensure!(
            (1..=999).contains(&recipe.page_size),
            "Invalid Graph relationship page size"
        );
        ensure!(
            recipe.parent_filter.keys().all(|key| {
                source == "groups" && matches!(key.as_str(), "securityEnabled" | "mailEnabled")
            }),
            "Unsupported Graph relationship parent filter"
        );
        ensure!(
            recipe.empty_when.iter().all(|(key, value)| {
                source == "groups"
                    && match key.as_str() {
                        "SecurityEnabled" | "MailEnabled" => value.is_boolean(),
                        "OnPremisesSyncEnabled" => value.is_boolean() || value.is_null(),
                        _ => false,
                    }
            }),
            "Unsupported Graph relationship empty-evidence predicate"
        );
    }
    Ok(())
}

impl Recipe {
    pub(crate) fn key(&self) -> &str {
        &self.key
    }

    pub(crate) fn named(&self) -> bool {
        self.include_display_names
    }

    pub(crate) fn direct_owner_fallback(&self, row: &Value) -> bool {
        if !self.named() {
            return false;
        }
        let Some(owners) = row.get(&self.navigation).and_then(Value::as_array) else {
            return false;
        };
        row.get(format!("{}@odata.nextLink", self.navigation)).is_some()
            || row.get(format!("{}@odata.count", self.navigation)).is_some_and(|c| c.as_u64() != Some(owners.len() as u64))
            // Directory-object expansion may cap the child result at 20 even
            // without a continuation. Check the bounded direct route instead.
            || owners.len() >= 20
    }

    pub(crate) fn replace_with_direct(&self, rows: &[Value]) -> Option<Evidence> {
        owner_evidence(rows)
    }

    pub(crate) fn query(&self) -> Vec<(&'static str, String)> {
        let mut query = vec![
            ("$select", "id".into()),
            (
                "$expand",
                format!(
                    "{}($select={})",
                    self.navigation,
                    if self.named() { "id,displayName" } else { "id" }
                ),
            ),
            ("$top", self.page_size.to_string()),
        ];
        if !self.parent_filter.is_empty() {
            query.push((
                "$filter",
                self.parent_filter
                    .iter()
                    .map(|(key, value)| format!("{key} eq {value}"))
                    .collect::<Vec<_>>()
                    .join(" and "),
            ));
        }
        query
    }

    pub(crate) fn index_page(
        &self,
        rows: &[Value],
        seen: &mut BTreeSet<String>,
        evidence: &mut Presence,
    ) -> Result<()> {
        let continuation = format!("{}@odata.nextLink", self.navigation);
        let count_key = format!("{}@odata.count", self.navigation);
        for row in rows {
            let id = crate::collection_contract::guid(row, "id")?;
            ensure!(
                seen.insert(id.clone()),
                "Duplicate parent in Graph relationship snapshot"
            );
            let Some(children) = row.get(&self.navigation).and_then(Value::as_array) else {
                continue;
            };
            if self.named() {
                if !self.direct_owner_fallback(row) {
                    if let Some(record) = owner_evidence(children) {
                        evidence.insert(id, record);
                    }
                }
                continue;
            }
            if children
                .iter()
                .any(|child| crate::collection_contract::guid(child, "id").is_ok())
            {
                evidence.insert(id, Evidence::Legacy(true));
            } else if children.is_empty()
                && row.get(&continuation).is_none()
                && row
                    .get(&count_key)
                    .is_none_or(|count| count.as_u64() == Some(0))
            {
                evidence.insert(id, Evidence::Legacy(false));
            }
        }
        Ok(())
    }
}

pub(crate) fn project(data: &mut Value, id: &str, recipes: &[Recipe], snapshots: &Snapshot) {
    // These namespaces are reserved for generated columns. Clear retained
    // values so a deleted/renamed recipe cannot leave stale evidence behind.
    if let Some(row) = data.as_object_mut() {
        row.retain(|key, _| {
            key != "GraphRelationships"
                && !key.starts_with("GraphRelationshipStatus_")
                && !key.starts_with("GraphRelationshipEmptyEligible_")
                && !key.starts_with("GraphRelationshipDisplayNames_")
                && !key.starts_with("GraphRelationshipUnreadableNameCount_")
        });
    }
    if recipes.is_empty() {
        return;
    }
    let mut evidence = serde_json::Map::new();
    for recipe in recipes {
        let assess_empty = !recipe.empty_when.is_empty()
            && recipe
                .empty_when
                .iter()
                .all(|(name, expected)| data.get(name) == Some(expected));
        let accepted = snapshots
            .get(recipe.key())
            .and_then(Option::as_ref)
            .and_then(|m| m.get(id));
        let status = status(accepted, assess_empty);
        if recipe.named() {
            project_owner_names(data, recipe.key(), accepted);
        }
        data[format!("GraphRelationshipStatus_{}", recipe.key())] = json!(status);
        data[format!("GraphRelationshipEmptyEligible_{}", recipe.key())] = json!(assess_empty);
        evidence.insert(recipe.key.clone(), json!(status));
    }
    data["GraphRelationships"] = Value::Object(evidence);
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "00000000-0000-0000-0000-000000000001";
    const B: &str = "00000000-0000-0000-0000-000000000002";

    #[test]
    fn second_relationship_and_filter_are_driven_by_json() -> Result<()> {
        let mut recipes = defaults("groups").expect("groups profile");
        recipes.push(serde_json::from_value(json!({
            "key":"directMembers", "navigation":"members", "page_size":25,
            "parent_filter":{"securityEnabled":true}
        }))?);
        validate("groups", &recipes)?;
        assert_eq!(recipes[1].query()[1].1, "members($select=id)");
        assert_eq!(recipes[1].query()[2].1, "25");
        assert_eq!(recipes[1].query()[3].1, "securityEnabled eq true");
        let mut evidence = Presence::new();
        recipes[1].index_page(
            &[json!({"id":A,"members":[{"id":B}]})],
            &mut BTreeSet::new(),
            &mut evidence,
        )?;
        let mut row = json!({});
        project(
            &mut row,
            A,
            &recipes,
            &Snapshot::from([("directMembers".into(), Some(evidence))]),
        );
        assert_eq!(
            row["GraphRelationships"],
            json!({"groupOwners":"Unknown","directMembers":"Observed"})
        );
        Ok(())
    }

    #[test]
    fn owners_can_change_without_a_parent_delta_and_unknown_is_not_empty() -> Result<()> {
        let recipes = defaults("groups").expect("groups profile");
        validate("groups", &recipes)?;
        let original = json!({"Id":A, "OnPremisesSyncEnabled":null, "SecurityEnabled":true, "MailEnabled":false});
        let mut row = original.clone();
        for (page, status) in [
            (json!({"id":A,"owners":[{"id":B}]}), "Observed"),
            (json!({"id":A,"owners":[]}), "NotReturned"),
            (
                json!({"id":A,"owners":[],"owners@odata.nextLink":"more"}),
                "Unknown",
            ),
            (
                json!({"id":A,"owners":[],"owners@odata.count":2}),
                "Unknown",
            ),
            (json!({"id":A}), "Unknown"),
        ] {
            let mut index = Presence::new();
            recipes[0].index_page(&[page], &mut BTreeSet::new(), &mut index)?;
            project(
                &mut row,
                A,
                &recipes,
                &Snapshot::from([("groupOwners".into(), Some(index))]),
            );
            assert_eq!(row["GraphRelationships"]["groupOwners"], status);
            assert_eq!(row["GraphRelationshipStatus_groupOwners"], status);
            assert_eq!(row["GraphRelationshipEmptyEligible_groupOwners"], true);
        }
        let empty = Snapshot::from([(
            "groupOwners".into(),
            Some(Presence::from([(A.into(), Evidence::Legacy(false))])),
        )]);
        row["MailEnabled"] = json!(true);
        project(&mut row, A, &recipes, &empty);
        assert_eq!(row["GraphRelationships"]["groupOwners"], "Unknown");
        project(&mut row, A, &recipes, &Snapshot::new());
        assert_eq!(row["GraphRelationships"]["groupOwners"], "Unknown");
        row["MailEnabled"] = json!(false);
        project(&mut row, A, &[], &empty);
        assert_eq!(row, original);
        Ok(())
    }

    #[test]
    fn named_owner_projection_distinguishes_empty_unreadable_and_partial() -> Result<()> {
        let recipes = defaults("groups").unwrap();
        let mut evidence = Presence::new();
        assert!(recipes[0].query()[1].1.contains("id,displayName"));
        recipes[0].index_page(
            &[json!({"id":A,"owners":[
                {"id":B,"displayName":"Sample Name","mail":"must-not-be-projected"},
                {"id":A,"displayName":null}
            ]})],
            &mut BTreeSet::new(),
            &mut evidence,
        )?;
        let mut row = json!({});
        let staged = serde_json::to_value(&evidence)?;
        assert!(!staged.to_string().contains(B));
        assert!(!staged.to_string().contains("must-not-be-projected"));
        project(
            &mut row,
            A,
            &recipes,
            &Snapshot::from([("groupOwners".into(), Some(evidence))]),
        );
        assert_eq!(row["GraphRelationshipStatus_groupOwners"], "Observed");
        assert_eq!(
            row["GraphRelationshipDisplayNames_groupOwners"],
            "Sample Name"
        );
        assert_eq!(row["GraphRelationshipUnreadableNameCount_groupOwners"], 1);
        let mut record = json!({});
        project_complete_owners(&mut record, "sample", Some(&[json!({"id":A})]));
        assert_eq!(record["GraphRelationshipStatus_sample"], "Observed");
        assert!(record["GraphRelationshipDisplayNames_sample"].is_null());
        assert_eq!(record["GraphRelationshipUnreadableNameCount_sample"], 1);
        project_complete_owners(&mut record, "sample", None);
        assert_eq!(record["GraphRelationshipStatus_sample"], "Unknown");
        project_complete_owners(&mut record, "sample", Some(&[]));
        assert_eq!(record["GraphRelationshipStatus_sample"], "NotReturned");
        Ok(())
    }

    #[test]
    fn rejects_unapproved_operations_and_duplicate_data() -> Result<()> {
        for navigation in [
            "owners/foo",
            "owners($select=displayName)",
            "appRoleAssignments",
        ] {
            let recipes = vec![serde_json::from_value(
                json!({"key":"test","navigation":navigation}),
            )?];
            assert!(validate("groups", &recipes).is_err());
        }
        let recipes = defaults("groups").expect("groups profile");
        assert!(validate("users", &recipes).is_err());
        assert!(validate("groups", &[recipes[0].clone(), recipes[0].clone()]).is_err());
        let mut seen = BTreeSet::new();
        let mut result = Presence::new();
        recipes[0].index_page(&[json!({"id":A})], &mut seen, &mut result)?;
        assert!(recipes[0]
            .index_page(&[json!({"id":A})], &mut seen, &mut result)
            .is_err());
        Ok(())
    }
}
