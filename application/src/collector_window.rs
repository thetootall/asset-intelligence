//! Shared date-window policy for timestamped Defender hunting sources.
use crate::{
    collection_contract::text,
    defender::{interval_id, retained_intervals},
};
use anyhow::{ensure, Context, Result};
use chrono::{DateTime, Duration, Utc};
use serde_json::{json, Value};
use std::collections::BTreeMap;

pub(crate) const HUNTING_HORIZON_HOURS: u32 = 720;
// Identity requests are split dynamically; leave room for collection and retries.
pub(crate) const IDENTITY_HORIZON_HOURS: u32 = 696;

pub(crate) fn horizon(source: &str) -> Option<u32> {
    match source {
        crate::defender::ENDPOINT | crate::peripherals::SOURCE | crate::binary_evidence::SOURCE => {
            Some(HUNTING_HORIZON_HOURS)
        }
        crate::identity_logons::SOURCE | crate::identity_logons::QUERIES => {
            Some(IDENTITY_HORIZON_HOURS)
        }
        _ => None,
    }
}

pub(crate) fn frozen(profile: &Value) -> Result<Option<QueryWindow>> {
    let value = &profile["scope"]["settings"]["window"];
    if profile["legacy"] == true || value.is_null() {
        // Profiles frozen before this feature and persisted execution plans never
        // adopt edits made after queueing.
        Ok(None)
    } else {
        Ok(Some(serde_json::from_value(value.clone())?))
    }
}

/// Time policy for frozen Defender hunting profiles. The Graph horizon
/// limits new reads, not the reporting window or the 180-day retained evidence.
#[derive(Clone, Debug, Default, serde::Deserialize, serde::Serialize)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub(crate) enum QueryWindow {
    #[default]
    SinceLastSuccess,
    Lookback {
        hours: u32,
    },
    Fixed {
        from_utc: DateTime<Utc>,
        to_utc: DateTime<Utc>,
    },
}

impl QueryWindow {
    pub(crate) fn validate(&self) -> Result<()> {
        match self {
            Self::SinceLastSuccess => {}
            Self::Lookback { hours } => {
                ensure!(
                    (1..=720).contains(hours),
                    "Collector lookback must be 1–720 hours"
                );
            }
            Self::Fixed { from_utc, to_utc } => {
                ensure!(from_utc < to_utc, "Collector from_utc must precede to_utc");
                ensure!(
                    *to_utc - *from_utc <= chrono::Duration::days(30),
                    "Collector fixed window must not exceed 30 days"
                );
            }
        }
        Ok(())
    }

    pub(crate) fn bounds(
        &self,
        anchor: DateTime<Utc>,
        domains: &Value,
        accepted: &[Value],
        horizon_hours: u32,
    ) -> Result<(DateTime<Utc>, DateTime<Utc>)> {
        self.validate()?;
        let floor = anchor - Duration::hours(i64::from(horizon_hours));
        match self {
            Self::SinceLastSuccess => {
                // Use accepted coverage for this exact scope, not a queued, failed,
                // or completed job timestamp, or the latest observed event.
                let last_end = accepted
                    .iter()
                    .filter(|row| row["Domains"] == *domains)
                    .map(|row| DateTime::parse_from_rfc3339(text(row, "WindowEnd")))
                    .collect::<Result<Vec<_>, _>>()?
                    .into_iter()
                    .map(|end| end.with_timezone(&Utc))
                    .max();
                let start = last_end
                    .unwrap_or_else(|| anchor - chrono::Duration::days(1))
                    .max(floor);
                ensure!(start <= anchor, "Accepted coverage is in the future");
                Ok((start, anchor))
            }
            Self::Lookback { hours } => {
                ensure!(
                    *hours <= horizon_hours,
                    "Lookback exceeds this source's upstream horizon ({horizon_hours} hours)"
                );
                Ok((anchor - chrono::Duration::hours(i64::from(*hours)), anchor))
            }
            Self::Fixed { from_utc, to_utc } => {
                ensure!(
                    *to_utc <= anchor,
                    "Collector fixed window ends in the future"
                );
                ensure!(
                    *from_utc >= floor,
                    "Collector fixed window starts outside this source's upstream horizon ({horizon_hours} hours)"
                );
                Ok((*from_utc, *to_utc))
            }
        }
    }
}

