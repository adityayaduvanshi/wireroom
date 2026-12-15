//! World-event adapters (M4b): each produces `ItemType::Event` raw items with coordinates,
//! normalized severity and, where the source has one, a footprint geometry.
//!
//! * [`usgs::UsgsSource`] (`usgs_earthquakes`): USGS earthquake GeoJSON feeds.
//! * [`gdacs::GdacsSource`] (`gdacs`): GDACS global disaster alerts.
//! * [`eonet::EonetSource`] (`nasa_eonet`): NASA EONET natural events, with tracks.
//! * [`firms::FirmsSource`] (`nasa_firms`): NASA FIRMS active fires, gridded into cells.
//! * [`meteoalarm::MeteoalarmSource`] (`weather_alerts`): MeteoAlarm warnings for Europe.
//! * [`opensky::OpenSkySource`] (`opensky`): OpenSky Network aircraft positions.
//!
//! Events are revised in place by their sources. An item's identity includes its revision time
//! (see [`RawItem::identity`]), so a revision passes the seen-set and the bus duplicate window and
//! updates the stored item.

pub mod eonet;
pub mod firms;
pub mod gdacs;
pub mod meteoalarm;
pub mod opensky;
pub mod usgs;

use bytes::Bytes;
use serde::de::DeserializeOwned;
use time::OffsetDateTime;
use url::Url;
use wireroom_core::{
    EventData, EventKind, EventStatus, GeoPoint, Geometry, NativeSeverity, Position, RawItem,
    RawLocation, Severity, SourceSnapshot,
};

use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::{Conditional, FetchContext, Fetched};
use crate::source::SourceState;

/// Parses `options:` of a definition (absent options = all defaults).
pub(crate) fn parse_options<T: DeserializeOwned>(
    def: &SourceDefinition,
    adapter: &str,
) -> Result<T, SourceError> {
    let value = if def.options.is_null() {
        serde_json::json!({})
    } else {
        def.options.clone()
    };
    serde_json::from_value(value).map_err(|e| {
        SourceError::new(
            ErrorKind::Definition,
            format!("source {}: invalid {adapter} options: {e}", def.id),
        )
    })
}

/// The definition's `url`, else `default`.
pub(crate) fn url_or(def: &SourceDefinition, default: &str) -> Result<Url, SourceError> {
    match &def.url {
        Some(url) => Ok(url.clone()),
        None => Url::parse(default).map_err(|e| {
            SourceError::new(ErrorKind::Definition, format!("source {}: {e}", def.id))
        }),
    }
}

/// A definition error for `def`.
pub(crate) fn definition_error(def: &SourceDefinition, message: &str) -> SourceError {
    SourceError::new(
        ErrorKind::Definition,
        format!("source {}: {message}", def.id),
    )
}

/// GETs `url` with the source's conditional validators. `None` means "not modified".
pub(crate) async fn fetch_conditional(
    ctx: &FetchContext,
    url: &Url,
    state: &mut SourceState,
) -> Result<Option<Bytes>, SourceError> {
    match ctx.get(url, &state.conditional).await? {
        Fetched::NotModified { latency } => {
            state.last_status = Some(304);
            state.last_latency = latency;
            Ok(None)
        }
        Fetched::Body {
            status,
            body,
            validators,
            latency,
        } => {
            state.last_status = Some(status);
            state.last_latency = latency;
            state.conditional = validators;
            Ok(Some(body))
        }
    }
}

/// GETs `url` unconditionally (sources that fetch several documents per poll).
pub(crate) async fn fetch_plain(
    ctx: &FetchContext,
    url: &Url,
    state: &mut SourceState,
) -> Result<Bytes, SourceError> {
    match ctx.get(url, &Conditional::default()).await? {
        Fetched::NotModified { latency } => {
            state.last_status = Some(304);
            state.last_latency = latency;
            Ok(Bytes::new())
        }
        Fetched::Body {
            status,
            body,
            latency,
            ..
        } => {
            state.last_status = Some(status);
            state.last_latency = latency;
            Ok(body)
        }
    }
}

/// Parses a JSON body.
pub(crate) fn json<T: DeserializeOwned>(body: &[u8]) -> Result<T, SourceError> {
    serde_json::from_slice(body)
        .map_err(|e| SourceError::new(ErrorKind::Parse, format!("invalid JSON: {e}")))
}

