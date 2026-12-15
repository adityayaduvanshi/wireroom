//! Market calendar: exchanges, their trading sessions, holidays and time zones
//! (`config/markets.yaml`). Pure computation: the current [`MarketState`] of an exchange and when
//! it next changes.

use std::collections::BTreeMap;

use jiff::Timestamp;
use jiff::civil::{Date, Time, Weekday};
use jiff::tz::TimeZone;
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;

use crate::codes::CountryCode;
use crate::item::MarketState;

/// An exchange as written in `config/markets.yaml`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExchangeSpec {
    /// Id (ISO 10383 MIC where one exists, e.g. `XNYS`; `CRYPTO`, `FX` for the 24h markets).
    pub id: String,
    /// Display name.
    pub name: String,
    /// Country (ISO 3166-1), if the market has one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub country: Option<CountryCode>,
    /// IANA time zone of the session times.
    pub timezone: String,
    /// Open around the clock (crypto).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub always_open: bool,
    /// Open continuously from one weekday time to another (forex: `sun 17:00` to `fri 17:00`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub week: Option<WeekSpec>,
    /// Daily sessions on trading days.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<SessionsSpec>,
    /// Full-day closures (`YYYY-MM-DD`, local date).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub holidays: Vec<String>,
    /// Early closes: local date → closing time (`HH:MM`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub early_closes: BTreeMap<String, String>,
}

/// A continuous weekly window.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct WeekSpec {
    /// Opening weekday and time, e.g. `sun 17:00`.
    pub opens: String,
    /// Closing weekday and time, e.g. `fri 17:00`.
    pub closes: String,
}

/// Daily sessions, as `HH:MM-HH:MM` spans in local time.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SessionsSpec {
    /// Pre-market session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pre: Option<String>,
    /// Regular sessions (two with a lunch break).
    pub regular: Vec<String>,
    /// After-hours session.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub post: Option<String>,
    /// Trading weekdays (`mon`..`sun`); default Monday to Friday.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub days: Vec<String>,
}

/// The calendar is invalid.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("exchange `{exchange}`: {reason}")]
pub struct CalendarError {
    /// Exchange id.
    pub exchange: String,
    /// What is wrong.
    pub reason: String,
}

type Span = (Time, Time);

#[derive(Debug, Clone)]
enum Schedule {
    Always,
    /// Minutes since Sunday 00:00 (local).
    Week {
        opens: u32,
        closes: u32,
    },
    Sessions {
        pre: Option<Span>,
        regular: Vec<Span>,
        post: Option<Span>,
        days: Vec<Weekday>,
    },
}

/// A validated exchange.
#[derive(Debug, Clone)]
pub struct Exchange {
    spec: ExchangeSpec,
    tz: TimeZone,
    schedule: Schedule,
    holidays: Vec<Date>,
    early_closes: BTreeMap<Date, Time>,
}

fn parse_time(s: &str) -> Option<Time> {
    let (h, m) = s.trim().split_once(':')?;
    Time::new(h.parse().ok()?, m.parse().ok()?, 0, 0).ok()
}

fn parse_span(s: &str) -> Option<Span> {
    let (a, b) = s.split_once('-')?;
    let (a, b) = (parse_time(a)?, parse_time(b)?);
    (a < b).then_some((a, b))
}

fn parse_weekday(s: &str) -> Option<Weekday> {
    Some(match s.trim().to_ascii_lowercase().get(..3)? {
        "mon" => Weekday::Monday,
        "tue" => Weekday::Tuesday,
        "wed" => Weekday::Wednesday,
        "thu" => Weekday::Thursday,
        "fri" => Weekday::Friday,
        "sat" => Weekday::Saturday,
        "sun" => Weekday::Sunday,
        _ => return None,
    })
}

fn minute_of_week(day: Weekday, time: Time) -> u32 {
    let day = u32::from(day.to_sunday_zero_offset().unsigned_abs());
    let (h, m) = (
        u32::from(time.hour().unsigned_abs()),
        u32::from(time.minute().unsigned_abs()),
    );
    day * 1440 + h * 60 + m
}

fn parse_week_time(s: &str) -> Option<u32> {
    let (day, time) = s.trim().split_once(' ')?;
    Some(minute_of_week(parse_weekday(day)?, parse_time(time)?))
}

/// Converts between `time` (used across Wireroom) and `jiff` (used for time zones).
fn to_jiff(t: OffsetDateTime) -> Timestamp {
    Timestamp::from_second(t.unix_timestamp()).unwrap_or(Timestamp::UNIX_EPOCH)
}

