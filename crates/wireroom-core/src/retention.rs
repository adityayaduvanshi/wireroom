//! Data retention policy: how long each kind of stored data is kept (ADR-0017).
//!
//! The operator sets a [`RetentionSettings`] (YAML defaults, overridden from the admin page);
//! the retention job applies [`RetentionSettings::effective`] cut-offs. Everything here is pure:
//! validation, presets, storage-pressure shortening and size projections.

use std::collections::BTreeMap;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

const MINUTE: u64 = 60;
const HOUR: u64 = 3_600;
const DAY: u64 = 86_400;

/// A class of stored data with its own retention time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub enum RetentionTarget {
    /// News (and every other non-event item), by publication time.
    News,
    /// Aircraft positions, by last update.
    Flights,
    /// World events other than flights, once over, by last update.
    Events,
    /// Raw quote observations.
    QuoteTicks,
    /// OHLC candles (1m, 5m, 1h, 1d).
    Candles,
    /// Dedupe keys of deleted items (stop deleted articles being imported again).
    DedupeKeys,
    /// Relayed and indexed outbox rows.
    Outbox,
    /// Daily per-country/category counters kept for baselines.
    DailyStats,
}

/// Allowed range of one target's retention time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TargetBounds {
    /// Shortest allowed retention (seconds).
    pub min_secs: u64,
    /// Longest allowed finite retention (seconds).
    pub max_secs: u64,
    /// Whether "keep forever" is allowed.
    pub forever_allowed: bool,
}

impl RetentionTarget {
    /// Every target, in display order.
    pub const ALL: [Self; 8] = [
        Self::News,
        Self::Flights,
        Self::Events,
        Self::QuoteTicks,
        Self::Candles,
        Self::DedupeKeys,
        Self::Outbox,
        Self::DailyStats,
    ];

    /// Stable identifier (`news`, `quote_ticks`, ...).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::News => "news",
            Self::Flights => "flights",
            Self::Events => "events",
            Self::QuoteTicks => "quote_ticks",
            Self::Candles => "candles",
            Self::DedupeKeys => "dedupe_keys",
            Self::Outbox => "outbox",
            Self::DailyStats => "daily_stats",
        }
    }

    /// Human label.
    pub fn label(self) -> &'static str {
        match self {
            Self::News => "News items",
            Self::Flights => "Flights",
            Self::Events => "World events",
            Self::QuoteTicks => "Quote ticks",
            Self::Candles => "Candles",
            Self::DedupeKeys => "Dedupe keys",
            Self::Outbox => "Outbox",
            Self::DailyStats => "Daily stats",
        }
    }

    /// What the retention time means for this target.
    pub fn description(self) -> &'static str {
        match self {
            Self::News => {
                "Articles older than this (by publication time) are deleted, with their search entries and story terms."
            }
            Self::Flights => {
                "Aircraft not seen for this long are removed from the map and the database."
            }
            Self::Events => {
                "Earthquakes, fires, storms and alerts are deleted this long after they end. Events still marked active are kept until 30 days after their last update."
            }
            Self::QuoteTicks => {
                "Raw price observations. Candles are built from them, so at least 3 days are kept."
            }
            Self::Candles => "1-minute to 1-day OHLC candles used by the price charts.",
            Self::DedupeKeys => {
                "How long a deleted article is remembered, so feeds that still list it do not import it again."
            }
            Self::Outbox => {
                "Delivery bookkeeping: rows already published to the bus and the search index."
            }
            Self::DailyStats => {
                "Small daily counters (items, sentiment) per country and category, kept as baselines after the items are gone."
            }
        }
    }

    /// Allowed range.
    pub fn bounds(self) -> TargetBounds {
        let (min_secs, max_secs, forever_allowed) = match self {
            Self::News => (6 * HOUR, 365 * DAY, true),
            Self::Flights | Self::Outbox => (10 * MINUTE, 7 * DAY, false),
            Self::Events => (HOUR, 365 * DAY, true),
            // The 1h/1d candle refresh windows reach 2 days back (migration 0009).
            Self::QuoteTicks => (3 * DAY, 365 * DAY, true),
            Self::Candles => (7 * DAY, 3_650 * DAY, true),
            Self::DedupeKeys => (DAY, 365 * DAY, true),
            Self::DailyStats => (30 * DAY, 3_650 * DAY, true),
        };
        TargetBounds {
            min_secs,
            max_secs,
            forever_allowed,
        }
    }

    /// Whether storage pressure shortens this target's retention.
    pub fn pressure_sensitive(self) -> bool {
        matches!(
            self,
            Self::News | Self::Flights | Self::Events | Self::QuoteTicks
        )
    }
}