/// Keeps the items whose identity (including revision) was not seen yet, and records the current
/// set. The seen-set grows to twice the document size so a large feed is not re-emitted.
pub(crate) fn keep_new(items: Vec<RawItem>, state: &mut SourceState) -> Vec<RawItem> {
    let identities: Vec<String> = items.iter().map(RawItem::identity).collect();
    let new: Vec<RawItem> = items
        .into_iter()
        .filter(|i| !state.seen.contains(&i.identity()))
        .collect();
    let capacity = state.seen_capacity.max(identities.len() * 2);
    state.seen.update(&identities, capacity);
    new
}

/// A point from GeoJSON-order coordinates.
pub(crate) fn point(lon: f64, lat: f64) -> Option<GeoPoint> {
    GeoPoint::new(lat, lon).ok()
}

/// A time from Unix milliseconds.
pub(crate) fn from_millis(ms: i64) -> Option<OffsetDateTime> {
    OffsetDateTime::from_unix_timestamp_nanos(i128::from(ms) * 1_000_000).ok()
}

fn position(value: &serde_json::Value) -> Option<Position> {
    let coords = value.as_array()?;
    let lon = coords.first()?.as_f64()?;
    let lat = coords.get(1)?.as_f64()?;
    point(lon, lat).map(|_| Position([lon, lat]))
}

fn positions(value: &serde_json::Value) -> Option<Vec<Position>> {
    value.as_array()?.iter().map(position).collect()
}

fn rings(value: &serde_json::Value) -> Option<Vec<Vec<Position>>> {
    value.as_array()?.iter().map(positions).collect()
}

/// A GeoJSON geometry, reduced to two dimensions (extra coordinates such as depth are dropped).
/// Invalid or unsupported geometries give `None`.
pub(crate) fn geometry(value: &serde_json::Value) -> Option<Geometry> {
    let coords = value.get("coordinates")?;
    let geometry = match value.get("type")?.as_str()? {
        "Point" => Geometry::Point(position(coords)?),
        "LineString" => Geometry::LineString(positions(coords)?),
        "Polygon" => Geometry::Polygon(rings(coords)?),
        "MultiPolygon" => Geometry::MultiPolygon(
            coords
                .as_array()?
                .iter()
                .map(rings)
                .collect::<Option<Vec<_>>>()?,
        ),
        _ => return None,
    };
    geometry.validate().ok().map(|()| geometry)
}

/// A representative point of a geometry: the point itself, the last position of a track (where
/// the event is now), or the mean of a polygon's exterior ring.
pub(crate) fn representative_point(geometry: &Geometry) -> Option<GeoPoint> {
    let mean = |ring: &[Position]| {
        let n = ring.len().saturating_sub(1).max(1);
        let pts = &ring[..n.min(ring.len())];
        #[allow(clippy::cast_precision_loss)] // ring sizes are far below 2^52
        let len = pts.len() as f64;
        let lon = pts.iter().map(|p| p.0[0]).sum::<f64>() / len;
        let lat = pts.iter().map(|p| p.0[1]).sum::<f64>() / len;
        point(lon, lat)
    };
    match geometry {
        Geometry::Point(p) => point(p.0[0], p.0[1]),
        Geometry::LineString(line) => line.last().and_then(|p| point(p.0[0], p.0[1])),
        Geometry::Polygon(rings) => rings.first().and_then(|r| mean(r)),
        Geometry::MultiPolygon(polys) => {
            polys.first().and_then(|r| r.first()).and_then(|r| mean(r))
        }
    }
}

/// Everything an event adapter knows about one event.
#[derive(Debug, Clone)]
pub(crate) struct EventDraft {
    /// Source-unique id.
    pub guid: String,
    pub title: String,
    pub summary: Option<String>,
    pub url: Option<String>,
    pub published_at: Option<OffsetDateTime>,
    /// Revision time; part of the identity.
    pub updated_at: Option<OffsetDateTime>,
    pub point: Option<GeoPoint>,
    /// ISO 3166-1 alpha-2, when the source names it.
    pub country: Option<String>,
    pub kind: EventKind,
    pub severity: f32,
    pub native: Option<NativeSeverity>,
    pub status: EventStatus,
    pub starts_at: Option<OffsetDateTime>,
    pub ends_at: Option<OffsetDateTime>,
    /// Footprint beyond the point (track or area).
    pub geometry: Option<Geometry>,
    pub extra: serde_json::Value,
}

impl EventDraft {
    /// A draft with neutral defaults.
    pub(crate) fn new(guid: impl Into<String>, title: impl Into<String>, kind: EventKind) -> Self {
        Self {
            guid: guid.into(),
            title: title.into(),
            summary: None,
            url: None,
            published_at: None,
            updated_at: None,
            point: None,
            country: None,
            kind,
            severity: 0.0,
            native: None,
            status: EventStatus::Unknown,
            starts_at: None,
            ends_at: None,
            geometry: None,
            extra: serde_json::Value::Null,
        }
    }

