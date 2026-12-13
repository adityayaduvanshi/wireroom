//! GDACS global disaster alerts (`type: gdacs`).
//!
//! Polls the GDACS event list (GeoJSON, no key): earthquakes, tropical cyclones, floods,
//! volcanoes, droughts and forest fires with their Green / Orange / Red alert level. Each event
//! is one item; new episodes (revisions) update it.
//!
//! gdacs.org's robots.txt limits automated access to one request a minute within a daily visit
//! window; the fetcher honours both (see [`crate::robots`]).
//!
//! Options:
//! * `event_types`: GDACS codes (default `EQ, TC, FL, VO, DR, WF`);
//! * `alert_levels`: `Green`, `Orange`, `Red` (default all three).

use async_trait::async_trait;
use serde::Deserialize;
use time::macros::format_description;
use time::{OffsetDateTime, PrimitiveDateTime};
use url::Url;
use wireroom_core::{EventKind, EventStatus, NativeSeverity, RawItem, SourceId, SourceSnapshot};

use super::{EventDraft, fetch_conditional, json, keep_new, parse_options, point, scale};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const API: &str = "https://www.gdacs.org/gdacsapi/api/events/geteventlist/SEARCH";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default = "default_types")]
    event_types: Vec<String>,
    #[serde(default = "default_levels")]
    alert_levels: Vec<String>,
}

fn default_types() -> Vec<String> {
    ["EQ", "TC", "FL", "VO", "DR", "WF"]
        .map(str::to_owned)
        .to_vec()
}

fn default_levels() -> Vec<String> {
    ["Green", "Orange", "Red"].map(str::to_owned).to_vec()
}

/// GDACS source.
pub struct GdacsSource {
    id: SourceId,
    url: Url,
    snapshot: SourceSnapshot,
}

impl GdacsSource {
    /// Builds the adapter (`url` overrides the API URL entirely).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = parse_options(def, "gdacs")?;
        let valid = |v: &String| !v.is_empty() && v.chars().all(|c| c.is_ascii_alphabetic());
        if options.event_types.is_empty()
            || options.alert_levels.is_empty()
            || !options.event_types.iter().all(valid)
            || !options.alert_levels.iter().all(valid)
        {
            return Err(super::definition_error(
                def,
                "event_types and alert_levels must be non-empty lists of letter codes",
            ));
        }
        let url = if let Some(url) = &def.url {
            url.clone()
        } else {
            let mut url =
                Url::parse(API).map_err(|e| super::definition_error(def, &e.to_string()))?;
            url.query_pairs_mut()
                .append_pair("eventlist", &options.event_types.join(";"))
                .append_pair("alertlevel", &options.alert_levels.join(";"));
            url
        };
        Ok(Self {
            id: def.id.clone(),
            url,
            snapshot: def.snapshot(),
        })
    }
}

/// GDACS dates are UTC without an offset, sometimes with fractional seconds.
fn parse_time(value: Option<&serde_json::Value>) -> Option<OffsetDateTime> {
    let s = value?.as_str()?;
    let s = s.split('.').next().unwrap_or(s).trim_end_matches('Z');
    PrimitiveDateTime::parse(
        s,
        format_description!("[year]-[month]-[day]T[hour]:[minute]:[second]"),
    )
    .ok()
    .map(PrimitiveDateTime::assume_utc)
}

fn kind(code: &str) -> EventKind {
    match code {
        "EQ" => EventKind::Earthquake,
        "TC" => EventKind::Cyclone,
        "FL" => EventKind::Flood,
        "VO" => EventKind::Volcano,
        "DR" => EventKind::Drought,
        "WF" => EventKind::Wildfire,
        other => EventKind::parse(&other.to_ascii_lowercase())
            .unwrap_or_else(|_| EventKind::Other("disaster".into())),
    }
}

/// Normalized severity: the alert level, raised by the physical measure where it is comparable.
pub fn severity(level: &str, code: &str, value: Option<f64>, unit: Option<&str>) -> f32 {
    let by_level: f32 = match level.to_ascii_lowercase().as_str() {
        "red" => 0.9,
        "orange" => 0.6,
        _ => 0.25,
    };
    let by_value = match (code, value, unit) {
        ("EQ", Some(m), _) => super::usgs::severity(m, None, false),
        ("TC", Some(kmh), Some("km/h")) => scale(kmh, 63.0, 280.0) * 0.9,
        _ => 0.0,
    };
    by_level.max(by_value)
}

