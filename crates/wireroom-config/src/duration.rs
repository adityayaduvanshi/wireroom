//! Human-friendly durations in config files: `250ms`, `60s`, `15m`, `1h`, `7d`.

use std::fmt;
use std::str::FromStr;
use std::time::Duration;

use serde::{Deserialize, Serialize};

/// A [`Duration`] written as `<number><unit>` with unit `ms`, `s`, `m`, `h` or `d`.
/// A bare integer is read as seconds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "DurationRepr", into = "String")]
pub struct HumanDuration(Duration);

#[derive(Deserialize)]
#[serde(untagged)]
enum DurationRepr {
    Seconds(u64),
    Text(String),
}

/// A duration string could not be parsed.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid duration `{0}`: expected e.g. 250ms, 30s, 15m, 1h or 7d")]
pub struct DurationError(String);

impl HumanDuration {
    /// Wraps a duration.
    pub const fn new(duration: Duration) -> Self {
        Self(duration)
    }

    /// The wrapped duration.
    pub const fn get(self) -> Duration {
        self.0
    }
}

impl From<HumanDuration> for Duration {
    fn from(value: HumanDuration) -> Self {
        value.0
    }
}

impl FromStr for HumanDuration {
    type Err = DurationError;

    fn from_str(s: &str) -> Result<Self, Self::Err> {
        let s = s.trim();
        let split = s.find(|c: char| !c.is_ascii_digit()).unwrap_or(s.len());
        let (number, unit) = s.split_at(split);
        let n: u64 = number.parse().map_err(|_| DurationError(s.to_owned()))?;
        let millis_per_unit: u64 = match unit.trim() {
            "ms" => 1,
            "" | "s" => 1_000,
            "m" => 60_000,
            "h" => 3_600_000,
            "d" => 86_400_000,
            _ => return Err(DurationError(s.to_owned())),
        };
        n.checked_mul(millis_per_unit)
            .map(|ms| Self(Duration::from_millis(ms)))
            .ok_or_else(|| DurationError(s.to_owned()))
    }
}

impl TryFrom<DurationRepr> for HumanDuration {
    type Error = DurationError;

    fn try_from(value: DurationRepr) -> Result<Self, Self::Error> {
        match value {
            DurationRepr::Seconds(secs) => Ok(Self(Duration::from_secs(secs))),
            DurationRepr::Text(text) => text.parse(),
        }
    }
}

impl fmt::Display for HumanDuration {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let ms = self.0.as_millis();
        let units = [
            (86_400_000, "d"),
            (3_600_000, "h"),
            (60_000, "m"),
            (1_000, "s"),
        ];
        for (size, unit) in units {
            if ms >= size && ms.is_multiple_of(size) {
                return write!(f, "{}{unit}", ms / size);
            }
        }
        write!(f, "{ms}ms")
    }
}

impl From<HumanDuration> for String {
    fn from(value: HumanDuration) -> Self {
        value.to_string()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_units() {
        let cases = [
            ("250ms", Duration::from_millis(250)),
            ("60s", Duration::from_secs(60)),
            ("60", Duration::from_secs(60)),
            ("15m", Duration::from_mins(15)),
            ("1h", Duration::from_hours(1)),
            ("7d", Duration::from_hours(7 * 24)),
        ];
        for (text, expected) in cases {
            assert_eq!(
                text.parse::<HumanDuration>().unwrap().get(),
                expected,
                "{text}"
            );
        }
    }

    #[test]
    fn rejects_garbage() {
        for bad in [
            "",
            "s",
            "1.5s",
            "10 parsecs",
            "-1s",
            "99999999999999999999d",
        ] {
            assert!(bad.parse::<HumanDuration>().is_err(), "{bad}");
        }
    }

    #[test]
    fn displays_largest_exact_unit() {
        assert_eq!(
            HumanDuration::new(Duration::from_mins(15)).to_string(),
            "15m"
        );
        assert_eq!(
            HumanDuration::new(Duration::from_millis(1500)).to_string(),
            "1500ms"
        );
        assert_eq!(HumanDuration::new(Duration::ZERO).to_string(), "0ms");
    }
}
