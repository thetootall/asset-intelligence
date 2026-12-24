//! Domain attribution uses current accepted directory UPNs and retained activity.
#[cfg(test)]
use serde_json::{json, Value};
#[cfg(test)]
use std::collections::{BTreeMap, BTreeSet};

pub fn domain(value: &str) -> Option<String> {
    let value = value.trim().to_ascii_lowercase();
    if value == "unknown" {
        return Some("Unknown".into());
    }
    (value.len() <= 253
        && value.contains('.')
        && value.split('.').all(|label| {
            !label.is_empty()
                && label.len() <= 63
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        }))
    .then_some(value)
}

#[cfg(test)]
#[derive(Default)]
struct Partition {
    days: BTreeMap<String, (u64, u64)>,
    users: Vec<Value>,
}

#[cfg(test)]
pub fn partition(apps: &[Value], people: &[Value]) -> Option<BTreeMap<String, Vec<Value>>> {
    let mut identities: BTreeMap<String, BTreeSet<String>> = BTreeMap::new();
    for person in people {
        let Some(id) = person["id"].as_str().filter(|s| !s.trim().is_empty()) else {
            continue;
        };
        let upn = person["upn"].as_str().unwrap_or("").trim();
        let name = upn
            .split_once('@')
            .filter(|(local, suffix)| !local.is_empty() && !suffix.contains('@'))
            .and_then(|(_, suffix)| domain(suffix))
            .unwrap_or_else(|| "Unknown".into());
        identities
            .entry(id.to_ascii_lowercase())
            .or_default()
            .insert(name);
    }
    let mut result: BTreeMap<String, Vec<Value>> = BTreeMap::new();
    let mut seen = BTreeSet::new();
    for app in apps {
        let id = app["AppId"].as_str().unwrap_or("").to_ascii_lowercase();
        if id.is_empty() || !seen.insert(id) {
            continue;
        }
        let daily = app["DailyActivity"].as_array()?;
        let users = app["UserActivity"].as_array()?;
        let mut parts: BTreeMap<String, Partition> = BTreeMap::new();
        let mut totals: BTreeMap<String, (u64, u64)> = BTreeMap::new();
        for row in daily {
            let date = row["Date"].as_str()?;
            let total = row["Count"].as_u64()?;
            let success = row["SuccessfulCount"].as_u64()?;
            if success > total || totals.insert(date.into(), (total, success)).is_some() {
                return None;
            }
        }
        let mut seen_users = BTreeSet::new();
        for row in users {
            let date = row["Date"].as_str()?;
            let uid = row["UserId"]
                .as_str()
                .unwrap_or("")
                .trim()
                .to_ascii_lowercase();
            if !seen_users.insert((date.to_owned(), uid.clone())) {
                return None;
            }
            let total = row["Count"].as_u64()?;
            let success = row["SuccessfulCount"].as_u64()?;
            if success > total {
                return None;
            }
            let remaining = totals.get_mut(date)?;
            remaining.0 = remaining.0.checked_sub(total)?;
            remaining.1 = remaining.1.checked_sub(success)?;
            if remaining.1 > remaining.0 {
                return None;
            }
            let name = identities
                .get(&uid)
                .filter(|values| values.len() == 1)
                .and_then(|values| values.first())
                .cloned()
                .unwrap_or_else(|| "Unknown".into());
            let part = parts.entry(name).or_default();
            let counts = part.days.entry(date.into()).or_default();
            counts.0 = counts.0.checked_add(total)?;
            counts.1 = counts.1.checked_add(success)?;
            part.users.push(row.clone());
        }
        // Events without a user projection still belong in totals, never a guessed domain.
        for (date, (total, success)) in totals {
            if total > 0 {
                let counts = parts
                    .entry("Unknown".into())
                    .or_default()
                    .days
                    .entry(date)
                    .or_default();
                counts.0 = counts.0.checked_add(total)?;
                counts.1 = counts.1.checked_add(success)?;
            }
        }
        for (name, part) in parts {
            let daily: Vec<_> = part.days.into_iter().map(|(date,(total,success))|
                json!({"Date":date,"Count":total,"SuccessfulCount":success})).collect();
            result.entry(name).or_default().push(json!({
                "AppId":app["AppId"],"ServicePrincipalId":app["ServicePrincipalId"],
                "DisplayName":app["DisplayName"],"MicrosoftFirstParty":app["MicrosoftFirstParty"],
                "DailyActivity":daily,"UserActivity":part.users
            }));
        }
    }
    Some(result)
}