    /// The raw item.
    pub(crate) fn into_raw(self, snapshot: &SourceSnapshot, fetched_at: OffsetDateTime) -> RawItem {
        let point = self
            .point
            .or_else(|| self.geometry.as_ref().and_then(representative_point));
        RawItem {
            source: snapshot.clone(),
            guid: Some(self.guid),
            url: self.url,
            title: self.title,
            summary: self.summary,
            image_url: None,
            published_at: self.published_at,
            updated_at: self.updated_at.or(self.published_at),
            fetched_at,
            language: None,
            authors: Vec::new(),
            categories: Vec::new(),
            extra: self.extra,
            location: point.map(|point| RawLocation {
                point,
                country: self.country,
            }),
            event: Some(EventData {
                kind: self.kind,
                severity: Severity::clamped(self.severity),
                native_severity: self.native,
                status: self.status,
                starts_at: self.starts_at,
                ends_at: self.ends_at,
                geometry: self.geometry,
            }),
            quote: None,
        }
    }
}

/// `(value - low) / (high - low)`, clamped to `0..=1`.
pub(crate) fn scale(value: f64, low: f64, high: f64) -> f32 {
    #[allow(clippy::cast_possible_truncation)] // result is in 0..=1
    let v = ((value - low) / (high - low)).clamp(0.0, 1.0) as f32;
    v
}

#[cfg(test)]
pub(crate) mod test_support {
    use wireroom_core::{ItemType, ReliabilityTier, SourceDefaults, SourceId, SourceRef};

    use super::*;

    pub(crate) fn definition(
        kind: &str,
        url: Option<&str>,
        options: serde_json::Value,
    ) -> SourceDefinition {
        SourceDefinition {
            id: SourceId::parse("test-events").unwrap(),
            kind: kind.into(),
            name: "Test events".into(),
            url: url.map(|u| Url::parse(u).unwrap()),
            domain: None,
            defaults: SourceDefaults {
                item_type: ItemType::Event,
                ..SourceDefaults::default()
            },
            reliability_tier: ReliabilityTier::default(),
            poll: None,
            enabled: true,
            options,
        }
    }

    pub(crate) fn snapshot() -> SourceSnapshot {
        SourceSnapshot {
            reference: SourceRef {
                id: SourceId::parse("test-events").unwrap(),
                name: "Test events".into(),
                domain: None,
                country: None,
                reliability_tier: ReliabilityTier::default(),
            },
            defaults: SourceDefaults {
                item_type: ItemType::Event,
                ..SourceDefaults::default()
            },
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn geometry_drops_depth_and_rejects_invalid() {
        let g = geometry(&serde_json::json!({"type": "Point", "coordinates": [10.5, 20.25, 33]}));
        assert_eq!(g, Some(Geometry::Point(Position([10.5, 20.25]))));
        assert!(
            geometry(&serde_json::json!({"type": "Point", "coordinates": [10.5, 95.0]})).is_none()
        );
        assert!(
            geometry(&serde_json::json!({"type": "Polygon", "coordinates": [[[0,0],[1,0],[1,1]]]}))
                .is_none()
        );
        let line =
            geometry(&serde_json::json!({"type": "LineString", "coordinates": [[0,0],[2,2]]}))
                .unwrap();
        assert_eq!(representative_point(&line), GeoPoint::new(2.0, 2.0).ok());
        let poly = geometry(&serde_json::json!({"type": "Polygon", "coordinates": [[[0,0],[2,0],[2,2],[0,2],[0,0]]]})).unwrap();
        assert_eq!(representative_point(&poly), GeoPoint::new(1.0, 1.0).ok());
    }

    #[test]
    fn revisions_change_identity_only_for_events() {
        let snap = test_support::snapshot();
        let t0 = OffsetDateTime::from_unix_timestamp(1_700_000_000).unwrap();
        let mut d = EventDraft::new("q1", "M 5", EventKind::Earthquake);
        d.updated_at = Some(t0);
        let a = d.clone().into_raw(&snap, t0);
        d.updated_at = Some(t0 + time::Duration::minutes(5));
        let b = d.into_raw(&snap, t0);
        assert_ne!(a.identity(), b.identity());
        assert!(a.identity().starts_with("test-events|guid:q1@"));
    }
}
