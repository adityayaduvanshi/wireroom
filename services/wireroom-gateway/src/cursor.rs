//! Opaque, signed pagination cursors.
//!
//! A cursor is `base64url(json) "." base64url(hmac_sha256(secret, json)[..16])`. It records the
//! sort, the position (keyset or offset) and a hash of the filter it belongs to, so a cursor
//! cannot be forged, tampered with, or reused with a different filter.

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use hmac::{Hmac, KeyInit, Mac};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// Cursor position.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "k", rename_all = "snake_case")]
pub(crate) enum Position {
    /// Database keyset: last row's values.
    Keyset {
        /// `published_at` in Unix nanoseconds.
        p: i64,
        /// importance.
        i: f32,
        /// id.
        id: String,
    },
    /// Search engine offset.
    Offset {
        /// Hits already returned.
        o: usize,
    },
}

/// Cursor content.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct Cursor {
    /// Sort the cursor was produced for.
    pub(crate) s: String,
    /// Filter hash (hex, 16 chars).
    pub(crate) f: String,
    /// Position.
    pub(crate) pos: Position,
}

/// A cursor was rejected.
#[derive(Debug, thiserror::Error)]
pub(crate) enum CursorError {
    #[error("malformed cursor")]
    Malformed,
    #[error("cursor signature is invalid")]
    BadSignature,
    #[error("cursor belongs to a different filter or sort")]
    Mismatch,
}

/// Signs and verifies cursors.
#[derive(Clone)]
pub(crate) struct CursorCodec {
    mac: Hmac<Sha256>,
}

/// Short stable hash of a filter (+ sort) used to bind cursors to queries.
pub(crate) fn filter_hash(filter_json: &str, sort: &str) -> String {
    let digest = Sha256::digest(format!("{sort}|{filter_json}").as_bytes());
    hex::encode(&digest[..8])
}

impl CursorCodec {
    /// Creates a codec; fails only if the HMAC implementation rejects the key.
    pub(crate) fn new(secret: &str) -> Result<Self, String> {
        <Hmac<Sha256> as KeyInit>::new_from_slice(secret.as_bytes())
            .map(|mac| Self { mac })
            .map_err(|e| e.to_string())
    }

    fn mac(&self, data: &[u8]) -> Vec<u8> {
        let mut mac = self.mac.clone();
        mac.update(data);
        mac.finalize().into_bytes()[..16].to_vec()
    }

    pub(crate) fn encode(&self, cursor: &Cursor) -> String {
        let json = serde_json::to_vec(cursor).unwrap_or_default();
        format!(
            "{}.{}",
            URL_SAFE_NO_PAD.encode(&json),
            URL_SAFE_NO_PAD.encode(self.mac(&json))
        )
    }

    /// Decodes and verifies; `expected_sort`/`expected_hash` must match.
    pub(crate) fn decode(
        &self,
        token: &str,
        expected_sort: &str,
        expected_hash: &str,
    ) -> Result<Cursor, CursorError> {
        let (payload, sig) = token.split_once('.').ok_or(CursorError::Malformed)?;
        let json = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| CursorError::Malformed)?;
        let sig = URL_SAFE_NO_PAD
            .decode(sig)
            .map_err(|_| CursorError::Malformed)?;
        let expected = self.mac(&json);
        // Constant-time comparison.
        if sig.len() != expected.len()
            || sig
                .iter()
                .zip(&expected)
                .fold(0u8, |acc, (a, b)| acc | (a ^ b))
                != 0
        {
            return Err(CursorError::BadSignature);
        }
        let cursor: Cursor = serde_json::from_slice(&json).map_err(|_| CursorError::Malformed)?;
        if cursor.s != expected_sort || cursor.f != expected_hash {
            return Err(CursorError::Mismatch);
        }
        Ok(cursor)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cursor() -> Cursor {
        Cursor {
            s: "-published_at".into(),
            f: filter_hash("{}", "-published_at"),
            pos: Position::Offset { o: 20 },
        }
    }

    #[test]
    fn round_trip_and_tamper_detection() {
        let codec = CursorCodec::new("0123456789abcdef").unwrap();
        let token = codec.encode(&cursor());
        let c = cursor();
        assert_eq!(codec.decode(&token, &c.s, &c.f).unwrap(), c);

        let other = CursorCodec::new("another-secret-value").unwrap();
        assert!(matches!(
            other.decode(&token, &c.s, &c.f),
            Err(CursorError::BadSignature)
        ));
        assert!(matches!(
            codec.decode(&token, "-importance", &c.f),
            Err(CursorError::Mismatch)
        ));
        assert!(matches!(
            codec.decode("garbage", &c.s, &c.f),
            Err(CursorError::Malformed)
        ));
        let (payload, sig) = token.split_once('.').unwrap();
        let forged = format!("{}x.{sig}", &payload[..payload.len() - 1]);
        assert!(codec.decode(&forged, &c.s, &c.f).is_err());
    }

    #[test]
    fn keyset_positions_round_trip() {
        let codec = CursorCodec::new("0123456789abcdef").unwrap();
        let c = Cursor {
            s: "-importance".into(),
            f: "abc".into(),
            pos: Position::Keyset {
                p: 1_796_895_000_123_456_789,
                i: 0.7,
                id: "01JF0000000000000000000000".into(),
            },
        };
        assert_eq!(codec.decode(&codec.encode(&c), &c.s, &c.f).unwrap(), c);
    }
}
