//! Validated code newtypes.
//!
//! Every identifier that crosses a boundary (config, API, bus) is parsed into one of these types.
//! Construction normalizes (trim, case) and validates syntax; invalid values are rejected with a
//! [`CodeError`]. Whether a syntactically valid code also *exists* (e.g. a real ISO country) is
//! checked against the loaded [`crate::taxonomy::Taxonomy`].

use std::borrow::Borrow;
use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

/// A code failed syntactic validation.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {kind} `{value}`: {reason}")]
pub struct CodeError {
    /// Human-readable name of the code type (e.g. "country code").
    pub kind: &'static str,
    /// The rejected input, as given.
    pub value: String,
    /// Why it was rejected.
    pub reason: &'static str,
}

macro_rules! code_newtype {
    (
        $(#[$meta:meta])*
        $name:ident, $kind:literal, normalize = $normalize:expr, validate = $validate:expr
    ) => {
        $(#[$meta])*
        #[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
        #[serde(try_from = "String", into = "String")]
        #[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
        pub struct $name(String);

        impl $name {
            /// Parses, normalizes and validates a code.
            pub fn parse(value: &str) -> Result<Self, CodeError> {
                let normalize: fn(&str) -> String = $normalize;
                let validate: fn(&str) -> Result<(), &'static str> = $validate;
                let normalized = normalize(value.trim());
                match validate(&normalized) {
                    Ok(()) => Ok(Self(normalized)),
                    Err(reason) => Err(CodeError { kind: $kind, value: value.to_owned(), reason }),
                }
            }

            /// The normalized string form.
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl FromStr for $name {
            type Err = CodeError;
            fn from_str(s: &str) -> Result<Self, Self::Err> {
                Self::parse(s)
            }
        }

        impl TryFrom<String> for $name {
            type Error = CodeError;
            fn try_from(value: String) -> Result<Self, Self::Error> {
                Self::parse(&value)
            }
        }

        impl TryFrom<&str> for $name {
            type Error = CodeError;
            fn try_from(value: &str) -> Result<Self, Self::Error> {
                Self::parse(value)
            }
        }

        impl From<$name> for String {
            fn from(value: $name) -> Self {
                value.0
            }
        }

        impl fmt::Display for $name {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        impl AsRef<str> for $name {
            fn as_ref(&self) -> &str {
                &self.0
            }
        }

        impl Borrow<str> for $name {
            fn borrow(&self) -> &str {
                &self.0
            }
        }
    };
}

fn upper(s: &str) -> String {
    s.to_ascii_uppercase()
}

fn lower(s: &str) -> String {
    s.to_ascii_lowercase()
}

fn exact_alpha(s: &str, len: usize, uppercase: bool) -> Result<(), &'static str> {
    if s.len() != len {
        return Err("wrong length");
    }
    let ok = s.bytes().all(|b| {
        if uppercase {
            b.is_ascii_uppercase()
        } else {
            b.is_ascii_lowercase()
        }
    });
    if ok {
        Ok(())
    } else {
        Err("must contain only ASCII letters")
    }
}

/// Validates a kebab-case slug: `[a-z0-9]+(-[a-z0-9]+)*`, at most `max` bytes.
fn slug(s: &str, max: usize) -> Result<(), &'static str> {
    if s.is_empty() {
        return Err("must not be empty");
    }
    if s.len() > max {
        return Err("too long");
    }
    if !s
        .bytes()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err("must contain only a-z, 0-9 and '-'");
    }
    if s.starts_with('-') || s.ends_with('-') || s.contains("--") {
        return Err("'-' must separate non-empty words");
    }
    Ok(())
}

code_newtype!(
    /// ISO 3166-1 alpha-2 country code (e.g. `GB`). Also accepts user-assigned `XK` (Kosovo).
    CountryCode,
    "country code",
    normalize = upper,
    validate = |s| exact_alpha(s, 2, true)
);

code_newtype!(
    /// ISO 3166-2 subdivision code (e.g. `US-CA`, `GB-ENG`, `IN-MH`).
    SubdivisionCode,
    "subdivision code",
    normalize = upper,
    validate = |s| {
        let (country, sub) = s.split_once('-').ok_or("must look like CC-XXX")?;
        exact_alpha(country, 2, true)?;
        if sub.is_empty() || sub.len() > 3 {
            return Err("subdivision part must be 1-3 characters");
        }
        if sub
            .bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            Ok(())
        } else {
            Err("subdivision part must be A-Z or 0-9")
        }
    }
);

