//! The [`Source`] trait every adapter implements.

use std::collections::{HashSet, VecDeque};
use std::sync::Arc;

use async_trait::async_trait;
use sha2::{Digest, Sha256};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use wireroom_core::{RawItem, SourceId};

use crate::error::{ErrorKind, SourceError};
use crate::fetch::{Conditional, FetchContext};

/// How a source delivers items.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SourceKind {
    /// Fetched on a schedule.
    Poll,
    /// Long-lived connection pushing items (e.g. WebSocket).
    Stream,
}

/// Channel stream sources push raw items into.
pub type RawItemSink = mpsc::Sender<RawItem>;

/// Recently seen item identities (hashed), newest first, bounded.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SeenSet {
    order: VecDeque<String>,
    set: HashSet<String>,
}

impl SeenSet {
    /// Hashes an identity to a compact 16-hex-char key.
    pub fn key(identity: &str) -> String {
        hex::encode(&Sha256::digest(identity.as_bytes())[..8])
    }

    /// Rebuilds from stored keys (newest first).
    pub fn from_keys(keys: impl IntoIterator<Item = String>) -> Self {
        let mut s = Self::default();
        for k in keys {
            if s.set.insert(k.clone()) {
                s.order.push_back(k);
            }
        }
        s
    }

    /// Whether the identity was seen.
    pub fn contains(&self, identity: &str) -> bool {
        self.set.contains(&Self::key(identity))
    }

    /// Records the identities present in the latest fetch (newest first) ahead of older ones,
    /// keeping at most `capacity` keys.
    pub fn update(&mut self, current: &[String], capacity: usize) {
        let mut order: VecDeque<String> = VecDeque::with_capacity(capacity);
        let mut set = HashSet::with_capacity(capacity);
        let fresh = current.iter().map(|i| Self::key(i));
        for key in fresh.chain(self.order.iter().cloned()) {
            if order.len() >= capacity {
                break;
            }
            if set.insert(key.clone()) {
                order.push_back(key);
            }
        }
        self.order = order;
        self.set = set;
    }

    /// Stored keys, newest first.
    pub fn keys(&self) -> Vec<String> {
        self.order.iter().cloned().collect()
    }

    /// Number of keys.
    pub fn len(&self) -> usize {
        self.order.len()
    }

    /// Whether empty.
    pub fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

/// Per-source state persisted between polls (in `source_state`).
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SourceState {
    /// HTTP validators.
    pub conditional: Conditional,
    /// Recently seen identities.
    pub seen: SeenSet,
    /// Capacity of `seen`.
    pub seen_capacity: usize,
    /// HTTP status of the last fetch.
    pub last_status: Option<u16>,
    /// Latency of the last fetch.
    pub last_latency: std::time::Duration,
}

/// A source adapter.
#[async_trait]
pub trait Source: Send + Sync {
    /// Source id.
    fn id(&self) -> &SourceId;

    /// Poll or stream.
    fn kind(&self) -> SourceKind;

    /// Poll sources: fetches items not seen before, updating `state` (validators, seen set).
    /// The caller persists `state` only after the returned items were published.
    async fn poll(
        &self,
        ctx: &FetchContext,
        state: &mut SourceState,
    ) -> Result<Vec<RawItem>, SourceError>;

    /// Poll sources may suggest the next interval (e.g. faster while their markets trade); the
    /// scheduler clamps it to the source's bounds. `None` keeps the adaptive interval.
    fn interval_hint(
        &self,
        ctx: &FetchContext,
        now: time::OffsetDateTime,
    ) -> Option<std::time::Duration> {
        let _ = (ctx, now);
        None
    }

    /// Stream sources: runs until `cancel` fires, pushing items into `tx`. Poll sources return
    /// an `Unsupported` error.
    async fn stream(
        &self,
        ctx: &FetchContext,
        tx: RawItemSink,
        cancel: CancellationToken,
    ) -> Result<(), SourceError> {
        let _ = (ctx, tx, cancel);
        Err(SourceError::new(
            ErrorKind::Unsupported,
            format!("source {} does not stream", self.id()),
        ))
    }
}

/// Shared handle to a source.
pub type SharedSource = Arc<dyn Source>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn seen_set_keeps_newest_and_bounds() {
        let mut seen = SeenSet::default();
        seen.update(&["a".into(), "b".into()], 3);
        assert!(seen.contains("a") && seen.contains("b"));
        seen.update(&["c".into(), "d".into()], 3);
        assert_eq!(seen.len(), 3);
        assert!(seen.contains("c") && seen.contains("d") && seen.contains("a"));
        assert!(!seen.contains("b"), "oldest key evicted");
        let restored = SeenSet::from_keys(seen.keys());
        assert_eq!(restored, seen);
    }
}