fn from_jiff(t: Timestamp) -> OffsetDateTime {
    OffsetDateTime::from_unix_timestamp(t.as_second()).unwrap_or(OffsetDateTime::UNIX_EPOCH)
}

impl Exchange {
    /// Validates a spec (time zone, spans, dates).
    pub fn new(spec: ExchangeSpec) -> Result<Self, CalendarError> {
        let err = |reason: String| CalendarError {
            exchange: spec.id.clone(),
            reason,
        };
        if spec.id.is_empty()
            || spec.id.len() > 16
            || !spec
                .id
                .bytes()
                .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            return Err(err("id must be 1-16 characters A-Z 0-9".into()));
        }
        let tz = TimeZone::get(&spec.timezone)
            .map_err(|e| err(format!("unknown time zone `{}`: {e}", spec.timezone)))?;
        let modes = [
            spec.always_open,
            spec.week.is_some(),
            spec.sessions.is_some(),
        ];
        if modes.iter().filter(|m| **m).count() != 1 {
            return Err(err(
                "set exactly one of always_open, week or sessions".into()
            ));
        }
        let schedule = if spec.always_open {
            Schedule::Always
        } else if let Some(week) = &spec.week {
            let opens = parse_week_time(&week.opens)
                .ok_or_else(|| err(format!("bad week.opens `{}`", week.opens)))?;
            let closes = parse_week_time(&week.closes)
                .ok_or_else(|| err(format!("bad week.closes `{}`", week.closes)))?;
            Schedule::Week { opens, closes }
        } else if let Some(s) = &spec.sessions {
            let span = |v: &str| parse_span(v).ok_or_else(|| err(format!("bad session `{v}`")));
            let regular = s
                .regular
                .iter()
                .map(|v| span(v))
                .collect::<Result<Vec<_>, _>>()?;
            if regular.is_empty() {
                return Err(err("sessions.regular must not be empty".into()));
            }
            let days = if s.days.is_empty() {
                vec![
                    Weekday::Monday,
                    Weekday::Tuesday,
                    Weekday::Wednesday,
                    Weekday::Thursday,
                    Weekday::Friday,
                ]
            } else {
                s.days
                    .iter()
                    .map(|d| parse_weekday(d).ok_or_else(|| err(format!("bad weekday `{d}`"))))
                    .collect::<Result<Vec<_>, _>>()?
            };
            Schedule::Sessions {
                pre: s.pre.as_deref().map(span).transpose()?,
                regular,
                post: s.post.as_deref().map(span).transpose()?,
                days,
            }
        } else {
            Schedule::Always
        };
        let holidays = spec
            .holidays
            .iter()
            .map(|d| {
                d.parse::<Date>()
                    .map_err(|_| err(format!("bad holiday `{d}`")))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let early_closes = spec
            .early_closes
            .iter()
            .map(|(d, t)| {
                Ok((
                    d.parse::<Date>()
                        .map_err(|_| err(format!("bad early close date `{d}`")))?,
                    parse_time(t).ok_or_else(|| err(format!("bad early close time `{t}`")))?,
                ))
            })
            .collect::<Result<BTreeMap<_, _>, CalendarError>>()?;
        Ok(Self {
            spec,
            tz,
            schedule,
            holidays,
            early_closes,
        })
    }

    /// The spec it was built from.
    pub fn spec(&self) -> &ExchangeSpec {
        &self.spec
    }

    /// Exchange id.
    pub fn id(&self) -> &str {
        &self.spec.id
    }

    /// Whether holidays are configured (otherwise only weekdays and session times are known).
    pub fn has_holidays(&self) -> bool {
        !self.holidays.is_empty()
    }

    /// Local wall-clock time at `now` (RFC 3339 with offset).
    pub fn local_time(&self, now: OffsetDateTime) -> String {
        to_jiff(now)
            .to_zoned_datetime(self.tz.clone())
            .strftime("%Y-%m-%dT%H:%M:%S%:z")
            .to_string()
    }

    /// Session state at `now`.
    pub fn state_at(&self, now: OffsetDateTime) -> MarketState {
        let zoned = to_jiff(now).to_zoned_datetime(self.tz.clone());
        match &self.schedule {
            Schedule::Always => MarketState::Continuous,
            Schedule::Week { opens, closes } => {
                let m = minute_of_week(zoned.weekday(), zoned.time());
                let open = if opens < closes {
                    (*opens..*closes).contains(&m)
                } else {
                    m >= *opens || m < *closes
                };
                if open {
                    MarketState::Open
                } else {
                    MarketState::Closed
                }
            }
            Schedule::Sessions {
                pre,
                regular,
                post,
                days,
            } => {
                let (date, time) = (zoned.date(), zoned.time());
                if !days.contains(&date.weekday()) || self.holidays.contains(&date) {
                    return MarketState::Closed;
                }
                let early = self.early_closes.get(&date).copied();
                let within = |(a, b): Span| time >= a && time < b;
                let open = regular
                    .iter()
                    .any(|&(a, b)| within((a, early.map_or(b, |e| b.min(e)))));
                if open {
                    MarketState::Open
                } else if pre.is_some_and(within) {
                    MarketState::Pre
                } else if early.is_none() && post.is_some_and(within) {
                    MarketState::Post
                } else {
                    MarketState::Closed
                }
            }
        }
    }

    /// Candidate instants where the state may change, after `now` (about ten days ahead).
    fn boundaries(&self, now: OffsetDateTime) -> Vec<Timestamp> {
        let zoned = to_jiff(now).to_zoned_datetime(self.tz.clone());
        let mut times: Vec<Time> = Vec::new();
        match &self.schedule {
            Schedule::Always => return Vec::new(),
            Schedule::Week { opens, closes } => {
                for m in [opens, closes] {
                    if let Ok(t) = Time::new(
                        i8::try_from(m % 1440 / 60).unwrap_or(0),
                        i8::try_from(m % 60).unwrap_or(0),
                        0,
                        0,
                    ) {
                        times.push(t);
                    }
                }
            }
            Schedule::Sessions {
                pre, regular, post, ..
            } => {
                for (a, b) in pre.iter().chain(regular.iter()).chain(post.iter()) {
                    times.extend([*a, *b]);
                }
                times.extend(self.early_closes.values().copied());
            }
        }
        let mut out = Vec::new();
        let mut date = zoned.date();
        for _ in 0..=10 {
            for t in &times {
                if let Ok(z) = date.to_datetime(*t).to_zoned_datetime(self.tz.clone())
                    && z.timestamp() > to_jiff(now)
                {
                    out.push(z.timestamp());
                }
            }
            match date.tomorrow() {
                Ok(d) => date = d,
                Err(_) => break,
            }
        }
        out.sort();
        out.dedup();
        out
    }

    /// The next state change after `now`: the new state and when (within about ten days).
    pub fn next_change(&self, now: OffsetDateTime) -> Option<(MarketState, OffsetDateTime)> {
        let current = self.state_at(now);
        self.boundaries(now).into_iter().find_map(|t| {
            let at = from_jiff(t);
            let state = self.state_at(at);
            (state != current).then_some((state, at))
        })
    }
}

/// All configured exchanges.
#[derive(Debug, Clone, Default)]
pub struct MarketCalendar {
    exchanges: Vec<Exchange>,
}

impl MarketCalendar {
    /// Validates every exchange; ids must be unique.
    pub fn new(specs: Vec<ExchangeSpec>) -> Result<Self, CalendarError> {
        let mut exchanges: Vec<Exchange> = Vec::with_capacity(specs.len());
        for spec in specs {
            if exchanges.iter().any(|e| e.id() == spec.id) {
                return Err(CalendarError {
                    exchange: spec.id,
                    reason: "duplicate id".into(),
                });
            }
            exchanges.push(Exchange::new(spec)?);
        }
        Ok(Self { exchanges })
    }

