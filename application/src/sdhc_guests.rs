//! SDHC guest access forms. Requested access is evidence, never a provisioning decision.
use anyhow::{ensure, Context, Result};
use serde_json::{json, Value};
use std::collections::{BTreeMap, BTreeSet};

pub const JQL: &str =
    "project = SDHC AND \"Request Type\" = \"Guest User Request (SDHC)\" ORDER BY created DESC";
pub fn fields() -> BTreeMap<String, String> {
    [
        ("requested_for", "customfield_12509"),
        ("request_type", "customfield_11800"),
    ]
    .into_iter()
    .map(|(k, v)| (k.into(), v.into()))
    .collect()
}
fn nullable(s: &str) -> Value {
    if s.trim().is_empty() {
        Value::Null
    } else {
        json!(s.trim())
    }
}
fn date(v: &Value) -> Value {
    v.as_str()
        .and_then(|s| chrono::NaiveDate::parse_from_str(s, "%Y-%m-%d").ok())
        .map(|d| json!(d.to_string()))
        .unwrap_or(Value::Null)
}
pub fn shape(issue: &Value, form: Option<&Value>, answers: &Value, site: &str) -> Result<Value> {
    let id = issue["id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit()))
        .context("SDHC issue ID missing")?;
    let key = issue["key"]
        .as_str()
        .filter(|s| {
            s.strip_prefix("SDHC-")
                .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
        })
        .context("Unexpected SDHC issue key")?;
    let f = &issue["fields"];
    ensure!(
        f["project"]["key"] == "SDHC" && f["status"]["name"].is_string(),
        "SDHC project/status missing"
    );
    let mut values = BTreeMap::new();
    let mut flags = Vec::new();
    let form_id = if let Some(form) = form {
        let form_id = form["id"].as_str().context("Guest form ID missing")?;
        uuid::Uuid::parse_str(form_id).context("Guest form ID invalid")?;
        ensure!(
            form["name"] == "Guest User Request" && form["submitted"].is_boolean(),
            "Guest form metadata malformed"
        );
        for answer in answers
            .as_array()
            .context("Guest form answers array missing")?
        {
            let label = answer["label"]
                .as_str()
                .context("Guest form answer label missing")?
                .trim();
            // Do not retain phone numbers, attachments or unrelated form answers.
            if [
                "Company Email Address",
                "First Name",
                "Last Name",
                "Company Name",
                "Business Unit",
                "Datasite Liason",
                "Datasite Liaison",
                "What do they need access to?",
                "Add/Change/Remove",
                "When should access be granted?",
                "When should access be removed/revoked?",
            ]
            .contains(&label)
            {
                ensure!(
                    !values.contains_key(label),
                    "Ambiguous guest form answer: {label}"
                );
                ensure!(
                    answer["answer"].is_string() || answer["answer"].is_null(),
                    "Malformed guest form answer: {label}"
                );
                values.insert(label, nullable(answer["answer"].as_str().unwrap_or("")));
            }
        }
        form_id
    } else {
        flags.push("MissingGuestForm");
        "missing"
    };
    let value = |label: &str| values.get(label).cloned().unwrap_or(Value::Null);
    let email = value("Company Email Address");
    let email = email
        .as_str()
        .filter(|s| {
            s.matches('@').count() == 1
                && !s.chars().any(char::is_whitespace)
                && !s.starts_with('@')
                && !s.ends_with('@')
        })
        .map(|s| json!(s.to_lowercase()))
        .unwrap_or(Value::Null);
    if email.is_null() {
        flags.push("MissingOrInvalidGuestEmail");
    }
    let start = value("When should access be granted?");
    let end = value("When should access be removed/revoked?");
    if !start.is_null() && date(&start).is_null() {
        flags.push("InvalidRequestedStartDate");
    }
    if !end.is_null() && date(&end).is_null() {
        flags.push("InvalidRequestedEndDate");
    }
    let a = value("Datasite Liason");
    let b = value("Datasite Liaison");
    ensure!(
        a.is_null() || b.is_null() || a == b,
        "Conflicting liaison fields"
    );
    let sponsor = if a.is_null() { b } else { a };
    Ok(
        json!({"Id":format!("{id}:{form_id}"),"IssueId":id,"TicketKey":key,"JiraIssueUrl":format!("{}/browse/{key}",site.trim_end_matches('/')),
        "Summary":f["summary"],"TicketStatus":f["status"]["name"],"TicketCreatedAt":f["created"],"TicketUpdatedAt":f["updated"],
        "FormId":form.map(|v|v["id"].clone()),"FormSubmitted":form.map(|v|v["submitted"].clone()),"FormUpdatedAt":form.map(|v|v["updated"].clone()),
        "GuestEmail":email,"GuestFirstName":value("First Name"),"GuestLastName":value("Last Name"),"Company":value("Company Name"),"BusinessUnit":value("Business Unit"),
        "Sponsor":sponsor,"SubmittedBy":f["creator"],"Reporter":f["reporter"],"RequestedFor":f["customfield_12509"],
        "AccessAction":value("Add/Change/Remove"),"RequestedAccess":value("What do they need access to?"),
        "RequestedStartDate":date(&start),"RequestedEndDate":date(&end),"RequestedStartDateRaw":start,"RequestedEndDateRaw":end,
        "QualityFlags":flags,"InFilter":true,"ScopeStatus":"InFilter"}),
    )
}
pub async fn collect_issue(
    jira: &crate::jira::Jira,
    config: &crate::jira::Config,
    issue: &Value,
) -> Result<Vec<Value>> {
    let key = issue["key"].as_str().context("SDHC issue key missing")?;
    let forms = jira.guest_forms(config, key, None).await?;
    let forms = forms
        .as_array()
        .context("Guest forms index is not an array")?;
    let mut rows = Vec::new();
    let mut ids = BTreeSet::new();
    for form in forms.iter().filter(|v| v["name"] == "Guest User Request") {
        let id = form["id"].as_str().context("Guest form ID missing")?;
        ensure!(ids.insert(id), "Duplicate guest form ID");
        let answers = jira.guest_forms(config, key, Some(id)).await?;
        rows.push(shape(issue, Some(form), &answers, &config.site)?);
    }
    if rows.is_empty() {
        rows.push(shape(issue, None, &json!([]), &config.site)?);
    }
    Ok(rows)
}
pub fn reconcile(
    saved: &BTreeMap<String, Value>,
    rows: Vec<Value>,
) -> Result<BTreeMap<String, Value>> {
    let mut current = BTreeMap::new();
    for row in rows {
        validate(&row)?;
        ensure!(
            current
                .insert(row["Id"].as_str().unwrap().into(), row)
                .is_none(),
            "Duplicate SDHC issue/form identity"
        );
    }
    for (key, row) in saved {
        if !current.contains_key(key) {
            let mut retained = row.clone();
            retained["InFilter"] = json!(false);
            retained["ScopeStatus"] = json!("NotInCurrentScan");
            current.insert(key.clone(), retained);
        }
    }
    Ok(current)
}
pub fn validate(row: &Value) -> Result<()> {
    let id = row["Id"].as_str().context("Guest record ID missing")?;
    let issue = row["IssueId"].as_str().context("Guest issue ID missing")?;
    ensure!(
        id == format!("{issue}:{}", row["FormId"].as_str().unwrap_or("missing")),
        "Guest record identity mismatch"
    );
    ensure!(
        row["InFilter"].is_boolean() && row["QualityFlags"].is_array(),
        "Guest record scope/quality missing"
    );
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn issue() -> Value {
        json!({"id":"101","key":"SDHC-1","fields":{"project":{"key":"SDHC"},"status":{"name":"Closed"},"creator":{"displayName":"Submitter"},"reporter":{"displayName":"Reporter"},"customfield_12509":{"displayName":"Requested for"},"customfield_12457":"wrong@example.invalid"}})
    }
    fn form() -> Value {
        json!({"id":"11111111-1111-4111-8111-111111111111","name":"Guest User Request","submitted":true})
    }
    #[test]
    fn form_fields_and_distinct_actors() {
        let row=shape(&issue(),Some(&form()),&json!([{"label":"Company Email Address","answer":" Guest@Example.invalid "},{"label":"Datasite Liason","answer":"Sponsor"},{"label":"When should access be granted?","answer":"2026-11-01"},{"label":"When should access be removed/revoked?","answer":"bad date"},{"label":"Contact Phone Number","answer":"PRIVATE"}]),"https://example.atlassian.net").unwrap();
        assert_eq!(row["GuestEmail"], "guest@example.invalid");
        assert_eq!(row["Sponsor"], "Sponsor");
        assert_eq!(row["SubmittedBy"]["displayName"], "Submitter");
        assert_eq!(row["Reporter"]["displayName"], "Reporter");
        assert_eq!(row["RequestedFor"]["displayName"], "Requested for");
        assert_eq!(row["RequestedStartDate"], "2026-11-01");
        assert!(row["RequestedEndDate"].is_null());
        assert_eq!(row["RequestedEndDateRaw"], "bad date");
        assert!(!row.to_string().contains("PRIVATE"));
    }
    #[test]
    fn missing_form_is_evidence_not_a_guessed_match() {
        let row = shape(&issue(), None, &json!([]), "https://example.atlassian.net").unwrap();
        assert!(row["GuestEmail"].is_null());
        assert!(row["RequestedStartDate"].is_null());
        validate(&row).unwrap();
        assert!(reconcile(&BTreeMap::new(), vec![row.clone(), row.clone()]).is_err());
        let saved = BTreeMap::from([(row["Id"].as_str().unwrap().into(), row)]);
        assert_eq!(
            reconcile(&saved, vec![]).unwrap().values().next().unwrap()["InFilter"],
            false
        );
    }
    #[test]
    fn malformed_and_ambiguous_answers_fail_closed() {
        assert!(shape(
            &issue(),
            Some(&form()),
            &json!({}),
            "https://example.atlassian.net"
        )
        .is_err());
        assert!(shape(&issue(),Some(&form()),&json!([{"label":"Company Email Address","answer":"a@b"},{"label":"Company Email Address","answer":"c@d"}]),"https://example.atlassian.net").is_err());
    }
}
