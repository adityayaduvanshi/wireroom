//! NASA EONET natural events (`type: nasa_eonet`).
//!
//! Polls EONET's GeoJSON event list (no key). EONET returns one feature per observation; the
//! adapter groups them by event, so a storm becomes one item whose footprint is its track and
//! whose position is the latest observation.
//!
//! Options:
//! * `exclude_categories`: EONET category ids to skip (e.g. `seaLakeIce`).

use std::collections::BTreeMap;
use std::fmt::Write as _;

use async_trait::async_trait;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use url::Url;
use wireroom_core::{
    EventKind, EventStatus, Geometry, NativeSeverity, Position, RawItem, SourceId, SourceSnapshot,
};

use super::{EventDraft, fetch_conditional, json, keep_new, parse_options, point, scale};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const API: &str = "https://eonet.gsfc.nasa.gov/api/v3/events/geojson?status=open&days=30";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    exclude_categories: Vec<String>,
}

/// NASA EONET source.
pub struct EonetSource {
    id: SourceId,
    url: Url,
    exclude: Vec<String>,
    snapshot: SourceSnapshot,
}

impl EonetSource {
    /// Builds the adapter (`url` overrides the API URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = parse_options(def, "nasa_eonet")?;
        Ok(Self {
            id: def.id.clone(),
            url: super::url_or(def, API)?,
            exclude: options.exclude_categories,
            snapshot: def.snapshot(),
        })
    }
}

fn kind(category: &str, title: &str) -> EventKind {
    let lower = title.to_lowercase();
    let tropical = ["tropical", "typhoon", "hurricane", "cyclone"]
        .iter()
        .any(|w| lower.contains(w));
    match category {
        "wildfires" => EventKind::Wildfire,
        "severeStorms" if tropical => EventKind::Cyclone,
        "severeStorms" => EventKind::SevereWeather,
        "volcanoes" => EventKind::Volcano,
        "floods" => EventKind::Flood,
        "drought" => EventKind::Drought,
        "earthquakes" => EventKind::Earthquake,
        "seaLakeIce" => EventKind::Other("sea-ice".into()),
        "dustHaze" => EventKind::Other("dust-haze".into()),
        "landslides" => EventKind::Other("landslide".into()),
        "snow" => EventKind::Other("snow".into()),
        "tempExtremes" => EventKind::Other("temperature-extreme".into()),
        "waterColor" => EventKind::Other("water-color".into()),
        "manmade" => EventKind::Other("manmade".into()),
        _ => EventKind::Other("natural-event".into()),
    }
}

/// Normalized severity from EONET's magnitude, where the category has a comparable one.
pub fn severity(kind: &EventKind, value: Option<f64>, unit: Option<&str>) -> f32 {
    match (kind, value, unit) {
        (EventKind::Cyclone | EventKind::SevereWeather, Some(kts), Some("kts")) => {
            0.2 + 0.75 * scale(kts, 34.0, 140.0)
        }
        (EventKind::Wildfire, Some(acres), Some("acres")) if acres > 0.0 => {
            scale(acres.log10(), 2.0, 6.0).max(0.15)
        }
        (EventKind::Volcano, _, _) => 0.5,
        (EventKind::Cyclone, _, _) => 0.45,
        _ => 0.3,
    }
}

/// `2025-02-21 00:00:00` (UTC), as in `geometryDates`.
fn space_time(s: &str) -> Option<OffsetDateTime> {
    time::PrimitiveDateTime::parse(
        s,
        time::macros::format_description!("[year]-[month]-[day] [hour]:[minute]:[second]"),
    )
    .ok()
    .map(time::PrimitiveDateTime::assume_utc)
}

fn time(value: Option<&serde_json::Value>) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(value?.as_str()?, &Rfc3339).ok()
}

/// Observations of one event: `(date, position, magnitude, unit)`.
type Observation = (OffsetDateTime, Position, Option<f64>, Option<String>);

#[derive(Default)]
struct Grouped {
    properties: serde_json::Value,
    observations: Vec<Observation>,
}