impl fmt::Display for RetentionTarget {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// An unknown retention target name.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("unknown retention target `{0}`")]
pub struct UnknownTarget(pub String);

impl FromStr for RetentionTarget {
    type Err = UnknownTarget;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|t| t.as_str() == s)
            .ok_or_else(|| UnknownTarget(s.to_owned()))
    }
}

/// Retention time per target in seconds; `None` keeps data forever.
pub type Policies = BTreeMap<RetentionTarget, Option<u64>>;

/// Everything the operator can set.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionSettings {
    /// Retention per target (seconds, `null` = forever). Every target must be present.
    #[cfg_attr(feature = "openapi", schema(value_type = BTreeMap<String, Option<u64>>))]
    pub policies: Policies,
    /// When set, nothing is deleted (daily stats are still collected).
    pub paused: bool,
    /// Storage quota of the database in bytes (e.g. 500 MB on a free hosted plan), if any.
    pub quota_bytes: Option<u64>,
    /// Share of the quota (percent) above which storage pressure halves retention times.
    pub pressure_pct: u8,
}

/// One problem with submitted settings.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionIssue {
    /// Offending field (`policies.news`, `pressure_pct`, ...).
    pub field: String,
    /// What is wrong.
    pub problem: String,
}

/// Smallest accepted quota (anything smaller cannot hold the schema and taxonomy).
pub const MIN_QUOTA_BYTES: u64 = 64 * 1024 * 1024;

/// Events reported active are kept at least this long after their last update.
pub const STALE_ACTIVE_EVENT_SECS: u64 = 30 * DAY;

impl RetentionSettings {
    /// Checks every field; an empty list means valid.
    pub fn validate(&self) -> Vec<RetentionIssue> {
        let mut issues = Vec::new();
        let mut push = |field: String, problem: String| {
            issues.push(RetentionIssue { field, problem });
        };
        for target in RetentionTarget::ALL {
            let field = format!("policies.{target}");
            let b = target.bounds();
            match self.policies.get(&target) {
                None => push(field, "missing".into()),
                Some(None) if !b.forever_allowed => {
                    push(field, "cannot be kept forever".into());
                }
                Some(Some(secs)) if *secs < b.min_secs || *secs > b.max_secs => push(
                    field,
                    format!(
                        "must be between {} and {}",
                        format_secs(b.min_secs),
                        format_secs(b.max_secs)
                    ),
                ),
                Some(_) => {}
            }
        }
        if !(50..=99).contains(&self.pressure_pct) {
            push("pressure_pct".into(), "must be between 50 and 99".into());
        }
        if self.quota_bytes.is_some_and(|q| q < MIN_QUOTA_BYTES) {
            push(
                "quota_bytes".into(),
                format!("must be at least {MIN_QUOTA_BYTES} bytes (64 MB)"),
            );
        }
        issues
    }

    /// Whether a database of `db_bytes` is under storage pressure.
    pub fn under_pressure(&self, db_bytes: u64) -> bool {
        self.quota_bytes.is_some_and(|q| {
            u128::from(db_bytes) * 100 >= u128::from(q) * u128::from(self.pressure_pct)
        })
    }

    /// Retention times the job applies. Under pressure, finite retention of pressure-sensitive
    /// targets is halved (never below the target's minimum).
    pub fn effective(&self, pressure: bool) -> Policies {
        RetentionTarget::ALL
            .into_iter()
            .map(|target| {
                let keep = self.policies.get(&target).copied().flatten();
                let keep = match keep {
                    Some(secs) if pressure && target.pressure_sensitive() => {
                        Some((secs / 2).max(target.bounds().min_secs).min(secs))
                    }
                    other => other,
                };
                (target, keep)
            })
            .collect()
    }

    /// Settings with `policies` replaced.
    #[must_use]
    pub fn with_policies(mut self, policies: Policies) -> Self {
        self.policies = policies;
        self
    }
}

