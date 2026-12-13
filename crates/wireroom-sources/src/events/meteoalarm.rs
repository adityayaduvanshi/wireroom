//! Official severe-weather warnings (`type: weather_alerts`).
//!
//! Provider `meteoalarm` (the only one so far): MeteoAlarm's per-country Atom feeds, which carry
//! the national weather services' CAP warnings for Europe (CC BY 4.0, attribution
//! "MeteoAlarm.org"). One item per warning and area; the area is placed by the gazetteer from the
//! area name and the feed's country.
//!
//! The US National Weather Service API is not used: api.weather.gov's robots.txt disallows all
//! automated agents.
//!
//! Options:
//! * `provider`: `meteoalarm`;
//! * `countries`: MeteoAlarm feed names (`germany`, `france`, ...);
//! * `min_severity`: `minor`, `moderate` (default), `severe` or `extreme`.

use std::fmt::Write as _;

use async_trait::async_trait;
use quick_xml::Reader;
use quick_xml::events::Event;
use serde::Deserialize;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;
use url::Url;
use wireroom_core::{EventKind, EventStatus, NativeSeverity, RawItem, SourceId, SourceSnapshot};

use super::{EventDraft, fetch_plain, keep_new, parse_options};
use crate::definition::SourceDefinition;
use crate::error::{ErrorKind, SourceError};
use crate::fetch::FetchContext;
use crate::source::{Source, SourceKind, SourceState};

const FEED_BASE: &str = "https://feeds.meteoalarm.org/feeds/meteoalarm-legacy-atom-";

/// MeteoAlarm feed names and their ISO 3166-1 codes.
const COUNTRIES: &[(&str, &str)] = &[
    ("austria", "AT"),
    ("belgium", "BE"),
    ("bosnia-herzegovina", "BA"),
    ("bulgaria", "BG"),
    ("croatia", "HR"),
    ("cyprus", "CY"),
    ("denmark", "DK"),
    ("estonia", "EE"),
    ("finland", "FI"),
    ("france", "FR"),
    ("germany", "DE"),
    ("greece", "GR"),
    ("hungary", "HU"),
    ("iceland", "IS"),
    ("ireland", "IE"),
    ("italy", "IT"),
    ("latvia", "LV"),
    ("lithuania", "LT"),
    ("luxembourg", "LU"),
    ("malta", "MT"),
    ("montenegro", "ME"),
    ("netherlands", "NL"),
    ("norway", "NO"),
    ("poland", "PL"),
    ("portugal", "PT"),
    ("romania", "RO"),
    ("serbia", "RS"),
    ("slovakia", "SK"),
    ("slovenia", "SI"),
    ("spain", "ES"),
    ("sweden", "SE"),
    ("switzerland", "CH"),
    ("ukraine", "UA"),
];

/// CAP warning severity.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum Level {
    /// Minor.
    Minor,
    /// Moderate.
    #[default]
    Moderate,
    /// Severe.
    Severe,
    /// Extreme.
    Extreme,
}

impl Level {
    fn parse(value: &str) -> Option<Self> {
        match value.trim().to_ascii_lowercase().as_str() {
            "minor" => Some(Self::Minor),
            "moderate" => Some(Self::Moderate),
            "severe" => Some(Self::Severe),
            "extreme" => Some(Self::Extreme),
            _ => None,
        }
    }

