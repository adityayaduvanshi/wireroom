//! NASA FIRMS active fires (`type: nasa_firms`).
//!
//! FIRMS needs a free MAP_KEY (<https://firms.modaps.eosdis.nasa.gov/api/map_key/>), read from
//! the environment variable named by `map_key_env`. Without it the source is skipped at startup
//! (see [`crate::registry`]), so the rest of the system runs unchanged.
//!
//! A day of global detections is tens of thousands of points. The adapter groups them into grid
//! cells (`cell_degrees`, default 0.25°) per day: one item per burning cell, positioned at the
//! power-weighted centre of its detections, with the cell square as footprint.
//!
//! Options:
//! * `map_key_env`: environment variable holding the MAP_KEY (default `WIREROOM_FIRMS_MAP_KEY`);
//! * `product`: FIRMS product (default `VIIRS_SNPP_NRT`);
//! * `area`: `world` or `west,south,east,north` (default `world`);
//! * `days`: 1-5 (default 1);
//! * `cell_degrees`: grid size (default 0.25);
//! * `min_detections`: detections a cell needs (default 3).

use std::collections::BTreeMap;

use async_trait::async_trait;
use serde::Deserialize;
use time::macros::format_description;
use time::{Date, OffsetDateTime, PrimitiveDateTime, Time};
use url::Url;
use wireroom_core::{
    EventKind, EventStatus, Geometry, NativeSeverity, Position, RawItem, SourceId, SourceSnapshot,
};

use super::{EventDraft, fetch_conditional, keep_new, parse_options, point, scale};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const API: &str = "https://firms.modaps.eosdis.nasa.gov/api/area/csv/";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default = "default_env")]
    map_key_env: String,
    #[serde(default = "default_product")]
    product: String,
    #[serde(default = "default_area")]
    area: String,
    #[serde(default = "default_days")]
    days: u8,
    #[serde(default = "default_cell")]
    cell_degrees: f64,
    #[serde(default = "default_min_detections")]
    min_detections: usize,
}

fn default_env() -> String {
    "WIREROOM_FIRMS_MAP_KEY".into()
}
fn default_product() -> String {
    "VIIRS_SNPP_NRT".into()
}
fn default_area() -> String {
    "world".into()
}
fn default_days() -> u8 {
    1
}
fn default_cell() -> f64 {
    0.25
}
fn default_min_detections() -> usize {
    3
}

/// NASA FIRMS source.
pub struct FirmsSource {
    id: SourceId,
    url: Url,
    product: String,
    cell: f64,
    min_detections: usize,
    snapshot: SourceSnapshot,
}

impl std::fmt::Debug for FirmsSource {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The URL contains the MAP_KEY: never print it.
        f.debug_struct("FirmsSource")
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl FirmsSource {
    /// Builds the adapter. Fails with [`ErrorKind::MissingCredentials`] when the MAP_KEY is not
    /// set, which the registry treats as "skip this source".
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = parse_options(def, "nasa_firms")?;
        let key = std::env::var(&options.map_key_env)
            .ok()
            .filter(|k| !k.trim().is_empty());
        let Some(key) = key else {
            return Err(SourceError::new(
                ErrorKind::MissingCredentials,
                format!(
                    "source {}: set {} to a free FIRMS MAP_KEY to enable it",
                    def.id, options.map_key_env
                ),
            ));
        };
        let token_ok = |s: &str| {
            !s.is_empty()
                && s.chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | ',' | '.' | '-'))
        };
        if !token_ok(&key) || !token_ok(&options.product) || !token_ok(&options.area) {
            return Err(super::definition_error(
                def,
                "map key, product and area may only contain letters, digits and _ , . -",
            ));
        }
        if !(1..=5).contains(&options.days)
            || !(0.01..=5.0).contains(&options.cell_degrees)
            || options.min_detections == 0
        {
            return Err(super::definition_error(
                def,
                "days must be 1-5, cell_degrees 0.01-5 and min_detections positive",
            ));
        }
        let url = Url::parse(&format!(
            "{API}{key}/{}/{}/{}",
            options.product, options.area, options.days
        ))
        .map_err(|e| super::definition_error(def, &e.to_string()))?;
        Ok(Self {
            id: def.id.clone(),
            url,
            product: options.product,
            cell: options.cell_degrees,
            min_detections: options.min_detections,
            snapshot: def.snapshot(),
        })
    }
}