pub(crate) fn window_plan(
    start: DateTime<Utc>,
    query_end: DateTime<Utc>,
    anchor: DateTime<Utc>,
    source: &str,
    domains: &Value,
    accepted: Vec<Value>,
) -> Result<BTreeMap<String, Value>> {
    // Preserve already accepted aggregates before AND after the requested
    // range. Restrict only fresh reads; never trim an accepted aggregate.
    let candidates = retained_intervals(start, anchor, domains, accepted)?;
    let mut records = BTreeMap::new();
    for (id, mut row) in candidates {
        row["Source"] = json!(source);
        if row.get("_ReuseHash").is_some() {
            records.insert(id, row);
            continue;
        }
        let from = DateTime::parse_from_rfc3339(text(&row, "WindowStart"))?.with_timezone(&Utc);
        if from >= query_end {
            continue;
        }
        let original_to =
            DateTime::parse_from_rfc3339(text(&row, "WindowEnd"))?.with_timezone(&Utc);
        let to = original_to.min(query_end);
        row["DisplayName"] = json!(format!("{source} {from} to {to}"));
        if to == original_to {
            records.insert(id, row);
        } else {
            let id = interval_id(from, to, domains);
            row["Id"] = json!(id);
            row["WindowEnd"] = json!(to.to_rfc3339());
            records.insert(id, row);
        }
    }
    Ok(records)
}

pub(crate) fn coverage_gaps(
    rows: &BTreeMap<String, Value>,
    domains: &Value,
    floor: DateTime<Utc>,
) -> Result<Vec<Value>> {
    let mut intervals = rows
        .values()
        .map(|row| {
            Ok((
                DateTime::parse_from_rfc3339(text(row, "WindowStart"))?.with_timezone(&Utc),
                DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?.with_timezone(&Utc),
            ))
        })
        .collect::<Result<Vec<_>>>()?;
    intervals.sort();
    let mut gaps = Vec::new();
    for pair in intervals.windows(2) {
        let from = pair[0].1;
        let to = pair[1].0;
        if from < to {
            if from < floor {
                gaps.push(json!({"start":from,"end":to.min(floor),"scope":domains,"status":"Outside upstream availability"}));
            }
            if to > floor {
                gaps.push(json!({"start":from.max(floor),"end":to,"scope":domains,"status":"Not selected for this collection"}));
            }
        }
    }
    Ok(gaps)
}

impl QueryWindow {
    pub(crate) fn validate_for(&self, source: &str) -> Result<()> {
        self.validate()?;
        let hours =
            horizon(source).context("Collector does not support configurable event windows")?;
        match self {
            Self::Lookback { hours: requested } => ensure!(
                *requested <= hours,
                "Lookback exceeds this source's upstream horizon ({hours} hours)"
            ),
            Self::Fixed { from_utc, to_utc } => ensure!(
                *to_utc - *from_utc <= Duration::hours(i64::from(hours)),
                "Fixed window exceeds this source's upstream horizon ({hours} hours)"
            ),
            _ => (),
        }
        Ok(())
    }

    pub(crate) fn partitions(
        &self,
        source: &str,
        anchor: DateTime<Utc>,
        scope: &Value,
        accepted: &[Value],
    ) -> Result<ScopedPlan> {
        let hours =
            horizon(source).context("Collector does not support configurable event windows")?;
        let (from, to) = self.bounds(anchor, scope, accepted, hours)?;
        let selected = accepted
            .iter()
            .filter(|row| row["Domains"] == *scope)
            .cloned()
            .collect();
        let records = window_plan(from, to, anchor, source, scope, selected)?;
        let gaps = coverage_gaps(&records, scope, anchor - Duration::hours(i64::from(hours)))?;
        Ok(ScopedPlan {
            from,
            to,
            records,
            gaps,
        })
    }
}

pub(crate) struct ScopedPlan {
    pub(crate) from: DateTime<Utc>,
    pub(crate) to: DateTime<Utc>,
    pub(crate) records: BTreeMap<String, Value>,
    pub(crate) gaps: Vec<Value>,
}

