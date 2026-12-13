//! USGS earthquakes (`type: usgs_earthquakes`).
//!
//! Polls a USGS real-time GeoJSON summary feed (no key). One item per earthquake; revisions
//! (magnitude, location, PAGER alert) update it.
//!
//! Options:
//! * `feed`: summary feed name, e.g. `2.5_day` (default), `4.5_week`, `all_hour`, `significant_month`;
//! * `min_magnitude`: drop smaller events (default: keep all in the feed);
//! * `include_other_types`: also emit quarry blasts, explosions, ... (default `false`).

use std::fmt::Write as _;

use async_trait::async_trait;
use serde::Deserialize;
use time::OffsetDateTime;
use url::Url;
use wireroom_core::{EventKind, EventStatus, NativeSeverity, RawItem, SourceId, SourceSnapshot};

use super::{
    EventDraft, fetch_conditional, from_millis, json, keep_new, parse_options, point, scale,
};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const FEED_BASE: &str = "https://earthquake.usgs.gov/earthquakes/feed/v1.0/summary/";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default = "default_feed")]
    feed: String,
    #[serde(default)]
    min_magnitude: Option<f64>,
    #[serde(default)]
    include_other_types: bool,
}

fn default_feed() -> String {
    "2.5_day".into()
}

/// USGS earthquake feed source.
pub struct UsgsSource {
    id: SourceId,
    url: Url,
    min_magnitude: Option<f64>,
    include_other_types: bool,
    snapshot: SourceSnapshot,
}

impl UsgsSource {
    /// Builds the adapter (`url` overrides the feed URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = parse_options(def, "usgs_earthquakes")?;
        if !options
            .feed
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '.')
        {
            return Err(super::definition_error(def, "invalid usgs feed name"));
        }
        let url = super::url_or(def, &format!("{FEED_BASE}{}.geojson", options.feed))?;
        Ok(Self {
            id: def.id.clone(),
            url,
            min_magnitude: options.min_magnitude,
            include_other_types: options.include_other_types,
            snapshot: def.snapshot(),
        })
    }
}

/// Normalized severity from magnitude and the USGS PAGER alert level / tsunami flag.
pub fn severity(magnitude: f64, alert: Option<&str>, tsunami: bool) -> f32 {
    let by_magnitude = scale(magnitude, 2.5, 8.0);
    let by_alert = match alert {
        Some("red") => 0.95,
        Some("orange") => 0.8,
        Some("yellow") => 0.6,
        _ => 0.0,
    };
    let by_tsunami = if tsunami { 0.7 } else { 0.0 };
    by_magnitude.max(by_alert).max(by_tsunami)
}

fn draft(feature: &serde_json::Value, include_other_types: bool) -> Option<EventDraft> {
    let p = feature.get("properties")?;
    let id = feature.get("id")?.as_str()?;
    let kind = p
        .get("type")
        .and_then(|v| v.as_str())
        .unwrap_or("earthquake");
    if kind != "earthquake" && !include_other_types {
        return None;
    }
    let coords = feature.get("geometry")?.get("coordinates")?.as_array()?;
    let lon = coords.first()?.as_f64()?;
    let lat = coords.get(1)?.as_f64()?;
    let depth = coords.get(2).and_then(serde_json::Value::as_f64);
    let magnitude = p.get("mag").and_then(serde_json::Value::as_f64)?;
    let mag_type = p.get("magType").and_then(|v| v.as_str()).unwrap_or("M");
    let alert = p.get("alert").and_then(|v| v.as_str());
    let tsunami = p.get("tsunami").and_then(serde_json::Value::as_i64) == Some(1);
    let place = p.get("place").and_then(|v| v.as_str()).unwrap_or_default();
    let time = p
        .get("time")
        .and_then(serde_json::Value::as_i64)
        .and_then(from_millis);
    let title = p
        .get("title")
        .and_then(|v| v.as_str())
        .map_or_else(|| format!("M {magnitude:.1} - {place}"), str::to_owned);

    let mut summary = format!("Magnitude {magnitude:.1} ({mag_type})");
    if let Some(depth) = depth {
        let _ = write!(summary, ", depth {depth:.0} km");
    }
    if !place.is_empty() {
        let _ = write!(summary, ", {place}");
    }
    summary.push('.');
    if let Some(alert) = alert {
        let _ = write!(summary, " PAGER alert: {alert}.");
    }
    if tsunami {
        summary.push_str(" Tsunami information issued.");
    }

    let mut d = EventDraft::new(
        format!("usgs:{id}"),
        title,
        if kind == "earthquake" {
            EventKind::Earthquake
        } else {
            EventKind::parse(&kind.replace(' ', "-")).unwrap_or(EventKind::Other("seismic".into()))
        },
    );
    d.summary = Some(summary);
    d.url = p.get("url").and_then(|v| v.as_str()).map(str::to_owned);
    d.published_at = time;
    d.updated_at = p
        .get("updated")
        .and_then(serde_json::Value::as_i64)
        .and_then(from_millis);
    d.point = point(lon, lat);
    d.severity = severity(magnitude, alert, tsunami);
    d.native = Some(NativeSeverity {
        value: Some(magnitude),
        unit: mag_type.to_owned(),
        label: alert.map(str::to_owned),
    });
    d.status = EventStatus::Closed;
    d.starts_at = time;
    d.extra = serde_json::json!({
        "usgs": {
            "depth_km": depth,
            "status": p.get("status"),
            "significance": p.get("sig"),
            "felt": p.get("felt"),
            "tsunami": tsunami,
        }
    });
    Some(d)
}