    /// All exchanges, in configuration order.
    pub fn exchanges(&self) -> &[Exchange] {
        &self.exchanges
    }

    /// One exchange by id (case-insensitive).
    pub fn get(&self, id: &str) -> Option<&Exchange> {
        self.exchanges
            .iter()
            .find(|e| e.id().eq_ignore_ascii_case(id))
    }

    /// State of an exchange at `now`; `None` for an unknown id.
    pub fn state(&self, id: &str, now: OffsetDateTime) -> Option<MarketState> {
        self.get(id).map(|e| e.state_at(now))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use time::macros::datetime;

    fn nyse() -> Exchange {
        Exchange::new(ExchangeSpec {
            id: "XNYS".into(),
            name: "NYSE".into(),
            country: CountryCode::parse("US").ok(),
            timezone: "America/New_York".into(),
            always_open: false,
            week: None,
            sessions: Some(SessionsSpec {
                pre: Some("04:00-09:30".into()),
                regular: vec!["09:30-16:00".into()],
                post: Some("16:00-20:00".into()),
                days: vec![],
            }),
            holidays: vec!["2026-12-25".into()],
            early_closes: [("2026-11-27".to_owned(), "13:00".to_owned())].into(),
        })
        .unwrap()
    }

    #[test]
    fn sessions_holidays_and_early_closes() {
        let x = nyse();
        // Tuesday 2026-12-15, 15:00 UTC = 10:00 EST.
        assert_eq!(
            x.state_at(datetime!(2026-12-15 15:00 UTC)),
            MarketState::Open
        );
        assert_eq!(
            x.state_at(datetime!(2026-12-15 12:00 UTC)),
            MarketState::Pre
        );
        assert_eq!(
            x.state_at(datetime!(2026-12-15 22:00 UTC)),
            MarketState::Post
        );
        assert_eq!(
            x.state_at(datetime!(2026-12-16 03:00 UTC)),
            MarketState::Closed
        );
        assert_eq!(
            x.state_at(datetime!(2026-12-19 15:00 UTC)),
            MarketState::Closed,
            "Saturday"
        );
        assert_eq!(
            x.state_at(datetime!(2026-12-25 15:00 UTC)),
            MarketState::Closed,
            "holiday"
        );
        // Day after Thanksgiving closes at 13:00 and has no after-hours session.
        assert_eq!(
            x.state_at(datetime!(2026-11-27 17:30 UTC)),
            MarketState::Open
        );
        assert_eq!(
            x.state_at(datetime!(2026-11-27 18:30 UTC)),
            MarketState::Closed
        );
        // Summer time: 13:30 UTC is 09:30 EDT.
        assert_eq!(
            x.state_at(datetime!(2026-07-15 13:30 UTC)),
            MarketState::Open
        );
        assert_eq!(
            x.state_at(datetime!(2026-07-15 13:29 UTC)),
            MarketState::Pre
        );
        let (state, at) = x.next_change(datetime!(2026-12-15 15:00 UTC)).unwrap();
        assert_eq!(
            (state, at),
            (MarketState::Post, datetime!(2026-12-15 21:00 UTC))
        );
        let (state, at) = x.next_change(datetime!(2026-12-24 02:00 UTC)).unwrap();
        assert_eq!(state, MarketState::Pre);
        assert_eq!(at, datetime!(2026-12-24 09:00 UTC));
    }

    #[test]
    fn continuous_and_weekly_markets() {
        let cal = MarketCalendar::new(vec![
            ExchangeSpec {
                id: "CRYPTO".into(),
                name: "Crypto".into(),
                country: None,
                timezone: "UTC".into(),
                always_open: true,
                week: None,
                sessions: None,
                holidays: vec![],
                early_closes: BTreeMap::new(),
            },
            ExchangeSpec {
                id: "FX".into(),
                name: "Forex".into(),
                country: None,
                timezone: "America/New_York".into(),
                always_open: false,
                week: Some(WeekSpec {
                    opens: "sun 17:00".into(),
                    closes: "fri 17:00".into(),
                }),
                sessions: None,
                holidays: vec![],
                early_closes: BTreeMap::new(),
            },
        ])
        .unwrap();
        let now = datetime!(2026-12-19 12:00 UTC); // Saturday
        assert_eq!(cal.state("crypto", now), Some(MarketState::Continuous));
        assert!(cal.get("CRYPTO").unwrap().next_change(now).is_none());
        assert_eq!(cal.state("FX", now), Some(MarketState::Closed));
        assert_eq!(
            cal.state("FX", datetime!(2026-12-16 12:00 UTC)),
            Some(MarketState::Open)
        );
        let (state, at) = cal.get("FX").unwrap().next_change(now).unwrap();
        assert_eq!(
            (state, at),
            (MarketState::Open, datetime!(2026-12-20 22:00 UTC))
        );
        assert_eq!(cal.state("NOPE", now), None);
    }

    #[test]
    fn rejects_bad_specs() {
        let mut spec = nyse().spec().clone();
        spec.timezone = "Mars/Olympus".into();
        assert!(
            Exchange::new(spec.clone())
                .unwrap_err()
                .reason
                .contains("time zone")
        );
        spec.timezone = "UTC".into();
        spec.always_open = true;
        assert!(Exchange::new(spec.clone()).is_err(), "two schedules");
        spec.always_open = false;
        spec.holidays = vec!["2026-13-01".into()];
        assert!(Exchange::new(spec).is_err());
    }
}
