//! Bounded, identity-free quality measurements from Graph call-record sessions.
use anyhow::{bail, ensure, Context, Result};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;

const MAX_PAGES: usize = 80;
const MAX_SESSIONS: u32 = 10_000;
const MAX_SEGMENTS: u32 = 50_000;

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct Metric {
    average_sample_count: u64,
    mean_of_stream_averages: Option<f64>,
    peak_sample_count: u64,
    peak_of_stream_maxima: Option<f64>,
}

impl Metric {
    fn observe(&mut self, average: Option<f64>, peak: Option<f64>) {
        self.merge(&Self {
            average_sample_count: u64::from(average.is_some()),
            mean_of_stream_averages: average,
            peak_sample_count: u64::from(peak.is_some()),
            peak_of_stream_maxima: peak,
        });
    }

    fn merge(&mut self, other: &Self) {
        if let Some(other_mean) = other.mean_of_stream_averages {
            let total = self.average_sample_count + other.average_sample_count;
            if total > 0 {
                let mean = self.mean_of_stream_averages.unwrap_or(other_mean);
                self.mean_of_stream_averages = Some(
                    mean + (other_mean - mean) * (other.average_sample_count as f64 / total as f64),
                );
                self.average_sample_count = total;
            }
        }
        if let Some(peak) = other.peak_of_stream_maxima {
            self.peak_sample_count += other.peak_sample_count;
            self.peak_of_stream_maxima =
                Some(self.peak_of_stream_maxima.map_or(peak, |old| old.max(peak)));
        }
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct AudioQuality {
    streams: u64,
    packet_loss_percent: Metric,
    jitter_ms: Metric,
    round_trip_ms: Metric,
}

impl AudioQuality {
    fn stream(&mut self, row: &Value) {
        self.streams += 1;
        self.packet_loss_percent.observe(
            loss_percent(&row["averagePacketLossRate"]),
            loss_percent(&row["maxPacketLossRate"]),
        );
        self.jitter_ms.observe(
            duration_ms(row["averageAudioNetworkJitter"].as_str()),
            duration_ms(row["maxAudioNetworkJitter"].as_str()),
        );
        self.round_trip_ms.observe(
            duration_ms(row["averageRoundTripTime"].as_str()),
            duration_ms(row["maxRoundTripTime"].as_str()),
        );
    }

    fn merge(&mut self, other: &Self) {
        self.streams += other.streams;
        self.packet_loss_percent.merge(&other.packet_loss_percent);
        self.jitter_ms.merge(&other.jitter_ms);
        self.round_trip_ms.merge(&other.round_trip_ms);
    }
}

fn loss_percent(value: &Value) -> Option<f64> {
    value
        .as_f64()
        .filter(|loss| (0.0..=1.0).contains(loss))
        .map(|ratio| ratio * 100.0)
}

type Directions = std::collections::BTreeMap<String, AudioQuality>;

fn merge_directions(target: &mut Directions, source: &Directions) {
    for (direction, stats) in source {
        target.entry(direction.clone()).or_default().merge(stats);
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
struct SessionDetail {
    ordinal: u32,
    started_at: Option<chrono::DateTime<chrono::Utc>>,
    ended_at: Option<chrono::DateTime<chrono::Utc>>,
    modalities: Vec<String>,
    segments: u32,
    audio_by_direction: Directions,
}

impl SessionDetail {
    fn new(ordinal: u32, row: &Value) -> Result<Self> {
        let timestamp = |field: &str| {
            row[field]
                .as_str()
                .and_then(|value| chrono::DateTime::parse_from_rfc3339(value).ok())
                .map(|value| value.with_timezone(&chrono::Utc))
        };
        let mut modalities: Vec<_> = optional_array(row, "modalities")?
            .iter()
            .filter_map(Value::as_str)
            .filter(|label| {
                matches!(
                    *label,
                    "audio" | "video" | "videoBasedScreenSharing" | "data" | "screenSharing"
                )
            })
            .map(str::to_owned)
            .collect();
        modalities.sort_unstable();
        modalities.dedup();
        Ok(Self {
            ordinal,
            started_at: timestamp("startDateTime"),
            ended_at: timestamp("endDateTime"),
            modalities,
            ..Self::default()
        })
    }

    fn segment(&mut self, segment: &Value) -> Result<()> {
        self.segments += 1;
        for media in optional_array(segment, "media")? {
            let audio_label = media["label"].as_str().is_some_and(|label| {
                label
                    .split(|c: char| !c.is_ascii_alphanumeric())
                    .any(|part| part.eq_ignore_ascii_case("audio"))
            });
            for stream in optional_array(media, "streams")? {
                let audio_codec = stream["audioCodec"].as_str().is_some_and(|codec| {
                    !codec.is_empty()
                        && !matches!(codec, "unknown" | "invalid" | "unknownFutureValue")
                });
                if !audio_label && !audio_codec {
                    continue;
                }
                let direction = match stream["streamDirection"].as_str() {
                    Some("callerToCallee") => "callerToCallee",
                    Some("calleeToCaller") => "calleeToCaller",
                    _ => "unknown",
                };
                self.audio_by_direction
                    .entry(direction.to_owned())
                    .or_default()
                    .stream(stream);
            }
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Default, Deserialize, Serialize)]
pub struct Quality {
    session_count: u32,
    segment_count: u32,
    audio_by_direction: Directions,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    sessions: Vec<SessionDetail>,
}

impl Quality {
    /// Daily aggregates include the stream statistics, never per-session detail.
    pub fn merge(&mut self, other: &Self) {
        self.session_count = self.session_count.saturating_add(other.session_count);
        self.segment_count = self.segment_count.saturating_add(other.segment_count);
        merge_directions(&mut self.audio_by_direction, &other.audio_by_direction);
    }

    fn push_session(&mut self, session: SessionDetail) {
        merge_directions(&mut self.audio_by_direction, &session.audio_by_direction);
        self.session_count += 1;
        self.sessions.push(session);
    }

    fn observe_segment(&mut self, session: &mut SessionDetail, segment: &Value) -> Result<()> {
        self.segment_count += 1;
        ensure!(
            self.segment_count <= MAX_SEGMENTS,
            "Teams call exceeded segment budget"
        );
        session.segment(segment)
    }
}

fn optional_array<'a>(value: &'a Value, property: &str) -> Result<&'a [Value]> {
    match value.get(property) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(rows)) => Ok(rows),
        Some(_) => bail!("Teams Graph field {property} is not an array"),
    }
}

fn duration_ms(value: Option<&str>) -> Option<f64> {
    // Graph call media uses ISO 8601 durations; accept the usual H/M/S forms.
    let mut text = value?.strip_prefix("PT")?;
    let mut seconds = 0.0;
    let mut previous_rank = 4;
    while !text.is_empty() {
        let pos = text.find(|ch: char| !(ch.is_ascii_digit() || ch == '.'))?;
        let quantity: f64 = text[..pos].parse().ok()?;
        if !quantity.is_finite() {
            return None;
        }
        let (rank, multiplier) = match text.as_bytes()[pos] {
            b'H' => (3, 3600.0),
            b'M' => (2, 60.0),
            b'S' => (1, 1.0),
            _ => return None,
        };
        if rank >= previous_rank {
            return None;
        }
        previous_rank = rank;
        seconds += quantity * multiplier;
        text = &text[pos + 1..];
    }
    let milliseconds = seconds * 1000.0;
    (previous_rank != 4 && milliseconds.is_finite()).then_some(milliseconds)
}

fn next_link(value: &Value, property: &str) -> Result<Option<String>> {
    match value.get(property) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(url)) if !url.is_empty() => Ok(Some(url.clone())),
        Some(_) => bail!("Teams Graph returned an invalid pagination cursor"),
    }
}