pub(crate) fn add_metadata(
    manifest: &mut Value,
    window: &QueryWindow,
    from: DateTime<Utc>,
    to: DateTime<Utc>,
    records: &BTreeMap<String, Value>,
) -> Result<()> {
    let mut starts = Vec::new();
    let mut ends = Vec::new();
    for row in records.values() {
        starts.push(DateTime::parse_from_rfc3339(text(row, "WindowStart"))?);
        ends.push(DateTime::parse_from_rfc3339(text(row, "WindowEnd"))?);
    }
    manifest["WindowStart"] = json!(starts
        .into_iter()
        .min()
        .context("Event collector plan is empty")?
        .with_timezone(&Utc)
        .to_rfc3339());
    manifest["WindowEnd"] = json!(ends
        .into_iter()
        .max()
        .context("Event collector plan is empty")?
        .with_timezone(&Utc)
        .to_rfc3339());
    manifest["QueryWindow"] = json!(window);
    manifest["QueryWindowStart"] = json!(from.to_rfc3339());
    manifest["QueryWindowEnd"] = json!(to.to_rfc3339());
    manifest["ReusedIntervals"] = json!(records
        .values()
        .filter(|row| row.get("_ReuseHash").is_some())
        .count());
    manifest["QueriedIntervals"] = json!(records
        .values()
        .filter(|row| row.get("_ReuseHash").is_none())
        .count());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn day(day: u32) -> DateTime<Utc> {
        DateTime::parse_from_rfc3339(&format!("2026-12-{day:02}T00:00:00Z"))
            .unwrap()
            .with_timezone(&Utc)
    }

    fn accepted(id: &str, scope: Value, from: DateTime<Utc>, to: DateTime<Utc>) -> Value {
        json!({"Id":id,"Kind":"Day","Domains":scope,"WindowStart":from.to_rfc3339(),
            "WindowEnd":to.to_rfc3339(),"_ReuseHash":"fixture","_ReuseGeneration":"fixture"})
    }

    #[test]
    fn each_hunting_profile_is_incremental_without_a_thirty_day_bootstrap() {
        let sources = [
            crate::defender::ENDPOINT,
            crate::peripherals::SOURCE,
            crate::binary_evidence::SOURCE,
            crate::identity_logons::SOURCE,
            crate::identity_logons::QUERIES,
        ];
        for source in sources {
            let scope = json!(["scope"]);
            let policy = QueryWindow::default();
            let no_history = policy.partitions(source, day(10), &scope, &[]).unwrap();
            assert_eq!(
                (no_history.from, no_history.to),
                (day(9), day(10)),
                "{source}"
            );
            let prior = accepted("matching", scope.clone(), day(7), day(8));
            let other = accepted("different", json!(["other"]), day(8), day(9));
            let incremental = policy
                .partitions(source, day(10), &scope, &[prior, other])
                .unwrap();
            assert_eq!(incremental.from, day(8), "{source}");
            assert!(incremental.records.contains_key("matching"));
            assert!(!incremental.records.contains_key("different"));
            assert_eq!(
                incremental
                    .records
                    .values()
                    .filter(|row| row["_ReuseHash"].is_null())
                    .count(),
                2
            );
            assert!(incremental
                .records
                .values()
                .all(|row| row["Source"] == source));
        }
        for fixed in ["defender_cloud_apps", "defender_devices", "m365"] {
            assert!(
                QueryWindow::default().validate_for(fixed).is_err(),
                "{fixed}"
            );
        }
    }

    #[test]
    fn fixed_backfill_keeps_newer_history_and_honors_the_source_limit() {
        let scope = json!([]);
        let source = crate::peripherals::SOURCE;
        let to = day(5) + Duration::hours(6);
        let window = QueryWindow::Fixed {
            from_utc: day(5),
            to_utc: to,
        };
        let retained = accepted("newer", scope.clone(), day(8), day(9));
        let planned = window
            .partitions(source, day(10), &scope, &[retained])
            .unwrap();
        let fresh = &planned.records[&interval_id(day(5), to, &scope)];
        assert_eq!(fresh["WindowEnd"], to.to_rfc3339());
        let mut manifest = json!({});
        add_metadata(
            &mut manifest,
            &window,
            planned.from,
            planned.to,
            &planned.records,
        )
        .unwrap();
        assert_eq!(manifest["QueryWindowEnd"], to.to_rfc3339());
        assert_eq!(manifest["WindowEnd"], day(9).to_rfc3339());
        assert_eq!(manifest["QueriedIntervals"], 1);
        assert_eq!(manifest["ReusedIntervals"], 1);
        let too_wide = QueryWindow::Lookback {
            hours: HUNTING_HORIZON_HOURS,
        };
        assert!(too_wide
            .validate_for(crate::identity_logons::SOURCE)
            .is_err());
        assert!(too_wide
            .partitions(crate::identity_logons::QUERIES, day(10), &scope, &[])
            .is_err());
    }

    #[test]
    fn frozen_policy_is_respected_and_legacy_profiles_do_not_adopt_it() {
        let mut profile = json!({"scope":{"settings":{}}});
        assert!(frozen(&profile).unwrap().is_none());
        profile["scope"]["settings"]["window"] = json!({"mode":"lookback","hours":6});
        assert!(matches!(
            frozen(&profile).unwrap(),
            Some(QueryWindow::Lookback { hours: 6 })
        ));
        profile["legacy"] = json!(true);
        assert!(frozen(&profile).unwrap().is_none());
    }
}