/// A named set of policies offered on the admin page.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct RetentionPreset {
    /// Identifier.
    pub id: &'static str,
    /// Display name.
    pub name: &'static str,
    /// What it is for.
    pub description: &'static str,
    /// The policies.
    #[cfg_attr(feature = "openapi", schema(value_type = BTreeMap<String, Option<u64>>))]
    pub policies: Policies,
}

fn policies(values: [Option<u64>; 8]) -> Policies {
    RetentionTarget::ALL.into_iter().zip(values).collect()
}

/// Built-in presets.
pub fn presets() -> Vec<RetentionPreset> {
    vec![
        RetentionPreset {
            id: "free_tier",
            name: "Free tier (500 MB)",
            description: "Two days of news for a hosted free database plan.",
            policies: policies([
                Some(2 * DAY),
                Some(30 * MINUTE),
                Some(DAY),
                Some(3 * DAY),
                Some(90 * DAY),
                Some(7 * DAY),
                Some(HOUR),
                None,
            ]),
        },
        RetentionPreset {
            id: "balanced",
            name: "Balanced",
            description: "A month of news; a few GB of disk.",
            policies: policies([
                Some(30 * DAY),
                Some(HOUR),
                Some(30 * DAY),
                Some(30 * DAY),
                None,
                Some(30 * DAY),
                Some(DAY),
                None,
            ]),
        },
        RetentionPreset {
            id: "keep_everything",
            name: "Keep everything",
            description: "Nothing is deleted except plumbing (flights, outbox).",
            policies: policies([None, Some(HOUR), None, None, None, None, Some(DAY), None]),
        },
    ]
}

/// Measured size and growth of one target.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct TargetMeasure {
    /// The target.
    pub target: RetentionTarget,
    /// Stored rows.
    pub rows: u64,
    /// Bytes attributed to the target (table, indexes and companion tables).
    pub bytes: u64,
    /// Rows added in the last 24 hours.
    pub rows_per_day: u64,
}

impl TargetMeasure {
    /// Average stored bytes per row.
    pub fn bytes_per_row(&self) -> f64 {
        if self.rows == 0 {
            0.0
        } else {
            to_f64(self.bytes) / to_f64(self.rows)
        }
    }

    /// Bytes added per day at the current rate.
    pub fn growth_bytes_per_day(&self) -> u64 {
        to_u64(self.bytes_per_row() * to_f64(self.rows_per_day))
    }

    /// Estimated size once retention `keep` has been in force for a while: a day's growth times
    /// the retention in days. `None` when kept forever (grows without bound).
    pub fn steady_state_bytes(&self, keep: Option<u64>) -> Option<u64> {
        keep.map(|secs| to_u64(to_f64(self.growth_bytes_per_day()) * to_f64(secs) / to_f64(DAY)))
    }
}

#[allow(clippy::cast_precision_loss)] // sizes and counts far below 2^52
fn to_f64(v: u64) -> f64 {
    v as f64
}

#[allow(clippy::cast_possible_truncation, clippy::cast_sign_loss)] // saturating float cast
fn to_u64(v: f64) -> u64 {
    if v.is_finite() && v > 0.0 {
        v as u64
    } else {
        0
    }
}

/// Formats seconds compactly: `45s`, `30m`, `6h`, `2d`, `1d 12h`.
pub fn format_secs(secs: u64) -> String {
    if secs == 0 {
        return "0s".into();
    }
    let parts = [(DAY, "d"), (HOUR, "h"), (MINUTE, "m"), (1, "s")];
    let mut rest = secs;
    let mut out = Vec::new();
    for (unit, suffix) in parts {
        if rest >= unit {
            out.push(format!("{}{suffix}", rest / unit));
            rest %= unit;
        }
        if out.len() == 2 {
            break;
        }
    }
    out.join(" ")
}

