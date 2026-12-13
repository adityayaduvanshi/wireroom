//! OpenSky Network aircraft positions (`type: opensky`).
//!
//! Anonymous access to `/api/states/all` is limited (credits per day), so the adapter polls
//! conservatively and keeps a bounded, stable sample of airborne aircraft: the ones whose ICAO
//! address hashes lowest, so the same aircraft are followed from poll to poll. Each aircraft is
//! one item, updated in place with its latest position; it stays active for `stale_after` after
//! its last contact. Emergency squawks (7500/7600/7700) are always kept and rank high.
//!
//! Options:
//! * `bbox`: `[min_lon, min_lat, max_lon, max_lat]` (default: whole world);
//! * `max_aircraft`: sample size (default 1500);
//! * `stale_after`: minutes an aircraft stays active after last contact (default 30).

use std::fmt::Write as _;

use async_trait::async_trait;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use time::OffsetDateTime;
use url::Url;
use wireroom_core::{EventKind, EventStatus, NativeSeverity, RawItem, SourceId, SourceSnapshot};

use super::{EventDraft, fetch_conditional, json, keep_new, parse_options, point};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const API: &str = "https://opensky-network.org/api/states/all";

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    #[serde(default)]
    bbox: Option<[f64; 4]>,
    #[serde(default = "default_max")]
    max_aircraft: usize,
    #[serde(default = "default_stale")]
    stale_after: u32,
}

fn default_max() -> usize {
    1500
}

fn default_stale() -> u32 {
    30
}

/// OpenSky source.
pub struct OpenSkySource {
    id: SourceId,
    url: Url,
    max_aircraft: usize,
    stale_after: time::Duration,
    snapshot: SourceSnapshot,
}

impl OpenSkySource {
    /// Builds the adapter (`url` overrides the API URL).
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = parse_options(def, "opensky")?;
        let mut url = super::url_or(def, API)?;
        if let Some([min_lon, min_lat, max_lon, max_lat]) = options.bbox {
            if point(min_lon, min_lat).is_none()
                || point(max_lon, max_lat).is_none()
                || min_lon >= max_lon
                || min_lat >= max_lat
            {
                return Err(super::definition_error(
                    def,
                    "bbox must be [min_lon, min_lat, max_lon, max_lat]",
                ));
            }
            url.query_pairs_mut()
                .append_pair("lamin", &min_lat.to_string())
                .append_pair("lomin", &min_lon.to_string())
                .append_pair("lamax", &max_lat.to_string())
                .append_pair("lomax", &max_lon.to_string());
        }
        if options.max_aircraft == 0 || options.stale_after == 0 {
            return Err(super::definition_error(
                def,
                "max_aircraft and stale_after must be positive",
            ));
        }
        Ok(Self {
            id: def.id.clone(),
            url,
            max_aircraft: options.max_aircraft,
            stale_after: time::Duration::minutes(i64::from(options.stale_after)),
            snapshot: def.snapshot(),
        })
    }
}

/// Severity of a transponder code: hijack, radio failure and general emergency stand out.
fn squawk_severity(squawk: Option<&str>) -> (f32, Option<&'static str>) {
    match squawk {
        Some("7500") => (1.0, Some("unlawful interference")),
        Some("7700") => (0.9, Some("general emergency")),
        Some("7600") => (0.6, Some("radio failure")),
        _ => (0.05, None),
    }
}

fn sample_key(icao24: &str) -> [u8; 8] {
    let digest = Sha256::digest(icao24.as_bytes());
    let mut key = [0; 8];
    key.copy_from_slice(&digest[..8]);
    key
}

