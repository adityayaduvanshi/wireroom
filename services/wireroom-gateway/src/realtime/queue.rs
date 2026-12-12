//! Bounded, non-blocking per-connection outgoing queue.
//!
//! The hub never waits for a client: `push` is O(1) and, when the queue is full, applies the
//! overflow policy (drop the oldest message and count it, or mark the connection for closing).
//! One slow client therefore cannot delay delivery to any other.

use std::collections::VecDeque;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use tokio::sync::Notify;
use ulid::Ulid;
use wireroom_config::OverflowPolicy;

/// One outgoing message.
#[derive(Debug, Clone)]
pub(crate) enum Out {
    /// An item for one or more of the client's subscriptions.
    Item {
        /// Client subscription ids.
        subs: Vec<Arc<str>>,
        /// Item id (SSE event id).
        id: Ulid,
        /// Item JSON.
        json: Arc<str>,
    },
    /// A complete control frame (already JSON).
    Control(Arc<str>),
}

/// Queue state shared between the hub (producer) and the connection writer (consumer).
#[derive(Debug)]
pub(crate) struct OutQueue {
    items: std::sync::Mutex<VecDeque<Out>>,
    notify: Notify,
    capacity: usize,
    policy: OverflowPolicy,
    dropped: AtomicU64,
    overflowed: AtomicBool,
    closed: AtomicBool,
}

impl OutQueue {
    pub(crate) fn new(capacity: usize, policy: OverflowPolicy) -> Arc<Self> {
        Arc::new(Self {
            items: std::sync::Mutex::new(VecDeque::with_capacity(capacity.min(1024))),
            notify: Notify::new(),
            capacity: capacity.max(1),
            policy,
            dropped: AtomicU64::new(0),
            overflowed: AtomicBool::new(false),
            closed: AtomicBool::new(false),
        })
    }

    /// Enqueues without blocking. Returns `false` if the connection is closed.
    pub(crate) fn push(&self, out: Out) -> bool {
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        {
            let Ok(mut items) = self.items.lock() else {
                return false;
            };
            if items.len() >= self.capacity {
                match self.policy {
                    OverflowPolicy::DropOldest => {
                        items.pop_front();
                        self.dropped.fetch_add(1, Ordering::Relaxed);
                        metrics::counter!("wireroom_realtime_dropped_total").increment(1);
                    }
                    OverflowPolicy::Disconnect => {
                        self.overflowed.store(true, Ordering::Relaxed);
                        self.closed.store(true, Ordering::Relaxed);
                        metrics::counter!("wireroom_realtime_slow_disconnects_total").increment(1);
                        self.notify.notify_one();
                        return false;
                    }
                }
            }
            items.push_back(out);
        }
        self.notify.notify_one();
        true
    }

    /// Waits until something is queued (or the queue is closed).
    pub(crate) async fn ready(&self) {
        loop {
            let notified = self.notify.notified();
            let pending = self.items.lock().map_or(true, |i| !i.is_empty());
            if pending || self.closed.load(Ordering::Relaxed) {
                return;
            }
            notified.await;
        }
    }

    /// Takes everything queued plus the number of messages dropped since the last drain.
    pub(crate) fn drain(&self) -> (Vec<Out>, u64) {
        let items = self
            .items
            .lock()
            .map_or_else(|_| Vec::new(), |mut i| i.drain(..).collect());
        (items, self.dropped.swap(0, Ordering::Relaxed))
    }

    /// Marks the queue closed; producers stop enqueueing.
    pub(crate) fn close(&self) {
        self.closed.store(true, Ordering::Relaxed);
        self.notify.notify_one();
    }

    /// Whether the queue was closed.
    pub(crate) fn is_closed(&self) -> bool {
        self.closed.load(Ordering::Relaxed)
    }

    /// Whether it was closed because the client could not keep up.
    pub(crate) fn overflowed(&self) -> bool {
        self.overflowed.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn control(n: u32) -> Out {
        Out::Control(Arc::from(n.to_string()))
    }

    #[test]
    fn drop_oldest_keeps_newest_and_counts() {
        let q = OutQueue::new(3, OverflowPolicy::DropOldest);
        for n in 0..5 {
            assert!(q.push(control(n)));
        }
        let (items, dropped) = q.drain();
        assert_eq!(dropped, 2);
        let values: Vec<String> = items
            .iter()
            .map(|o| match o {
                Out::Control(s) => s.to_string(),
                Out::Item { .. } => String::new(),
            })
            .collect();
        assert_eq!(values, vec!["2", "3", "4"]);
        assert_eq!(q.drain().1, 0);
    }

    #[test]
    fn disconnect_policy_closes() {
        let q = OutQueue::new(1, OverflowPolicy::Disconnect);
        assert!(q.push(control(0)));
        assert!(!q.push(control(1)));
        assert!(q.is_closed() && q.overflowed());
        assert!(!q.push(control(2)));
    }
}
