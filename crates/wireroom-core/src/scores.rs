//! Bounded numeric newtypes (sentiment, importance, confidence, severity, reliability tier).

use std::fmt;

use serde::{Deserialize, Serialize};

/// The `f64` whose shortest decimal form equals the `f32`'s shortest decimal form.
pub fn shortest_f64(value: f32) -> f64 {
    value
        .to_string()
        .parse()
        .unwrap_or_else(|_| f64::from(value))
}

/// A number was outside its allowed range or not finite.
#[derive(Debug, Clone, PartialEq, thiserror::Error)]
#[error("{kind} must be a finite number in {min}..={max}, got {value}")]
pub struct RangeError {
    /// Name of the bounded type.
    pub kind: &'static str,
    /// Rejected value.
    pub value: f64,
    /// Inclusive minimum.
    pub min: f64,
    /// Inclusive maximum.
    pub max: f64,
}

macro_rules! bounded_f32 {
    ($(#[$meta:meta])* $name:ident, $kind:literal, $min:expr, $max:expr) => {
        $(#[$meta])*
        #[derive(Debug, Clone, Copy, PartialEq, PartialOrd, Deserialize)]
        #[serde(try_from = "f32")]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        pub struct $name(f32);

        impl $name {
            /// Inclusive lower bound.
            pub const MIN: f32 = $min;
            /// Inclusive upper bound.
            pub const MAX: f32 = $max;

            /// Validates a value; rejects NaN, infinities and out-of-range values.
            pub fn new(value: f32) -> Result<Self, RangeError> {
                if value.is_finite() && (Self::MIN..=Self::MAX).contains(&value) {
                    Ok(Self(value))
                } else {
                    Err(RangeError {
                        kind: $kind,
                        value: f64::from(value),
                        min: f64::from(Self::MIN),
                        max: f64::from(Self::MAX),
                    })
                }
            }

            /// Clamps a value into range. NaN maps to the lower bound.
            pub fn clamped(value: f32) -> Self {
                if value.is_nan() { Self(Self::MIN) } else { Self(value.clamp(Self::MIN, Self::MAX)) }
            }

            /// The raw value.
            pub fn get(self) -> f32 {
                self.0
            }
        }

        impl TryFrom<f32> for $name {
            type Error = RangeError;
            fn try_from(value: f32) -> Result<Self, Self::Error> {
                Self::new(value)
            }
        }

        impl From<$name> for f32 {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl Serialize for $name {
            /// Serializes the shortest decimal form of the `f32` (`0.6`, not `0.6000000238418579`),
            /// even when serialized through `serde_json::Value` (which stores `f64`).
            fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
                serializer.serialize_f64(shortest_f64(self.0))
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                self.0.fmt(f)
            }
        }
    };
}

bounded_f32!(
    /// Sentiment polarity, `-1.0` (negative) ..= `1.0` (positive).
    Sentiment,
    "sentiment",
    -1.0,
    1.0
);
bounded_f32!(
    /// Importance score, `0.0..=1.0`.
    Importance,
    "importance",
    0.0,
    1.0
);
bounded_f32!(
    /// Classifier confidence, `0.0..=1.0`.
    Confidence,
    "confidence",
    0.0,
    1.0
);
bounded_f32!(
    /// Normalized event severity, `0.0..=1.0`.
    Severity,
    "severity",
    0.0,
    1.0
);

/// Source reliability tier: `1` (most reliable, e.g. wire services) ..= `5` (least).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "u8", into = "u8")]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct ReliabilityTier(u8);

impl ReliabilityTier {
    /// Most reliable tier.
    pub const BEST: Self = Self(1);
    /// Least reliable tier.
    pub const WORST: Self = Self(5);

    /// Validates a tier in `1..=5`.
    pub fn new(value: u8) -> Result<Self, RangeError> {
        if (1..=5).contains(&value) {
            Ok(Self(value))
        } else {
            Err(RangeError {
                kind: "reliability tier",
                value: f64::from(value),
                min: 1.0,
                max: 5.0,
            })
        }
    }

    /// The raw tier number.
    pub fn get(self) -> u8 {
        self.0
    }
}

impl Default for ReliabilityTier {
    fn default() -> Self {
        Self(3)
    }
}

impl TryFrom<u8> for ReliabilityTier {
    type Error = RangeError;
    fn try_from(value: u8) -> Result<Self, Self::Error> {
        Self::new(value)
    }
}

impl From<ReliabilityTier> for u8 {
    fn from(value: ReliabilityTier) -> Self {
        value.0
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn rejects_out_of_range_and_non_finite() {
        assert!(Sentiment::new(-1.0).is_ok());
        assert!(Sentiment::new(1.01).is_err());
        assert!(Importance::new(f32::NAN).is_err());
        assert!(Importance::new(f32::INFINITY).is_err());
        assert!(serde_json::from_str::<Importance>("1.5").is_err());
        assert!(ReliabilityTier::new(0).is_err());
        assert!(ReliabilityTier::new(6).is_err());
    }

    #[test]
    fn serializes_shortest_form_even_via_value() {
        let i = Importance::new(0.6).unwrap();
        assert_eq!(serde_json::to_string(&i).unwrap(), "0.6");
        assert_eq!(serde_json::to_value(i).unwrap().to_string(), "0.6");
        let back: Importance = serde_json::from_value(serde_json::to_value(i).unwrap()).unwrap();
        assert_eq!(back, i);
    }

    #[test]
    fn clamps() {
        assert!((Importance::clamped(2.0).get() - 1.0).abs() < f32::EPSILON);
        assert!((Sentiment::clamped(f32::NAN).get() + 1.0).abs() < f32::EPSILON);
    }

    proptest! {
        #[test]
        fn clamped_is_always_valid(v in proptest::num::f32::ANY) {
            let c = Severity::clamped(v);
            prop_assert!(Severity::new(c.get()).is_ok());
        }
    }
}