impl SubdivisionCode {
    /// The country part of the subdivision code.
    pub fn country(&self) -> Result<CountryCode, CodeError> {
        CountryCode::parse(self.0.get(..2).unwrap_or_default())
    }
}

code_newtype!(
    /// ISO 639-1 two-letter language code (e.g. `en`).
    LanguageCode,
    "language code",
    normalize = lower,
    validate = |s| exact_alpha(s, 2, false)
);

code_newtype!(
    /// ISO 4217 currency code (e.g. `USD`).
    CurrencyCode,
    "currency code",
    normalize = upper,
    validate = |s| exact_alpha(s, 3, true)
);

code_newtype!(
    /// Continent identifier, a slug (e.g. `europe`). Values come from the M49 taxonomy.
    ContinentId,
    "continent id",
    normalize = lower,
    validate = |s| slug(s, 32)
);

code_newtype!(
    /// Subregion identifier, a slug (e.g. `western-europe`). UN M49 sub-regions and intermediate regions.
    SubregionId,
    "subregion id",
    normalize = lower,
    validate = |s| slug(s, 64)
);

code_newtype!(
    /// Category identifier, a slug (e.g. `politics`). Maps to an IPTC Media Topic or a custom category.
    CategoryId,
    "category id",
    normalize = lower,
    validate = |s| slug(s, 64)
);

code_newtype!(
    /// Source identifier (e.g. `bbc-world`, `gnews.in.technology`).
    SourceId,
    "source id",
    normalize = lower,
    validate = |s| {
        if s.is_empty() || s.len() > 128 {
            return Err("must be 1-128 characters");
        }
        let mut bytes = s.bytes();
        let first_ok = bytes
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit());
        if !first_ok {
            return Err("must start with a-z or 0-9");
        }
        if bytes.all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_' | b'.')
        }) {
            Ok(())
        } else {
            Err("must contain only a-z, 0-9, '-', '_' and '.'")
        }
    }
);

code_newtype!(
    /// Political/economic bloc identifier (e.g. `EU`, `G20`, `ASEAN`).
    BlocId,
    "bloc id",
    normalize = upper,
    validate = |s| {
        if s.is_empty() || s.len() > 16 {
            return Err("must be 1-16 characters");
        }
        if s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
        {
            Ok(())
        } else {
            Err("must contain only A-Z and 0-9")
        }
    }
);

code_newtype!(
    /// Market symbol / ticker (e.g. `AAPL`, `VOD.L`, `^GSPC`, `EURUSD=X`, `BTC-USD`).
    Symbol,
    "symbol",
    normalize = upper,
    validate = |s| {
        if s.is_empty() || s.len() > 32 {
            return Err("must be 1-32 characters");
        }
        if s.bytes()
            .all(|b| b.is_ascii_uppercase() || b.is_ascii_digit() || b"._-=^:/".contains(&b))
        {
            Ok(())
        } else {
            Err("must contain only A-Z, 0-9 and . _ - = ^ : /")
        }
    }
);

code_newtype!(
    /// IPTC Media Topic qcode (e.g. `medtop:11000000`).
    IptcCode,
    "IPTC media topic code",
    normalize = lower,
    validate = |s| {
        let digits = s
            .strip_prefix("medtop:")
            .ok_or("must start with 'medtop:'")?;
        if digits.len() == 8 && digits.bytes().all(|b| b.is_ascii_digit()) {
            Ok(())
        } else {
            Err("must be 'medtop:' followed by 8 digits")
        }
    }
);

code_newtype!(
    /// UN M49 numeric area code, three digits (e.g. `150` for Europe).
    M49Code,
    "M49 code",
    normalize = |s| s.to_owned(),
    validate = |s| {
        if s.len() == 3 && s.bytes().all(|b| b.is_ascii_digit()) {
            Ok(())
        } else {
            Err("must be exactly 3 digits")
        }
    }
);

code_newtype!(
    /// Free-form tag, normalized to lowercase with collapsed whitespace (max 64 characters).
    Tag,
    "tag",
    normalize = |s| s
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase(),
    validate = |s| {
        if s.is_empty() {
            return Err("must not be empty");
        }
        if s.chars().count() > 64 {
            return Err("must be at most 64 characters");
        }
        if s.chars().any(char::is_control) {
            return Err("must not contain control characters");
        }
        Ok(())
    }
);