async fn page(graph: &mut crate::graph::Graph, seen: &mut HashSet<String>, url: String) -> Result<Value> {
    ensure!(
        seen.len() < MAX_PAGES,
        "Teams call exceeded pagination budget; incomplete call detail was discarded"
    );
    ensure!(
        seen.insert(url.clone()),
        "Teams Graph repeated a pagination cursor"
    );
    let body = graph.get(&url).await?;
    ensure!(
        body.get("error").is_none(),
        "Teams Graph returned an error or partial page"
    );
    Ok(body)
}

fn value_rows(body: &Value) -> Result<&[Value]> {
    body["value"]
        .as_array()
        .map(Vec::as_slice)
        .context("Teams Graph page is missing the value array")
}

/// Keep only counters and numeric stream summaries. The response may contain
/// participant and device identifiers; it never reaches job staging or logs.
pub async fn collect(graph: &mut crate::graph::Graph, call_id: &str) -> Result<Quality> {
    uuid::Uuid::parse_str(call_id).context("Teams Graph returned an invalid call record ID")?;
    let mut result = Quality::default();
    let mut seen = HashSet::new();
    let mut next = Some(format!(
        "communications/callRecords/{call_id}/sessions?$expand=segments"
    ));
    while let Some(url) = next.take() {
        let body = page(graph, &mut seen, url).await?;
        for session in value_rows(&body)? {
            ensure!(
                result.session_count < MAX_SESSIONS,
                "Teams call exceeded session budget"
            );
            let mut detail = SessionDetail::new(result.session_count + 1, session)?;
            for segment in optional_array(session, "segments")? {
                result.observe_segment(&mut detail, segment)?;
            }
            let mut nested = next_link(session, "segments@odata.nextLink")?;
            while let Some(url) = nested.take() {
                let segments = page(graph, &mut seen, url).await?;
                for segment in value_rows(&segments)? {
                    result.observe_segment(&mut detail, segment)?;
                }
                nested = next_link(&segments, "@odata.nextLink")?;
            }
            result.push_session(detail);
        }
        next = next_link(&body, "@odata.nextLink")?;
    }
    Ok(result)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn segment(streams: Value) -> Value {
        json!({"media": [{"label":"main-audio",
            "callerNetwork":{"ipAddress":"192.0.2.20"},"streams":streams}]})
    }

    #[test]
    fn reconnect_keeps_sessions_directions_native_peaks_and_missing_values_separate() {
        let mut call = Quality::default();
        let mut first = SessionDetail::new(1, &json!({"modalities":["audio"]})).unwrap();
        call.observe_segment(
            &mut first,
            &segment(json!([
                {"streamDirection":"callerToCallee","averagePacketLossRate":0.0138,
                 "maxPacketLossRate":0.05,"averageAudioNetworkJitter":"PT0.043S",
                 "maxAudioNetworkJitter":"PT0.075S","averageRoundTripTime":"PT0.05S",
                 "maxRoundTripTime":"PT0.088S"},
                {"streamDirection":"calleeToCaller","averageAudioNetworkJitter":"PT0.015S"}
            ])),
        )
        .unwrap();
        call.push_session(first);
        let mut second = SessionDetail::new(2, &json!({"modalities":["audio"]})).unwrap();
        call.observe_segment(
            &mut second,
            &segment(json!([
                {"streamDirection":"callerToCallee","averagePacketLossRate":0,
                 "averageAudioNetworkJitter":null,"maxRoundTripTime":"PT0.065S"}
            ])),
        )
        .unwrap();
        call.push_session(second);
        let incoming = &call.audio_by_direction["callerToCallee"];
        assert_eq!(call.session_count, 2);
        assert_eq!(call.sessions.len(), 2);
        assert_eq!(incoming.packet_loss_percent.average_sample_count, 2);
        assert!((incoming.packet_loss_percent.mean_of_stream_averages.unwrap() - 0.69).abs() < 1e-9);
        assert_eq!(incoming.packet_loss_percent.peak_of_stream_maxima, Some(5.0));
        assert_eq!(incoming.jitter_ms.average_sample_count, 1);
        assert_eq!(incoming.jitter_ms.mean_of_stream_averages, Some(43.0));
        assert_eq!(incoming.jitter_ms.peak_of_stream_maxima, Some(75.0));
        assert_eq!(incoming.round_trip_ms.peak_of_stream_maxima, Some(88.0));
        assert_eq!(
            call.sessions[1].audio_by_direction["callerToCallee"]
                .jitter_ms
                .mean_of_stream_averages,
            None
        );
        let stored = serde_json::to_string(&call).unwrap();
        assert!(!stored.contains("192.0.2.20"));
        assert!(!stored.contains("callerNetwork"));

        let mut day = Quality::default();
        day.merge(&call);
        assert!(day.sessions.is_empty());
        assert_eq!(day.session_count, 2);
        assert_eq!(
            day.audio_by_direction["callerToCallee"]
                .jitter_ms
                .peak_of_stream_maxima,
            Some(75.0)
        );
    }
}