/// Formats an optional retention (`None` = `forever`).
pub fn format_keep(keep: Option<u64>) -> String {
    keep.map_or_else(|| "forever".into(), format_secs)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn free_tier() -> RetentionSettings {
        RetentionSettings {
            policies: presets()[0].policies.clone(),
            paused: false,
            quota_bytes: Some(500 * 1024 * 1024),
            pressure_pct: 85,
        }
    }

    #[test]
    fn presets_are_valid_and_complete() {
        for preset in presets() {
            let settings = free_tier().with_policies(preset.policies.clone());
            assert_eq!(settings.validate(), vec![], "preset {}", preset.id);
            assert_eq!(preset.policies.len(), RetentionTarget::ALL.len());
        }
    }

    #[test]
    fn targets_round_trip_through_strings_and_json() {
        for target in RetentionTarget::ALL {
            assert_eq!(target.as_str().parse::<RetentionTarget>(), Ok(target));
            let json = serde_json::to_value(target).unwrap();
            assert_eq!(json, serde_json::json!(target.as_str()));
        }
        assert!("tweets".parse::<RetentionTarget>().is_err());
    }

    #[test]
    fn validation_reports_each_problem() {
        let mut s = free_tier();
        s.policies.insert(RetentionTarget::News, Some(60));
        s.policies.insert(RetentionTarget::Flights, None);
        s.policies.remove(&RetentionTarget::Outbox);
        s.pressure_pct = 100;
        s.quota_bytes = Some(1024);
        let fields: Vec<String> = s.validate().into_iter().map(|i| i.field).collect();
        assert_eq!(
            fields,
            [
                "policies.news",
                "policies.flights",
                "policies.outbox",
                "pressure_pct",
                "quota_bytes"
            ]
        );
    }

    #[test]
    fn settings_json_rejects_unknown_targets_and_fields() {
        let bad = serde_json::json!({
            "policies": {"tweets": 60}, "paused": false, "quota_bytes": null, "pressure_pct": 85
        });
        assert!(serde_json::from_value::<RetentionSettings>(bad).is_err());
        let extra = serde_json::json!({
            "policies": {}, "paused": false, "quota_bytes": null, "pressure_pct": 85, "x": 1
        });
        assert!(serde_json::from_value::<RetentionSettings>(extra).is_err());
    }

    #[test]
    fn pressure_starts_at_the_configured_share_of_the_quota() {
        let s = free_tier();
        let quota = 500 * 1024 * 1024;
        assert!(!s.under_pressure(quota * 84 / 100));
        assert!(s.under_pressure(quota * 85 / 100));
        let no_quota = RetentionSettings {
            quota_bytes: None,
            ..s
        };
        assert!(!no_quota.under_pressure(u64::MAX));
    }

    #[test]
    fn pressure_halves_sensitive_targets_down_to_their_minimum() {
        let s = free_tier();
        let normal = s.effective(false);
        assert_eq!(normal, s.policies);
        let tight = s.effective(true);
        assert_eq!(tight[&RetentionTarget::News], Some(DAY));
        // 30m halved is 15m, above the 10m minimum.
        assert_eq!(tight[&RetentionTarget::Flights], Some(15 * MINUTE));
        // Already at the 3-day minimum.
        assert_eq!(tight[&RetentionTarget::QuoteTicks], Some(3 * DAY));
        // Not pressure-sensitive.
        assert_eq!(tight[&RetentionTarget::Candles], Some(90 * DAY));
        assert_eq!(tight[&RetentionTarget::DailyStats], None);
    }

    #[test]
    fn projections_scale_with_retention() {
        let m = TargetMeasure {
            target: RetentionTarget::News,
            rows: 1_000,
            bytes: 2_000_000,
            rows_per_day: 500,
        };
        assert!((m.bytes_per_row() - 2_000.0).abs() < f64::EPSILON);
        assert_eq!(m.growth_bytes_per_day(), 1_000_000);
        assert_eq!(m.steady_state_bytes(Some(2 * DAY)), Some(2_000_000));
        assert_eq!(m.steady_state_bytes(None), None);
        let empty = TargetMeasure { rows: 0, ..m };
        assert_eq!(empty.growth_bytes_per_day(), 0);
    }

    #[test]
    fn formats_durations() {
        assert_eq!(format_secs(45), "45s");
        assert_eq!(format_secs(30 * MINUTE), "30m");
        assert_eq!(format_secs(2 * DAY), "2d");
        assert_eq!(format_secs(DAY + 12 * HOUR + 5), "1d 12h");
        assert_eq!(format_keep(None), "forever");
    }
}