/// GeoNames feature id.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(transparent)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct GeonameId(pub u32);

#[cfg(test)]
mod tests {
    use super::*;
    use proptest::prelude::*;

    #[test]
    fn country_normalizes_case_and_whitespace() {
        assert_eq!(CountryCode::parse(" gb ").unwrap().as_str(), "GB");
        assert!(CountryCode::parse("GBR").is_err());
        assert!(CountryCode::parse("G1").is_err());
        assert!(CountryCode::parse("").is_err());
    }

    #[test]
    fn subdivision_codes() {
        let code = SubdivisionCode::parse("us-ca").unwrap();
        assert_eq!(code.as_str(), "US-CA");
        assert_eq!(code.country().unwrap().as_str(), "US");
        assert!(SubdivisionCode::parse("GB-ENG").is_ok());
        assert!(SubdivisionCode::parse("FR-75").is_ok());
        assert!(SubdivisionCode::parse("US").is_err());
        assert!(SubdivisionCode::parse("US-ABCD").is_err());
        assert!(SubdivisionCode::parse("US-").is_err());
    }

    #[test]
    fn language_and_currency() {
        assert_eq!(LanguageCode::parse("EN").unwrap().as_str(), "en");
        assert!(LanguageCode::parse("eng").is_err());
        assert_eq!(CurrencyCode::parse("usd").unwrap().as_str(), "USD");
        assert!(CurrencyCode::parse("US").is_err());
    }

    #[test]
    fn slugs() {
        assert!(CategoryId::parse("science-technology").is_ok());
        assert_eq!(CategoryId::parse("Politics").unwrap().as_str(), "politics");
        for bad in ["", "-a", "a-", "a--b", "a b", "a_b", "é"] {
            assert!(
                CategoryId::parse(bad).is_err(),
                "{bad:?} should be rejected"
            );
        }
    }

    #[test]
    fn source_ids() {
        assert!(SourceId::parse("bbc-world").is_ok());
        assert!(SourceId::parse("gnews.in.technology").is_ok());
        assert!(SourceId::parse(".hidden").is_err());
        assert!(SourceId::parse("a/b").is_err());
    }

    #[test]
    fn symbols_and_misc() {
        for ok in ["AAPL", "vod.l", "^GSPC", "EURUSD=X", "BTC-USD", "BTCUSDT"] {
            assert!(Symbol::parse(ok).is_ok(), "{ok}");
        }
        assert!(Symbol::parse("AA PL").is_err());
        assert!(IptcCode::parse("medtop:11000000").is_ok());
        assert!(IptcCode::parse("11000000").is_err());
        assert!(M49Code::parse("150").is_ok());
        assert!(M49Code::parse("15").is_err());
        assert_eq!(BlocId::parse("eu").unwrap().as_str(), "EU");
    }

    #[test]
    fn tags_normalize() {
        assert_eq!(
            Tag::parse("  Climate   Change ").unwrap().as_str(),
            "climate change"
        );
        assert!(Tag::parse("   ").is_err());
        assert!(Tag::parse(&"x".repeat(65)).is_err());
    }

    #[test]
    fn serde_round_trip_and_rejection() {
        let c: CountryCode = serde_json::from_str("\"in\"").unwrap();
        assert_eq!(serde_json::to_string(&c).unwrap(), "\"IN\"");
        assert!(serde_json::from_str::<CountryCode>("\"IND\"").is_err());
    }

    proptest! {
        #[test]
        fn country_parse_is_idempotent(s in "[a-zA-Z]{2}") {
            let parsed = CountryCode::parse(&s).unwrap();
            prop_assert_eq!(CountryCode::parse(parsed.as_str()).unwrap(), parsed);
        }

        #[test]
        fn slug_never_panics_and_valid_slugs_round_trip(s in "\\PC{0,80}") {
            if let Ok(id) = CategoryId::parse(&s) {
                prop_assert_eq!(CategoryId::parse(id.as_str()).unwrap(), id);
            }
        }

        #[test]
        fn generated_slugs_are_accepted(words in proptest::collection::vec("[a-z0-9]{1,8}", 1..5)) {
            let s = words.join("-");
            prop_assume!(s.len() <= 64);
            prop_assert!(CategoryId::parse(&s).is_ok());
        }
    }
}