#[derive(Default)]
struct Cell {
    count: usize,
    frp: f64,
    weighted_lat: f64,
    weighted_lon: f64,
    first: Option<OffsetDateTime>,
    last: Option<OffsetDateTime>,
}

/// Whether a detection's confidence is usable: VIIRS `l`/`n`/`h` (drop low), MODIS 0-100 (≥ 30).
fn confident(value: &str) -> bool {
    match value.trim() {
        "l" | "low" => false,
        "n" | "h" | "nominal" | "high" => true,
        other => other.parse::<f64>().map_or(true, |c| c >= 30.0),
    }
}

/// Parses a FIRMS area CSV into one raw item per burning grid cell and day.
#[allow(clippy::too_many_lines)] // header lookup, aggregation and item building in one pass
pub fn parse(
    body: &[u8],
    snapshot: &SourceSnapshot,
    product: &str,
    cell_degrees: f64,
    min_detections: usize,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let text = std::str::from_utf8(body)
        .map_err(|_| SourceError::new(ErrorKind::Parse, "FIRMS CSV is not UTF-8"))?;
    let mut lines = text.lines();
    let header: Vec<&str> = lines
        .next()
        .ok_or_else(|| SourceError::new(ErrorKind::Parse, "empty FIRMS response"))?
        .split(',')
        .map(str::trim)
        .collect();
    let col = |name: &str| header.iter().position(|h| *h == name);
    let (Some(lat_i), Some(lon_i), Some(date_i)) =
        (col("latitude"), col("longitude"), col("acq_date"))
    else {
        // FIRMS answers errors (bad key, quota) with a one-line text body.
        return Err(SourceError::new(
            ErrorKind::Parse,
            format!(
                "unexpected FIRMS response: {}",
                header.join(",").chars().take(120).collect::<String>()
            ),
        ));
    };
    let (time_i, frp_i, conf_i) = (col("acq_time"), col("frp"), col("confidence"));

    let mut cells: BTreeMap<(Date, i32, i32), Cell> = BTreeMap::new();
    for line in lines {
        let f: Vec<&str> = line.split(',').collect();
        let num = |i: usize| f.get(i).and_then(|v| v.trim().parse::<f64>().ok());
        let (Some(lat), Some(lon)) = (num(lat_i), num(lon_i)) else {
            continue;
        };
        if point(lon, lat).is_none() || conf_i.and_then(|i| f.get(i)).is_some_and(|c| !confident(c))
        {
            continue;
        }
        let Some(date) = f
            .get(date_i)
            .and_then(|d| Date::parse(d.trim(), format_description!("[year]-[month]-[day]")).ok())
        else {
            continue;
        };
        let hhmm = time_i
            .and_then(|i| f.get(i))
            .and_then(|t| t.trim().parse::<u16>().ok())
            .unwrap_or(0);
        let at = Time::from_hms(
            u8::try_from(hhmm / 100).unwrap_or(0).min(23),
            u8::try_from(hhmm % 100).unwrap_or(0).min(59),
            0,
        )
        .map_or_else(
            |_| PrimitiveDateTime::new(date, Time::MIDNIGHT),
            |t| PrimitiveDateTime::new(date, t),
        )
        .assume_utc();
        let frp = frp_i.and_then(num).unwrap_or(1.0).max(0.1);
        // Cell indexes are small (|lat| / cell ≤ 9000 at the smallest cell size).
        #[allow(clippy::cast_possible_truncation)]
        let key = (
            date,
            (lat / cell_degrees).floor() as i32,
            (lon / cell_degrees).floor() as i32,
        );
        let c = cells.entry(key).or_default();
        c.count += 1;
        c.frp += frp;
        c.weighted_lat += lat * frp;
        c.weighted_lon += lon * frp;
        c.first = Some(c.first.map_or(at, |f| f.min(at)));
        c.last = Some(c.last.map_or(at, |l| l.max(at)));
    }

    let mut items = Vec::new();
    for ((date, ci, cj), c) in cells {
        if c.count < min_detections {
            continue;
        }
        let (south, west) = (f64::from(ci) * cell_degrees, f64::from(cj) * cell_degrees);
        let (north, east) = (south + cell_degrees, west + cell_degrees);
        let square = Geometry::Polygon(vec![vec![
            Position([west, south]),
            Position([east, south]),
            Position([east, north]),
            Position([west, north]),
            Position([west, south]),
        ]]);
        let mut d = EventDraft::new(
            format!("firms:{product}:{date}:{ci}:{cj}"),
            format!("Active fires: {} satellite detections", c.count),
            EventKind::Wildfire,
        );
        d.summary = Some(format!(
            "{} fire detections ({product}) on {date} in a {cell_degrees}° cell; total radiative power {:.0} MW.",
            c.count, c.frp
        ));
        d.url = Some("https://firms.modaps.eosdis.nasa.gov/map/".into());
        d.published_at = c.first;
        d.updated_at = c.last;
        d.point = point(c.weighted_lon / c.frp, c.weighted_lat / c.frp);
        d.geometry = square.validate().ok().map(|()| square);
        d.severity = scale(c.frp.log10(), 0.5, 3.5).max(0.1);
        d.native = Some(NativeSeverity {
            value: Some((c.frp * 10.0).round() / 10.0),
            unit: "MW_frp".into(),
            label: None,
        });
        d.status = EventStatus::Active;
        d.starts_at = c.first;
        d.ends_at = c.last.map(|l| l + time::Duration::hours(24));
        d.extra = serde_json::json!({ "firms": { "detections": c.count, "product": product } });
        items.push(d.into_raw(snapshot, fetched_at));
    }
    Ok(items)
}