    fn severity(self) -> f32 {
        match self {
            Self::Minor => 0.2,
            Self::Moderate => 0.45,
            Self::Severe => 0.7,
            Self::Extreme => 0.95,
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Minor => "minor",
            Self::Moderate => "moderate",
            Self::Severe => "severe",
            Self::Extreme => "extreme",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Provider {
    Meteoalarm,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct Options {
    provider: Provider,
    countries: Vec<String>,
    #[serde(default)]
    min_severity: Level,
}

/// MeteoAlarm warnings source.
pub struct MeteoalarmSource {
    id: SourceId,
    feeds: Vec<(Url, &'static str)>,
    min_severity: Level,
    snapshot: SourceSnapshot,
}

impl MeteoalarmSource {
    /// Builds the adapter.
    pub fn from_definition(def: &SourceDefinition) -> Result<Self, SourceError> {
        let options: Options = parse_options(def, "weather_alerts")?;
        let Provider::Meteoalarm = options.provider;
        if options.countries.is_empty() {
            return Err(super::definition_error(def, "countries must not be empty"));
        }
        let mut feeds = Vec::new();
        for name in &options.countries {
            let Some((slug, iso)) = COUNTRIES.iter().find(|(s, _)| s == name) else {
                let known: Vec<&str> = COUNTRIES.iter().map(|(s, _)| *s).collect();
                return Err(super::definition_error(
                    def,
                    &format!(
                        "unknown MeteoAlarm country `{name}` (known: {})",
                        known.join(", ")
                    ),
                ));
            };
            let url = Url::parse(&format!("{FEED_BASE}{slug}"))
                .map_err(|e| super::definition_error(def, &e.to_string()))?;
            feeds.push((url, *iso));
        }
        Ok(Self {
            id: def.id.clone(),
            feeds,
            min_severity: options.min_severity,
            snapshot: def.snapshot(),
        })
    }
}

/// One `<entry>` of a feed.
#[derive(Debug, Default)]
struct Entry {
    id: String,
    title: String,
    updated: String,
    event: String,
    severity: String,
    area: String,
    onset: String,
    effective: String,
    sent: String,
    expires: String,
    message_type: String,
    area_link: Option<String>,
}

fn time(s: &str) -> Option<OffsetDateTime> {
    OffsetDateTime::parse(s.trim(), &Rfc3339).ok()
}

fn kind(event: &str) -> EventKind {
    let e = event.to_lowercase();
    if e.contains("flood") {
        EventKind::Flood
    } else if e.contains("fire") {
        EventKind::Wildfire
    } else if e.contains("avalanche") {
        EventKind::Other("avalanche".into())
    } else {
        EventKind::SevereWeather
    }
}

fn entries(body: &[u8]) -> Result<Vec<Entry>, SourceError> {
    let mut reader = Reader::from_reader(body);
    // Entity references arrive as separate events; text is trimmed per field instead.
    let mut out = Vec::new();
    let mut current: Option<Entry> = None;
    let mut tag = String::new();
    let mut buf = Vec::new();
    loop {
        let event = reader
            .read_event_into(&mut buf)
            .map_err(|e| SourceError::new(ErrorKind::Parse, format!("invalid Atom: {e}")))?;
        match event {
            Event::Start(e) => {
                e.local_name().as_ref().clone_into(&mut tag);
                if tag == "entry" {
                    current = Some(Entry::default());
                }
            }
            Event::Empty(e) => {
                if let Some(entry) = current.as_mut()
                    && e.local_name().as_ref() == "link"
                {
                    let href = e
                        .attributes()
                        .flatten()
                        .find(|a| a.key.local_name().as_ref() == "href")
                        .and_then(|a| {
                            quick_xml::escape::unescape(&a.value)
                                .ok()
                                .map(std::borrow::Cow::into_owned)
                        });
                    if let Some(href) = href.filter(|h| h.contains("geocode=")) {
                        entry.area_link.get_or_insert(href);
                    }
                }
            }
            Event::Text(_) | Event::GeneralRef(_) | Event::CData(_) => {
                if let Some(entry) = current.as_mut() {
                    let text = match &event {
                        Event::Text(t) => t.xml10_content().into_owned(),
                        Event::CData(c) => c.as_ref().to_owned(),
                        Event::GeneralRef(r) => match r.resolve_char_ref() {
                            Ok(Some(c)) => c.to_string(),
                            _ => match r.as_ref() {
                                "amp" => "&",
                                "lt" => "<",
                                "gt" => ">",
                                "quot" => "\"",
                                "apos" => "'",
                                _ => "",
                            }
                            .to_owned(),
                        },
                        _ => String::new(),
                    };
                    let field = match tag.as_str() {
                        "id" => &mut entry.id,
                        "title" => &mut entry.title,
                        "updated" => &mut entry.updated,
                        "event" => &mut entry.event,
                        "severity" => &mut entry.severity,
                        "areaDesc" => &mut entry.area,
                        "onset" => &mut entry.onset,
                        "effective" => &mut entry.effective,
                        "sent" => &mut entry.sent,
                        "expires" => &mut entry.expires,
                        "message_type" => &mut entry.message_type,
                        _ => continue,
                    };
                    field.push_str(&text);
                }
            }
            Event::End(e) => {
                if e.local_name().as_ref() == "entry"
                    && let Some(entry) = current.take()
                {
                    out.push(entry);
                }
                tag.clear();
            }
            Event::Eof => break,
            _ => {}
        }
        buf.clear();
    }
    Ok(out)
}

/// Parses one MeteoAlarm country feed.
pub fn parse(
    body: &[u8],
    country: &str,
    snapshot: &SourceSnapshot,
    min_severity: Level,
    fetched_at: OffsetDateTime,
) -> Result<Vec<RawItem>, SourceError> {
    let mut items = Vec::new();
    for e in entries(body)? {
        let Some(level) = Level::parse(&e.severity) else {
            continue;
        };
        if level < min_severity || e.id.is_empty() || e.title.trim().is_empty() {
            continue;
        }
        let expires = time(&e.expires);
        if expires.is_some_and(|t| t <= fetched_at) {
            continue;
        }
        let starts = time(&e.onset).or_else(|| time(&e.effective));
        let issued = time(&e.sent).or_else(|| time(&e.updated));
        let cancelled = e.message_type.eq_ignore_ascii_case("cancel");
        let mut d = EventDraft::new(
            format!("meteoalarm:{}", e.id),
            e.title.trim(),
            kind(&e.event),
        );
        let mut summary = format!(
            "{} warning ({}) for {}",
            e.event.trim(),
            level.as_str(),
            e.area.trim()
        );
        if let Some(t) = expires {
            let _ = write!(
                summary,
                ", until {}",
                t.format(&Rfc3339).unwrap_or_default()
            );
        }
        summary.push_str(". Source: MeteoAlarm.org.");
        d.summary = Some(summary);
        d.url.clone_from(&e.area_link);
        d.published_at = issued;
        d.updated_at = time(&e.updated).or(issued);
        d.country = Some(country.to_owned());
        d.severity = level.severity();
        d.native = Some(NativeSeverity {
            value: None,
            unit: "cap_severity".into(),
            label: Some(level.as_str().to_owned()),
        });
        d.status = if cancelled {
            EventStatus::Cancelled
        } else {
            EventStatus::Active
        };
        d.starts_at = starts;
        d.ends_at = expires;
        d.extra = serde_json::json!({
            "cap": { "event": e.event.trim(), "area": e.area.trim(), "message_type": e.message_type }
        });
        let mut raw = d.into_raw(snapshot, fetched_at);
        // No coordinates: the enricher places the warning from its area name and country.
        raw.location = None;
        // The feed's country is the warning's country, whatever the source default says.
        raw.source.defaults.region.country = wireroom_core::CountryCode::parse(country).ok();
        raw.source
            .reference
            .country
            .clone_from(&raw.source.defaults.region.country);
        items.push(raw);
    }
    Ok(items)
}

#[async_trait]
impl Source for MeteoalarmSource {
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
        let now = OffsetDateTime::now_utc();
        let mut items = Vec::new();
        let mut failures = Vec::new();
        for (url, country) in &self.feeds {
            match fetch_plain(ctx, url, state).await {
                Ok(body) if body.is_empty() => {}
                Ok(body) => items.extend(parse(
                    &body,
                    country,
                    &self.snapshot,
                    self.min_severity,
                    now,
                )?),
                // One country's feed being down must not hide the others.
                Err(e) => failures.push((country, e)),
            }
        }
        if items.is_empty()
            && let Some((country, error)) = failures.into_iter().next()
        {
            return Err(SourceError {
                message: format!("{country}: {}", error.message),
                ..error
            });
        }
        Ok(keep_new(items, state))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::events::test_support::{definition, snapshot};

    const FEED: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<feed xmlns="http://www.w3.org/2005/Atom" xmlns:cap="urn:oasis:names:tc:emergency:cap:1.2">
  <id>tag:meteoalarm.org,2021-02-19:DE</id>
  <title>MeteoAlarm - Alerting Europe for Extreme Weather</title>
  <updated>2026-12-12T06:13:21Z</updated>
  <entry>
    <cap:geocode><valueName>EMMA_ID</valueName><value>DE136</value></cap:geocode>
    <link title="Kreis St. Wendel" href="https://meteoalarm.org?geocode=EMMA_ID:DE136" hreflang="en"/>
    <cap:areaDesc>Kreis St. Wendel</cap:areaDesc>
    <cap:event>wind</cap:event>
    <cap:sent>2026-12-12T05:02:00+00:00</cap:sent>
    <cap:expires>2099-12-12T09:00:00+00:00</cap:expires>
    <cap:onset>2026-12-12T05:02:00+00:00</cap:onset>
    <cap:severity>Severe</cap:severity>
    <cap:message_type>Update</cap:message_type>
    <id>https://feeds.meteoalarm.org/api/v1/warnings/feeds-germany/59f1?index_info=1&amp;index_area=13</id>
    <title>Orange Wind Warning issued for Germany - Kreis St. Wendel</title>
    <updated>2026-12-12T05:02:00Z</updated>
  </entry>
  <entry>
    <cap:areaDesc>Kreis Saarlouis</cap:areaDesc>
    <cap:event>icy surfaces</cap:event>
    <cap:expires>2099-12-12T09:00:00+00:00</cap:expires>
    <cap:severity>Minor</cap:severity>
    <id>minor-1</id>
    <title>Yellow Snow-ice Warning issued for Germany - Kreis Saarlouis</title>
  </entry>
  <entry>
    <cap:areaDesc>Kreis Merzig</cap:areaDesc>
    <cap:event>flooding</cap:event>
    <cap:expires>2001-01-01T00:00:00+00:00</cap:expires>
    <cap:severity>Extreme</cap:severity>
    <id>expired-1</id>
    <title>Red Flood Warning issued for Germany - Kreis Merzig</title>
  </entry>
</feed>"#;

    #[test]
    fn parses_warnings_above_threshold() {
        let items = parse(
            FEED.as_bytes(),
            "DE",
            &snapshot(),
            Level::Moderate,
            OffsetDateTime::now_utc(),
        )
        .unwrap();
        assert_eq!(items.len(), 1, "minor and expired dropped");
        let w = &items[0];
        assert_eq!(
            w.title,
            "Orange Wind Warning issued for Germany - Kreis St. Wendel"
        );
        assert_eq!(
            w.guid.as_deref(),
            Some(
                "meteoalarm:https://feeds.meteoalarm.org/api/v1/warnings/feeds-germany/59f1?index_info=1&index_area=13"
            )
        );
        assert_eq!(
            w.url.as_deref(),
            Some("https://meteoalarm.org?geocode=EMMA_ID:DE136")
        );
        assert!(w.location.is_none());
        assert_eq!(
            w.source
                .defaults
                .region
                .country
                .as_ref()
                .map(wireroom_core::CountryCode::as_str),
            Some("DE")
        );
        let ev = w.event.as_ref().unwrap();
        assert_eq!(ev.kind, EventKind::SevereWeather);
        assert!((f32::from(ev.severity) - 0.7).abs() < 1e-6);
        assert!(ev.ends_at.is_some());

        let all = parse(
            FEED.as_bytes(),
            "DE",
            &snapshot(),
            Level::Minor,
            OffsetDateTime::now_utc(),
        )
        .unwrap();
        assert_eq!(all.len(), 2);
    }

    #[test]
    fn validates_countries() {
        let ok = definition(
            "weather_alerts",
            None,
            serde_json::json!({"provider": "meteoalarm", "countries": ["germany"]}),
        );
        assert!(MeteoalarmSource::from_definition(&ok).is_ok());
        let bad = definition(
            "weather_alerts",
            None,
            serde_json::json!({"provider": "meteoalarm", "countries": ["atlantis"]}),
        );
        assert!(
            MeteoalarmSource::from_definition(&bad)
                .err()
                .unwrap()
                .message
                .contains("atlantis")
        );
        let nws = definition(
            "weather_alerts",
            None,
            serde_json::json!({"provider": "nws", "countries": ["germany"]}),
        );
        assert!(MeteoalarmSource::from_definition(&nws).is_err());
    }
}