fn observations(feature: &serde_json::Value, props: &serde_json::Value) -> Vec<Observation> {
    let Some(geometry) = feature.get("geometry").and_then(super::geometry) else {
        return Vec::new();
    };
    let magnitude = props
        .get("magnitudeValue")
        .and_then(serde_json::Value::as_f64);
    let unit = props
        .get("magnitudeUnit")
        .and_then(|v| v.as_str())
        .map(str::to_owned);
    match geometry {
        Geometry::Point(p) => {
            time(props.get("date")).map_or_default(|t| vec![(t, p, magnitude, unit)])
        }
        Geometry::LineString(line) => {
            let dates: Vec<Option<OffsetDateTime>> = props
                .get("geometryDates")
                .and_then(serde_json::Value::as_array)
                .map_or_default(|d| d.iter().map(|v| v.as_str().and_then(space_time)).collect());
            line.into_iter()
                .zip(dates)
                .filter_map(|(p, t)| t.map(|t| (t, p, None, None)))
                .collect()
        }
        // Areas are kept as one observation at the area's centre.
        other => match (super::representative_point(&other), time(props.get("date"))) {
            (Some(c), Some(t)) => vec![(t, Position([c.lon(), c.lat()]), magnitude, unit)],
            _ => Vec::new(),
        },
    }
}

fn draft(id: &str, group: Grouped) -> Option<EventDraft> {
    let Grouped {
        properties: p,
        mut observations,
    } = group;
    observations.sort_by_key(|o| o.0);
    let first = observations.first()?;
    let last = observations.last()?;
    let title = p.get("title")?.as_str()?.trim().to_owned();
    let category = p
        .get("categories")
        .and_then(serde_json::Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("id"))
        .and_then(|v| v.as_str())
        .unwrap_or_default();
    let category_title = p
        .get("categories")
        .and_then(serde_json::Value::as_array)
        .and_then(|c| c.first())
        .and_then(|c| c.get("title"))
        .and_then(|v| v.as_str())
        .unwrap_or("Natural event");
    let kind = kind(category, &title);
    let (magnitude, unit) = observations
        .iter()
        .rev()
        .find(|o| o.2.is_some())
        .map_or((None, None), |o| (o.2, o.3.clone()));
    let closed = time(p.get("closed"));
    let source_url = p
        .get("sources")
        .and_then(serde_json::Value::as_array)
        .and_then(|s| s.first())
        .and_then(|s| s.get("url"))
        .and_then(|v| v.as_str())
        .map(str::to_owned);

    let mut track: Vec<Position> = observations.iter().map(|o| o.1).collect();
    track.dedup();
    let mut d = EventDraft::new(format!("eonet:{id}"), title, kind.clone());
    let mut summary = category_title.to_owned();
    if let (Some(m), Some(u)) = (magnitude, unit.as_deref()) {
        let _ = write!(summary, ": {m} {u}");
    }
    if track.len() > 1 {
        let _ = write!(summary, ", {} positions tracked", track.len());
    }
    summary.push('.');
    d.summary = Some(summary);
    d.url = source_url.or_else(|| p.get("link").and_then(|v| v.as_str()).map(str::to_owned));
    d.published_at = Some(first.0);
    d.updated_at = Some(last.0);
    d.point = point(last.1.0[0], last.1.0[1]);
    d.geometry = (track.len() > 1).then_some(Geometry::LineString(track));
    d.severity = severity(&kind, magnitude, unit.as_deref());
    d.native = magnitude.map(|m| NativeSeverity {
        value: Some(m),
        unit: unit.clone().unwrap_or_default(),
        label: None,
    });
    d.status = if closed.is_some() {
        EventStatus::Closed
    } else {
        EventStatus::Active
    };
    d.starts_at = Some(first.0);
    d.ends_at = closed;
    d.extra = serde_json::json!({ "eonet": { "id": id, "category": category } });
    Some(d)
}