#[cfg(test)]
pub fn summarize(
    meta: &Value,
    apps: &[Value],
    parts: &BTreeMap<String, Vec<Value>>,
    selected: Option<&str>,
    hide: bool,
) -> Value {
    let mut summary = crate::insights_dashboard::summarize(
        meta,
        selected
            .map(|name| parts.get(name).map(Vec::as_slice).unwrap_or(&[]))
            .unwrap_or(apps),
        hide,
    );
    let mut domains: Vec<Value> = parts.iter().map(|(name, rows)| {
        let s = crate::insights_dashboard::summarize(meta, rows, hide);
        json!({"domain":name,"successful_logins":s["successful_logins"],"failed_attempts":s["failed_attempts"],
            "active_users":s["active_users"],"active_apps":s["active_apps"]})
    }).collect();
    domains.sort_by(|a, b| {
        b["successful_logins"]
            .as_u64()
            .cmp(&a["successful_logins"].as_u64())
            .then_with(|| a["domain"].as_str().cmp(&b["domain"].as_str()))
    });
    summary["domains"] = json!(domains);
    summary
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn exact_domains_distinct_users_and_unattributed_events() {
        let meta = json!({"ThirtyDayWindowStartUtc":"2026-11-01T00:00:00Z","ThirtyDayWindowEndUtc":"2026-11-03T00:00:00Z","ThirtyDaySignInCountStatus":"Complete","UserActivityAvailable":true});
        let app = json!({"AppId":"a","DailyActivity":[{"Date":"2026-11-02","Count":10,"SuccessfulCount":7}],"UserActivity":[
            {"Date":"2026-11-02","UserId":"u1","Count":4,"SuccessfulCount":3},
            {"Date":"2026-11-02","UserId":"u2","Count":3,"SuccessfulCount":2},
            {"Date":"2026-11-02","UserId":"u3","Count":1,"SuccessfulCount":1}]});
        let mut microsoft = app.clone();
        microsoft["AppId"] = json!("b");
        microsoft["MicrosoftFirstParty"] = json!(true);
        let rows = vec![app.clone(), app, microsoft];
        let people = vec![
            json!({"id":"u1","upn":"A@GRATA.COM"}),
            json!({"id":"u2","upn":"b@blueflame.ai"}),
            json!({"id":"u3","upn":"c@notgrata.com"}),
        ];
        let parts = partition(&rows, &people).unwrap();
        let grata = summarize(&meta, &rows, &parts, Some("grata.com"), true);
        assert_eq!(grata["successful_logins"], 3);
        assert_eq!(grata["failed_attempts"], 1);
        assert_eq!(grata["active_users"], 1);
        assert_eq!(
            summarize(&meta, &rows, &parts, Some("grata.com"), false)["successful_logins"],
            6
        );
        assert_eq!(
            summarize(&meta, &rows, &parts, Some("Unknown"), true)["successful_logins"],
            1
        );
        assert_eq!(
            summarize(&meta, &rows, &parts, Some("absent.com"), true)["successful_logins"],
            0
        );
        assert_eq!(
            grata["domains"]
                .as_array()
                .unwrap()
                .iter()
                .map(|r| r["successful_logins"].as_u64().unwrap())
                .sum::<u64>(),
            7
        );
        let mut incomplete = rows[0].clone();
        incomplete["UserActivity"][0]
            .as_object_mut()
            .unwrap()
            .remove("Count");
        assert!(partition(&[incomplete], &people).is_none());
        assert!(domain("grata.com.evil/path").is_none());
    }
}
