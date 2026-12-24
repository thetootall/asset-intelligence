//! Tenant-scoped Microsoft 365 reporting evidence.  This deliberately uses
//! Graph reporting endpoints only: it inventories usage and licenses without
//! reading mailbox, OneDrive, SharePoint, or Teams content.
use crate::{collection_contract::Inputs, graph::Graph};
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

/// Validate the aggregate before staging and again before atomic publication.
/// Unavailable reports remain explicit capabilities; missing arrays are not empty evidence.
pub fn validate(value: &Value) -> Result<()> {
    use crate::collection_contract::{guid, text};
    ensure!(value["Id"] == "m365", "Invalid M365 resource identity");
    ensure!(
        value["ReportPeriod"] == "D30" || value["ReportPeriod"] == "D7",
        "Invalid M365 reporting period"
    );
    let mut users = BTreeSet::new();
    for user in value["Users"].as_array().context("M365 users missing")? {
        let upn = text(user, "UserPrincipalName").trim().to_ascii_lowercase();
        ensure!(
            !upn.is_empty() && users.insert(upn),
            "Missing or duplicate M365 user identity"
        );
        let present = user["DirectoryPresent"]
            .as_bool()
            .context("M365 directory presence missing")?;
        if present {
            guid(user, "DirectoryUserId")?;
        } else {
            ensure!(
                user["DirectoryUserId"].is_null(),
                "Unmatched M365 user claims a directory identity"
            );
        }
        for report in ["Exchange", "OneDrive", "Teams"] {
            ensure!(
                user.get(report)
                    .is_some_and(|v| v.is_null() || v.is_object()),
                "Invalid M365 {report} evidence"
            );
        }
        for license in user["Licenses"]
            .as_array()
            .context("M365 user licenses missing")?
        {
            guid(license, "SkuId")?;
        }
        ensure!(
            user["ActiveInPeriod"].is_boolean() && user["AnyActivityDate"].is_string(),
            "M365 activity projection missing"
        );
    }
    let mut subscriptions = BTreeSet::new();
    for sku in value["Subscriptions"]
        .as_array()
        .context("M365 subscriptions missing")?
    {
        ensure!(
            subscriptions.insert(guid(sku, "skuId")?),
            "Duplicate M365 subscription"
        );
    }
    let mut capabilities = BTreeSet::new();
    for capability in value["Capabilities"]
        .as_array()
        .context("M365 capabilities missing")?
    {
        let id = text(capability, "id");
        ensure!(
            ["exchange", "onedrive", "teams", "licensing"].contains(&id) && capabilities.insert(id),
            "Unknown or duplicate M365 capability"
        );
        ensure!(
            ["Available", "Unavailable"].contains(&text(capability, "status")),
            "Invalid M365 capability status"
        );
    }
    ensure!(
        capabilities.len() == 4,
        "Incomplete M365 capability evidence"
    );
    Ok(())
}

fn field(row: &BTreeMap<String, String>, name: &str) -> String {
    row.get(name).cloned().unwrap_or_default()
}

fn csv(text: &str) -> Vec<BTreeMap<String, String>> {
    fn line(value: &str) -> Vec<String> {
        let mut out = Vec::new();
        let mut current = String::new();
        let mut quote = false;
        let mut chars = value.chars().peekable();
        while let Some(c) = chars.next() {
            match c {
                '"' if quote && chars.peek() == Some(&'"') => {
                    current.push('"');
                    chars.next();
                }
                '"' => quote = !quote,
                ',' if !quote => {
                    out.push(current.trim().to_owned());
                    current.clear();
                }
                _ => current.push(c),
            }
        }
        out.push(current.trim().to_owned());
        out
    }
    // Microsoft prefixes CSV downloads with a UTF-8 BOM. It is not part of
    // the first column name (usually Report Refresh Date).
    let mut rows = text.trim_start_matches('\u{feff}').lines();
    let Some(headers) = rows.next().map(line) else {
        return vec![];
    };
    rows.filter(|row| !row.trim().is_empty())
        .map(|row| headers.iter().cloned().zip(line(row)).collect())
        .collect()
}

pub(crate) async fn report(
    graph: &mut Graph,
    id: &str,
    endpoint: &str,
) -> (Vec<BTreeMap<String, String>>, Value) {
    match graph.report_csv(endpoint).await {
        Ok(body) => {
            let rows = csv(&body);
            (
                rows,
                json!({"id":id,"status":"Available","endpoint":endpoint}),
            )
        }
        Err(error) => (
            vec![],
            json!({"id":id,"status":"Unavailable","endpoint":endpoint,"message":format!("{error:#}")}),
        ),
    }
}