fn draft(feature: &serde_json::Value) -> Option<EventDraft> {
    let p = feature.get("properties")?;
    let code = p.get("eventtype")?.as_str()?;
    let event_id = p.get("eventid")?.as_i64()?;
    let level = p
        .get("alertlevel")
        .and_then(|v| v.as_str())
        .unwrap_or("Green");
    let name = p
        .get("name")
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or("Disaster alert");
    let sev = p.get("severitydata");
    let value = sev
        .and_then(|s| s.get("severity"))
        .and_then(serde_json::Value::as_f64);
    let unit = sev
        .and_then(|s| s.get("severityunit"))
        .and_then(|v| v.as_str());
    let text = sev
        .and_then(|s| s.get("severitytext"))
        .and_then(|v| v.as_str())
        .filter(|s| !s.trim().is_empty());
    let geometry = feature.get("geometry").and_then(super::geometry);
    let point = match &geometry {
        Some(wireroom_core::Geometry::Point(p)) => point(p.0[0], p.0[1]),
        _ => None,
    };
    let from = parse_time(p.get("fromdate"));
    let to = parse_time(p.get("todate"));
    let current = p.get("iscurrent").and_then(|v| v.as_str()) == Some("true");
    let affected: Vec<String> = p
        .get("affectedcountries")
        .and_then(serde_json::Value::as_array)
        .map_or_default(|list| {
            list.iter()
                .filter_map(|c| c.get("iso2").and_then(|v| v.as_str()).map(str::to_owned))
                .collect()
        });

    let mut d = EventDraft::new(
        format!("gdacs:{code}:{event_id}"),
        format!("{level} alert: {name}"),
        kind(code),
    );
    d.summary = text.map(str::to_owned).or_else(|| {
        p.get("description")
            .and_then(|v| v.as_str())
            .map(str::to_owned)
    });
    d.url = p
        .get("url")
        .and_then(|u| u.get("report"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    d.published_at = from;
    d.updated_at = parse_time(p.get("datemodified")).or(to);
    d.point = point;
    d.country = (affected.len() == 1).then(|| affected[0].clone());
    d.severity = severity(level, code, value, unit);
    d.native = Some(NativeSeverity {
        value,
        unit: "gdacs_alert".into(),
        label: Some(level.to_ascii_lowercase()),
    });
    d.status = if current {
        EventStatus::Active
    } else {
        EventStatus::Closed
    };
    d.starts_at = from;
    d.ends_at = to.filter(|t| from.is_none_or(|f| *t > f));
    d.extra = serde_json::json!({
        "gdacs": {
            "event_type": code,
            "episode_id": p.get("episodeid"),
            "alert_score": p.get("alertscore"),
            "measure": text,
            "affected_countries": affected,
        }
    });
    Some(d)
}

/// Parses a GDACS event list.
pub fn parse(
    body: &[u8],
    snapshot: &SourceSnapshot,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let doc: serde_json::Value = json(body)?;
    let features = doc
        .get("features")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| SourceError::new(ErrorKind::Parse, "no features array"))?;
    Ok(features
        .iter()
        .filter_map(draft)
        .map(|d| d.into_raw(snapshot, fetched_at))
        .collect())
}

#[async_trait]
impl Source for GdacsSource {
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
        let items = parse(&body, &self.snapshot, OffsetDateTime::now_utc())?;
        Ok(keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::{definition, snapshot};

    const LIST: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","geometry":{"type":"Point","coordinates":[129.1467,-4.0636]},"properties":{"eventtype":"EQ","eventid":1582442,"episodeid":1752297,"name":"Earthquake in Indonesia","description":"Earthquake in Indonesia","url":{"report":"https://www.gdacs.org/report.aspx?eventid=1582442&episodeid=1752297&eventtype=EQ"},"alertlevel":"Green","alertscore":1,"iscurrent":"true","fromdate":"2026-12-13T06:06:38","todate":"2026-12-13T06:06:38","datemodified":"2026-12-13T06:46:43","affectedcountries":[{"iso2":"ID","iso3":"IDN","countryname":"Indonesia"}],"severitydata":{"severity":4.5,"severitytext":"Magnitude 4.5M, Depth:115.297km","severityunit":"M"}}},
      {"type":"Feature","geometry":{"type":"Point","coordinates":[60.1,-15.2]},"properties":{"eventtype":"TC","eventid":1001234,"episodeid":12,"name":"Tropical Cyclone BERTRAND-27","alertlevel":"Orange","iscurrent":"true","fromdate":"2026-12-03T06:00:00","todate":"2026-12-13T00:00:00","datemodified":"2026-12-13T01:00:00.123","affectedcountries":[],"severitydata":{"severity":242.776224,"severitytext":"Intense Tropical Cyclone (maximum wind speed of 243 km/h)","severityunit":"km/h"}}}
    ]}"#;

    #[test]
    fn parses_alerts() {
        let items = parse(LIST.as_bytes(), &snapshot(), OffsetDateTime::now_utc()).unwrap();
        assert_eq!(items.len(), 2);
        let eq = &items[0];
        assert_eq!(eq.title, "Green alert: Earthquake in Indonesia");
        assert_eq!(eq.guid.as_deref(), Some("gdacs:EQ:1582442"));
        assert_eq!(eq.location.as_ref().unwrap().country.as_deref(), Some("ID"));
        let ev = eq.event.as_ref().unwrap();
        assert_eq!(ev.status, EventStatus::Active);
        assert!(ev.ends_at.is_none(), "instant event");
        let tc = items[1].event.as_ref().unwrap();
        assert_eq!(tc.kind, EventKind::Cyclone);
        assert!(f32::from(tc.severity) > 0.6, "{}", f32::from(tc.severity));
        assert!(tc.ends_at.is_some());
        assert!(items[1].location.as_ref().unwrap().country.is_none());
        assert_eq!(
            items[1].updated_at.unwrap().unix_timestamp(),
            parse_time(Some(&serde_json::json!("2026-12-13T01:00:00")))
                .unwrap()
                .unix_timestamp()
        );
    }

    #[test]
    fn builds_query_from_options() {
        let def = definition(
            "gdacs",
            None,
            serde_json::json!({"event_types": ["EQ", "TC"]}),
        );
        let s = GdacsSource::from_definition(&def).unwrap();
        assert!(s.url.as_str().contains("eventlist=EQ%3BTC"), "{}", s.url);
        let bad = definition(
            "gdacs",
            None,
            serde_json::json!({"alert_levels": ["Red&x=1"]}),
        );
        assert!(GdacsSource::from_definition(&bad).is_err());
    }
}