/// Parses a USGS GeoJSON feed.
pub fn parse(
    body: &[u8],
    snapshot: &SourceSnapshot,
    min_magnitude: Option<f64>,
    include_other_types: bool,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let doc: serde_json::Value = json(body)?;
    let features = doc
        .get("features")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| SourceError::new(ErrorKind::Parse, "no features array"))?;
    Ok(features
        .iter()
        .filter_map(|f| draft(f, include_other_types))
        .filter(|d| {
            min_magnitude.is_none_or(|m| {
                d.native
                    .as_ref()
                    .and_then(|n| n.value)
                    .is_some_and(|v| v >= m)
            })
        })
        .map(|d| d.into_raw(snapshot, fetched_at))
        .collect())
}

#[async_trait]
impl Source for UsgsSource {
    fn id(&self) -> &SourceId {
        &self.id
    }

    fn kind(&self) -> SourceKind {
        SourceKind::Poll
    }

    async fn poll(
        &self,
        ctx: &FetchContext,
        state: &mut SourceState,
    ) -> Result<Vec<RawItem>, SourceError> {
        let Some(body) = fetch_conditional(ctx, &self.url, state).await? else {
            return Ok(Vec::new());
        };
        let items = parse(
            &body,
            &self.snapshot,
            self.min_magnitude,
            self.include_other_types,
            OffsetDateTime::now_utc(),
        )?;
        Ok(keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::snapshot;

    pub(crate) const FEED: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","properties":{"mag":6.1,"place":"120 km E of Hachinohe, Japan","time":1797144007883,"updated":1797145270626,"url":"https://earthquake.usgs.gov/earthquakes/eventpage/us7000abcd","alert":"yellow","status":"reviewed","tsunami":1,"sig":600,"magType":"mww","type":"earthquake","title":"M 6.1 - 120 km E of Hachinohe, Japan"},"geometry":{"type":"Point","coordinates":[142.9,40.5,35.2]},"id":"us7000abcd"},
      {"type":"Feature","properties":{"mag":2.6,"place":"5 km N of Quarry, Ohio","time":1797140000000,"updated":1797140100000,"url":"https://earthquake.usgs.gov/x","alert":null,"tsunami":0,"magType":"ml","type":"quarry blast","title":"M 2.6 Quarry Blast"},"geometry":{"type":"Point","coordinates":[-82.0,40.0,0]},"id":"qb1"},
      {"type":"Feature","properties":{"mag":3.0,"place":"Nevada","time":1797140000000,"updated":1797140100000,"type":"earthquake","magType":"ml"},"geometry":{"type":"Point","coordinates":[-117.0,38.0,7]},"id":"nn1"}
    ]}"#;

    #[test]
    fn parses_earthquakes_with_severity_and_location() {
        let now = OffsetDateTime::now_utc();
        let items = parse(FEED.as_bytes(), &snapshot(), None, false, now).unwrap();
        assert_eq!(items.len(), 2, "quarry blast skipped");
        let q = &items[0];
        assert_eq!(q.guid.as_deref(), Some("usgs:us7000abcd"));
        assert_eq!(q.title, "M 6.1 - 120 km E of Hachinohe, Japan");
        let ev = q.event.as_ref().unwrap();
        assert_eq!(ev.kind, EventKind::Earthquake);
        assert!((f32::from(ev.severity) - 0.7).abs() < 0.01, "tsunami bump");
        assert_eq!(ev.native_severity.as_ref().unwrap().value, Some(6.1));
        let loc = q.location.as_ref().unwrap();
        assert!((loc.point.lat() - 40.5).abs() < 1e-9 && (loc.point.lon() - 142.9).abs() < 1e-9);
        assert!(q.summary.as_deref().unwrap().contains("depth 35 km"));
        assert_eq!(items[1].title, "M 3.0 - Nevada", "title built when missing");

        let big = parse(FEED.as_bytes(), &snapshot(), Some(5.0), true, now).unwrap();
        assert_eq!(big.len(), 1);
    }

    #[test]
    fn severity_scale() {
        assert!(severity(2.5, None, false) < 0.01);
        assert!((severity(8.0, None, false) - 1.0).abs() < 1e-6);
        assert!((severity(4.0, Some("orange"), false) - 0.8).abs() < 1e-6);
    }
}