#[async_trait]
impl Source for FirmsSource {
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
        let Some(body) = fetch_conditional(ctx, &self.url, state)
            .await
            .map_err(|mut e| {
                // Never leak the key through error messages (they reach the health API).
                e.message = e.message.replace(self.url.as_str(), "<firms-url>");
                e
            })?
        else {
            return Ok(Vec::new());
        };
        let items = parse(
            &body,
            &self.snapshot,
            &self.product,
            self.cell,
            self.min_detections,
            OffsetDateTime::now_utc(),
        )?;
        Ok(keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::{definition, snapshot};

    const CSV: &str = "latitude,longitude,bright_ti4,scan,track,acq_date,acq_time,satellite,instrument,confidence,version,bright_ti5,frp,daynight
-33.81,150.01,330.1,0.4,0.4,2026-12-12,0312,N,VIIRS,n,2.0NRT,290.1,12.5,D
-33.82,150.02,335.0,0.4,0.4,2026-12-12,0312,N,VIIRS,h,2.0NRT,291.0,30.0,D
-33.80,150.05,331.0,0.4,0.4,2026-12-12,1530,N,VIIRS,n,2.0NRT,289.0,7.5,N
-33.80,150.06,331.0,0.4,0.4,2026-12-12,1530,N,VIIRS,l,2.0NRT,289.0,99.0,N
10.0,20.0,331.0,0.4,0.4,2026-12-12,1530,N,VIIRS,h,2.0NRT,289.0,5.0,N
";

    #[test]
    fn aggregates_detections_into_cells() {
        let items = parse(
            CSV.as_bytes(),
            &snapshot(),
            "VIIRS_SNPP_NRT",
            0.25,
            3,
            OffsetDateTime::now_utc(),
        )
        .unwrap();
        assert_eq!(items.len(), 1, "low-confidence and sparse cells dropped");
        let fire = &items[0];
        assert_eq!(fire.title, "Active fires: 3 satellite detections");
        let ev = fire.event.as_ref().unwrap();
        assert!(matches!(ev.geometry, Some(Geometry::Polygon(_))));
        assert_eq!(ev.native_severity.as_ref().unwrap().value, Some(50.0));
        let p = fire.location.as_ref().unwrap().point;
        assert!(p.lat() < -33.75 && p.lat() > -34.0 && p.lon() > 150.0 && p.lon() < 150.25);
        assert!(fire.published_at < fire.updated_at);
    }

    #[test]
    fn errors_are_reported() {
        let err = parse(
            b"Invalid MAP_KEY.",
            &snapshot(),
            "X",
            0.25,
            3,
            OffsetDateTime::now_utc(),
        )
        .unwrap_err();
        assert_eq!(err.kind, ErrorKind::Parse);
    }

    #[test]
    fn missing_key_disables_the_source() {
        let def = definition(
            "nasa_firms",
            None,
            serde_json::json!({"map_key_env": "WIREROOM_TEST_NO_SUCH_KEY"}),
        );
        let err = FirmsSource::from_definition(&def).unwrap_err();
        assert_eq!(err.kind, ErrorKind::MissingCredentials);
    }
}