fn put_report(
    users: &mut BTreeMap<String, Value>,
    rows: Vec<BTreeMap<String, String>>,
    kind: &str,
) {
    for row in rows {
        let principal = {
            let user = field(&row, "User Principal Name");
            if user.is_empty() {
                field(&row, "Owner Principal Name")
            } else {
                user
            }
        };
        let upn = principal.to_ascii_lowercase();
        if upn.is_empty() {
            continue;
        }
        let user = users.entry(upn.clone()).or_insert_with(|| json!({
            "UserPrincipalName":upn,"DisplayName":"","DirectoryUserId":null,"DirectoryPresent":false,
            "Exchange":null,"OneDrive":null,"Teams":null,"Licenses":[]
        }));
        user[kind] = json!(row);
    }
}

pub async fn collect(graph: &mut Graph, inputs: &Inputs) -> Result<Value> {
    let period = "D7";
    let (mail, mail_cap) = report(
        graph,
        "exchange",
        &format!("reports/getMailboxUsageDetail(period='{period}')"),
    )
    .await;
    let (drive, drive_cap) = report(
        graph,
        "onedrive",
        &format!("reports/getOneDriveUsageAccountDetail(period='{period}')"),
    )
    .await;
    let (teams, teams_cap) = report(
        graph,
        "teams",
        &format!("reports/getTeamsUserActivityUserDetail(period='{period}')"),
    )
    .await;
    let (subscriptions, license_cap) = match graph.get("subscribedSkus?$select=skuId,skuPartNumber,consumedUnits,prepaidUnits,capabilityStatus").await {
        Ok(value) => (value["value"].as_array().context("M365 subscription response must contain an array")?.clone(), json!({"id":"licensing","status":"Available","endpoint":"subscribedSkus"})),
        Err(error) => (vec![], json!({"id":"licensing","status":"Unavailable","endpoint":"subscribedSkus","message":format!("{error:#}")})),
    };
    let sku: BTreeMap<String, String> = subscriptions
        .iter()
        .filter_map(|v| {
            Some((
                v["skuId"].as_str()?.to_ascii_lowercase(),
                v["skuPartNumber"].as_str().unwrap_or("").to_owned(),
            ))
        })
        .collect();
    let mut users = BTreeMap::new();
    for source in inputs.values("users") {
        let upn = source["UserPrincipalName"]
            .as_str()
            .unwrap_or("")
            .trim()
            .to_ascii_lowercase();
        if upn.is_empty() {
            continue;
        }
        let licenses: Vec<Value> = source["AssignedLicenses"].as_array().map(|values| values.iter().filter_map(|v| v["skuId"].as_str()).map(|id| json!({"SkuId":id,"SkuPartNumber":sku.get(&id.to_ascii_lowercase()).cloned().unwrap_or_default()})).collect()).unwrap_or_default();
        users.insert(upn.clone(), json!({"UserPrincipalName":upn,"DisplayName":source["DisplayName"],"DirectoryUserId":source["Id"],"DirectoryPresent":true,"Exchange":null,"OneDrive":null,"Teams":null,"Licenses":licenses}));
    }
    put_report(&mut users, mail, "Exchange");
    put_report(&mut users, drive, "OneDrive");
    put_report(&mut users, teams, "Teams");
    let mut metrics: Vec<Value> = users
        .into_values()
        .map(|mut user| {
            let last = ["Exchange", "OneDrive", "Teams"]
                .iter()
                .filter_map(|key| user[*key]["Last Activity Date"].as_str())
                .filter(|value| !value.is_empty())
                .max()
                .unwrap_or("")
                .to_owned();
            user["AnyActivityDate"] = json!(last);
            user["ActiveInPeriod"] = json!(!last.is_empty());
            user
        })
        .collect();
    metrics.sort_by(|a, b| {
        a["UserPrincipalName"]
            .as_str()
            .cmp(&b["UserPrincipalName"].as_str())
    });
    Ok(
        json!({"Id":"m365","ReportPeriod":period,"Users":metrics,"Subscriptions":subscriptions,"Capabilities":[mail_cap,drive_cap,teams_cap,license_cap],"CollectionBoundary":"Graph reporting and license inventory only; mailbox, file, chat and document content are never read"}),
    )
}