/// Parses a `states/all` response.
#[allow(clippy::too_many_lines)] // state-vector field extraction is long but linear
pub fn parse(
    body: &[u8],
    snapshot: &SourceSnapshot,
    max_aircraft: usize,
    stale_after: time::Duration,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let doc: serde_json::Value = json(body)?;
    let Some(states) = doc.get("states") else {
        return Err(SourceError::new(ErrorKind::Parse, "no states field"));
    };
    let Some(states) = states.as_array() else {
        // `null` when nothing is in range.
        return Ok(Vec::new());
    };
    let mut aircraft: Vec<(bool, [u8; 8], &Vec<serde_json::Value>)> = states
        .iter()
        .filter_map(serde_json::Value::as_array)
        .filter(|s| s.get(8).and_then(serde_json::Value::as_bool) != Some(true))
        .filter_map(|s| {
            let icao = s.first()?.as_str()?;
            let squawk = s.get(14).and_then(|v| v.as_str());
            Some((squawk_severity(squawk).1.is_none(), sample_key(icao), s))
        })
        .collect();
    // Emergencies first, then the stable hash sample.
    aircraft.sort_by_key(|a| (a.0, a.1));
    aircraft.truncate(max_aircraft);

    let mut items = Vec::with_capacity(aircraft.len());
    for (_, _, s) in aircraft {
        let get = |i: usize| s.get(i).filter(|v| !v.is_null());
        let Some(icao) = get(0).and_then(|v| v.as_str()) else {
            continue;
        };
        let (Some(lon), Some(lat)) = (
            get(5).and_then(serde_json::Value::as_f64),
            get(6).and_then(serde_json::Value::as_f64),
        ) else {
            continue;
        };
        let Some(position) = point(lon, lat) else {
            continue;
        };
        let callsign = get(1)
            .and_then(|v| v.as_str())
            .map(str::trim)
            .filter(|c| !c.is_empty());
        let origin = get(2).and_then(|v| v.as_str()).unwrap_or_default();
        let last_contact = get(4)
            .and_then(serde_json::Value::as_i64)
            .and_then(|t| OffsetDateTime::from_unix_timestamp(t).ok());
        let altitude = get(13)
            .or_else(|| get(7))
            .and_then(serde_json::Value::as_f64);
        let velocity = get(9).and_then(serde_json::Value::as_f64);
        let track = get(10).and_then(serde_json::Value::as_f64);
        let squawk = get(14).and_then(|v| v.as_str());
        let (severity, emergency) = squawk_severity(squawk);

        let name = callsign.unwrap_or(icao);
        let mut title = format!("Flight {name}");
        if !origin.is_empty() {
            let _ = write!(title, " ({origin})");
        }
        if let Some(e) = emergency {
            title = format!("Squawk {}: {title}, {e}", squawk.unwrap_or_default());
        }
        let mut summary = format!("Aircraft {icao}");
        if let Some(a) = altitude {
            let _ = write!(summary, " at {a:.0} m");
        }
        if let Some(v) = velocity {
            let _ = write!(summary, ", {:.0} km/h", v * 3.6);
        }
        if let Some(t) = track {
            let _ = write!(summary, ", heading {t:.0}°");
        }
        summary.push_str(". Data: OpenSky Network.");

        let mut d = EventDraft::new(format!("opensky:{icao}"), title, EventKind::Flight);
        d.summary = Some(summary);
        d.url = Some(format!(
            "https://opensky-network.org/aircraft-profile?icao24={icao}"
        ));
        d.published_at = last_contact;
        d.updated_at = last_contact;
        d.point = Some(position);
        d.severity = severity;
        d.native = squawk.map(|sq| NativeSeverity {
            value: None,
            unit: "squawk".into(),
            label: Some(sq.to_owned()),
        });
        d.status = EventStatus::Active;
        d.starts_at = last_contact;
        d.ends_at = last_contact.map(|t| t + stale_after);
        d.extra = serde_json::json!({
            "flight": {
                "icao24": icao,
                "callsign": callsign,
                "origin_country": origin,
                "altitude_m": altitude,
                "velocity_ms": velocity,
                "track_deg": track,
                "squawk": squawk,
            }
        });
        items.push(d.into_raw(snapshot, fetched_at));
    }
    Ok(items)
}

#[async_trait]
impl Source for OpenSkySource {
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
            self.max_aircraft,
            self.stale_after,
            OffsetDateTime::now_utc(),
        )?;
        Ok(keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::{definition, snapshot};

    const STATES: &str = r#"{"time":1797145700,"states":[
      ["39de4e","TVF8938 ","France",1797145700,1797145700,2.374,48.7121,365.76,false,74.02,197.81,14.96,null,434.34,"7622",false,0],
      ["80162a","IGO7110 ","India",1797145695,1797145695,72.6332,23.0761,null,true,22.64,227.81,null,null,null,"2424",true,0],
      ["a1b2c3","","United States",1797145600,1797145600,-100.0,40.0,10000,false,230.0,90.0,0,null,10050,"7700",false,0],
      ["ffffff","NOPOS","Germany",null,1797145600,null,null,null,false,null,null,null,null,null,null,false,0]
    ]}"#;

    #[test]
    fn parses_airborne_aircraft_with_emergencies_first() {
        let now = OffsetDateTime::now_utc();
        let items = parse(
            STATES.as_bytes(),
            &snapshot(),
            10,
            time::Duration::minutes(30),
            now,
        )
        .unwrap();
        assert_eq!(
            items.len(),
            2,
            "on-ground and position-less aircraft dropped"
        );
        assert_eq!(
            items[0].title,
            "Squawk 7700: Flight a1b2c3 (United States), general emergency"
        );
        assert!(f32::from(items[0].event.as_ref().unwrap().severity) > 0.8);
        let tvf = &items[1];
        assert_eq!(tvf.title, "Flight TVF8938 (France)");
        assert_eq!(tvf.guid.as_deref(), Some("opensky:39de4e"));
        let ev = tvf.event.as_ref().unwrap();
        assert_eq!(ev.kind, EventKind::Flight);
        assert_eq!(
            ev.ends_at.unwrap() - ev.starts_at.unwrap(),
            time::Duration::minutes(30)
        );
        assert!(tvf.summary.as_deref().unwrap().contains("434 m"));

        let one = parse(
            STATES.as_bytes(),
            &snapshot(),
            1,
            time::Duration::minutes(30),
            now,
        )
        .unwrap();
        assert_eq!(one.len(), 1);
        assert!(
            one[0].title.starts_with("Squawk 7700"),
            "emergencies survive sampling"
        );
        assert_eq!(
            parse(
                br#"{"time":1,"states":null}"#,
                &snapshot(),
                10,
                time::Duration::minutes(1),
                now
            )
            .unwrap(),
            [] as [wireroom_core::RawItem; 0]
        );
    }

    #[test]
    fn bbox_becomes_query() {
        let def = definition(
            "opensky",
            None,
            serde_json::json!({"bbox": [-10.0, 35.0, 30.0, 60.0]}),
        );
        let s = OpenSkySource::from_definition(&def).unwrap();
        assert!(
            s.url.as_str().contains("lamin=35") && s.url.as_str().contains("lomax=30"),
            "{}",
            s.url
        );
        let bad = definition(
            "opensky",
            None,
            serde_json::json!({"bbox": [10.0, 35.0, -30.0, 60.0]}),
        );
        assert!(OpenSkySource::from_definition(&bad).is_err());
    }
}
