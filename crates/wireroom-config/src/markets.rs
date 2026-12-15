//! Market calendar file (`config/markets.yaml`).

use std::path::{Path, PathBuf};

use wireroom_core::{ExchangeSpec, MarketCalendar};

/// The calendar file is invalid.
#[derive(Debug, thiserror::Error)]
pub enum MarketsLoadError {
    /// Unreadable.
    #[error("cannot read {path}: {source}")]
    Io {
        /// File.
        path: PathBuf,
        /// Cause.
        source: std::io::Error,
    },
    /// Not a list of exchanges, or an exchange is invalid.
    #[error("{path}: {reason}")]
    Invalid {
        /// File.
        path: PathBuf,
        /// Cause.
        reason: String,
    },
}

/// Loads and validates `path`. A missing file means an empty calendar.
pub fn load_markets(path: &Path) -> Result<MarketCalendar, MarketsLoadError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            return Ok(MarketCalendar::default());
        }
        Err(source) => {
            return Err(MarketsLoadError::Io {
                path: path.to_owned(),
                source,
            });
        }
    };
    let invalid = |reason: String| MarketsLoadError::Invalid {
        path: path.to_owned(),
        reason,
    };
    let specs: Vec<ExchangeSpec> =
        serde_saphyr::from_str(&text).map_err(|e| invalid(e.to_string()))?;
    MarketCalendar::new(specs).map_err(|e| invalid(e.to_string()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repository_calendar_is_valid() {
        let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/markets.yaml");
        let cal = load_markets(&path).unwrap();
        assert!(cal.exchanges().len() >= 10);
        assert!(cal.get("XNYS").unwrap().has_holidays());
        assert!(!cal.get("XJPX").unwrap().has_holidays());
        assert!(cal.get("crypto").is_some());
    }
}