/// Parses an EONET GeoJSON event list.
pub fn parse(
    body: &[u8],
    snapshot: &SourceSnapshot,
    exclude: &[String],
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let doc: serde_json::Value = json(body)?;
    let features = doc
        .get("features")
        .and_then(serde_json::Value::as_array)
        .ok_or_else(|| SourceError::new(ErrorKind::Parse, "no features array"))?;
    let mut groups: BTreeMap<String, Grouped> = BTreeMap::new();
    for feature in features {
        let Some(props) = feature.get("properties") else {
            continue;
        };
        let Some(id) = props.get("id").and_then(|v| v.as_str()) else {
            continue;
        };
        let category = props
            .get("categories")
            .and_then(serde_json::Value::as_array)
            .and_then(|c| c.first())
            .and_then(|c| c.get("id"))
            .and_then(|v| v.as_str())
            .unwrap_or_default();
        if exclude.iter().any(|e| e == category) {
            continue;
        }
        let obs = observations(feature, props);
        let group = groups.entry(id.to_owned()).or_default();
        if group.properties.is_null() {
            group.properties = props.clone();
        }
        group.observations.extend(obs);
    }
    Ok(groups
        .into_iter()
        .filter_map(|(id, group)| draft(&id, group))
        .map(|d| d.into_raw(snapshot, fetched_at))
        .collect())
}

#[async_trait]
impl Source for EonetSource {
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
            &self.exclude,
            OffsetDateTime::now_utc(),
        )?;
        Ok(keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::snapshot;

    const EVENTS: &str = r#"{"type":"FeatureCollection","features":[
      {"type":"Feature","properties":{"id":"EONET_1","title":"Tropical Cyclone Kaani","link":"https://eonet.gsfc.nasa.gov/api/v3/events/EONET_1","closed":null,"date":"2026-12-08T06:00:00Z","magnitudeValue":35.0,"magnitudeUnit":"kts","categories":[{"id":"severeStorms","title":"Severe Storms"}],"sources":[{"id":"JTWC","url":"https://www.metoc.navy.mil/jtwc/x"}]},"geometry":{"type":"Point","coordinates":[80.8,3.6]}},
      {"type":"Feature","properties":{"id":"EONET_1","title":"Tropical Cyclone Kaani","closed":null,"date":"2026-12-09T06:00:00Z","magnitudeValue":65.0,"magnitudeUnit":"kts","categories":[{"id":"severeStorms","title":"Severe Storms"}]},"geometry":{"type":"Point","coordinates":[82.0,5.1]}},
      {"type":"Feature","properties":{"id":"EONET_2","title":"Karangtang Volcano, Indonesia","closed":null,"date":"2026-12-08T00:00:00Z","categories":[{"id":"volcanoes","title":"Volcanoes"}]},"geometry":{"type":"Point","coordinates":[125.407,2.781]}},
      {"type":"Feature","properties":{"id":"EONET_3","title":"Iceberg A85","closed":null,"categories":[{"id":"seaLakeIce","title":"Sea and Lake Ice"}],"geometryDates":["2025-02-21 00:00:00","2025-03-06 00:00:00"]},"geometry":{"type":"LineString","coordinates":[[-50,-70],[-51,-70.5]]}}
    ]}"#;

    #[test]
    fn groups_observations_into_tracks() {
        let now = OffsetDateTime::now_utc();
        let items = parse(EVENTS.as_bytes(), &snapshot(), &[], now).unwrap();
        assert_eq!(items.len(), 3);
        let storm = &items[0];
        let ev = storm.event.as_ref().unwrap();
        assert_eq!(ev.kind, EventKind::Cyclone);
        assert!(matches!(ev.geometry, Some(Geometry::LineString(ref l)) if l.len() == 2));
        let loc = storm.location.as_ref().unwrap();
        assert!((loc.point.lon() - 82.0).abs() < 1e-9, "latest position");
        assert_eq!(ev.native_severity.as_ref().unwrap().value, Some(65.0));
        assert_eq!(
            storm.url.as_deref(),
            Some("https://www.metoc.navy.mil/jtwc/x")
        );
        assert!(storm.published_at < storm.updated_at);
        let ice = &items[2];
        assert_eq!(ice.event.as_ref().unwrap().kind.as_str(), "sea-ice");
        assert!(ice.location.is_some());

        let without_ice =
            parse(EVENTS.as_bytes(), &snapshot(), &["seaLakeIce".into()], now).unwrap();
        assert_eq!(without_ice.len(), 2);
    }
}