/// An unavailable report is not an empty successful snapshot. Keep accepted
/// workload values while exposing its new capability failure independently.
pub fn preserve_unavailable(current: &mut Value, previous: &Value) {
    let unavailable: BTreeSet<String> = current["Capabilities"]
        .as_array()
        .into_iter()
        .flatten()
        .filter(|cap| cap["status"] == "Unavailable")
        .filter_map(|cap| cap["id"].as_str().map(str::to_owned))
        .collect();
    if unavailable.is_empty() {
        return;
    }
    for capability in current["Capabilities"].as_array_mut().into_iter().flatten() {
        if capability["status"] == "Unavailable" && capability["id"] != "licensing" {
            capability["RetainedReportPeriod"] = previous["ReportPeriod"].clone();
            capability["RetainedFromEarlierCapture"] = json!(true);
        }
    }
    if unavailable.contains("licensing") {
        current["Subscriptions"] = previous["Subscriptions"].clone();
    }
    let mut users: BTreeMap<String, Value> = current["Users"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|row| {
            (
                row["UserPrincipalName"].as_str().unwrap_or("").to_owned(),
                row.clone(),
            )
        })
        .collect();
    for old in previous["Users"].as_array().into_iter().flatten() {
        let name = old["UserPrincipalName"].as_str().unwrap_or("");
        let row=users.entry(name.to_owned()).or_insert_with(||json!({"UserPrincipalName":name,"DisplayName":old["DisplayName"],"DirectoryUserId":null,"DirectoryPresent":false,"Exchange":null,"OneDrive":null,"Teams":null,"Licenses":[]}));
        for (cap, field) in [
            ("exchange", "Exchange"),
            ("onedrive", "OneDrive"),
            ("teams", "Teams"),
            ("licensing", "Licenses"),
        ] {
            if unavailable.contains(cap) {
                row[field] = old[field].clone();
            }
        }
    }
    for row in users.values_mut() {
        let latest = ["Exchange", "OneDrive", "Teams"]
            .iter()
            .filter_map(|field| row[*field]["Last Activity Date"].as_str())
            .max()
            .unwrap_or("")
            .to_owned();
        row["ActiveInPeriod"] = json!(!latest.is_empty());
        row["AnyActivityDate"] = json!(latest);
    }
    current["Users"] = json!(users.into_values().collect::<Vec<_>>());
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unavailable_workload_retains_prior_metrics_without_overwriting_success() {
        let previous = json!({"Users":[{"UserPrincipalName":"one@example.com","Exchange":{"Last Activity Date":"2026-11-08"},"Teams":{"Last Activity Date":"2026-11-09"}}]});
        let mut current = json!({"Capabilities":[{"id":"teams","status":"Unavailable"},{"id":"exchange","status":"Available"}],"Users":[{"UserPrincipalName":"one@example.com","Exchange":{"Last Activity Date":"2026-11-10"},"Teams":null}]});
        preserve_unavailable(&mut current, &previous);
        assert_eq!(current["Users"][0]["Teams"], previous["Users"][0]["Teams"]);
        assert_eq!(
            current["Users"][0]["Exchange"]["Last Activity Date"],
            "2026-11-10"
        );
        assert_eq!(current["Capabilities"][0]["status"], "Unavailable");
    }
    #[test]
    fn shared_contract_accepts_m365_and_rejects_incomplete_evidence() {
        let value = json!({"Id":"m365","ReportPeriod":"D30","Users":[],"Subscriptions":[],"Capabilities":[
            {"id":"exchange","status":"Available"},{"id":"onedrive","status":"Unavailable"},
            {"id":"teams","status":"Available"},{"id":"licensing","status":"Available"}
        ]});
        crate::collection_contract::validate("m365", &value).unwrap();
        for field in [
            "Id",
            "ReportPeriod",
            "Users",
            "Subscriptions",
            "Capabilities",
        ] {
            let mut bad = value.clone();
            bad.as_object_mut().unwrap().remove(field);
            assert!(
                crate::collection_contract::validate("m365", &bad).is_err(),
                "Accepted missing {field}"
            );
        }
        let mut bad = value.clone();
        bad["Subscriptions"] = json!([{"skuId":"not-a-guid"}]);
        assert!(validate(&bad).is_err());
        let mut bad = value.clone();
        bad["Capabilities"][1] = bad["Capabilities"][0].clone();
        assert!(validate(&bad).is_err());
    }
    #[test]
    fn parses_quoted_report_rows() {
        let rows = csv("Name,User Principal Name\n\"Doe, Jane\",jane@example.com\n");
        assert_eq!(rows[0]["Name"], "Doe, Jane");
    }
    #[test]
    fn microsoft_bom_does_not_hide_report_refresh_date() {
        let rows = csv(
            "\u{feff}Report Refresh Date,User Principal Name\r\n2026-12-01,fixture@example.com\r\n",
        );
        assert_eq!(rows[0]["Report Refresh Date"], "2026-12-01");
        assert!(!rows[0].contains_key("\u{feff}Report Refresh Date"));
    }
    #[test]
    fn onedrive_owner_principal_name_is_a_user_key() {
        let mut users = BTreeMap::new();
        put_report(
            &mut users,
            csv("Owner Principal Name,Last Activity Date\njane@example.com,2026-10-10\n"),
            "OneDrive",
        );
        assert_eq!(
            users["jane@example.com"]["OneDrive"]["Last Activity Date"],
            "2026-10-10"
        );
    }
}
