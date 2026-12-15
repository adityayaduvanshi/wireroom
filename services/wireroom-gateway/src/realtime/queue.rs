//! Bounded, non-blocking per-connection outgoing queue.
//!
//! The hub never waits for a client: `push` is O(1) and, when the queue is full, applies the
//! overflow policy (drop the oldest message and count it, or mark the connection for closing).
//! One slow client therefore cannot delay delivery to any other.
//!
//! Quote updates are coalesced instead: at most one per symbol per `coalesce` interval, the
//! latest replacing any still waiting, so a busy symbol can neither flood a client nor push
//! items out of its queue.

use std::collections::{HashMap, VecDeque};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::time::{Duration, Instant};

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
    /// A quote update for one or more of the client's subscriptions.
    Update {
        /// Client subscription ids.
        subs: Vec<Arc<str>>,
        /// Symbol (coalescing key).
        symbol: Arc<str>,
        /// Quote JSON.
        json: Arc<str>,
    },
}

#[derive(Debug, Default)]
struct Coalesced {
    /// Latest waiting update per symbol, in first-arrival order.
    pending: HashMap<Arc<str>, Out>,
    order: VecDeque<Arc<str>>,
    /// When each symbol was last handed to the writer.
    sent: HashMap<Arc<str>, Instant>,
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
    coalesce: Duration,
    updates: std::sync::Mutex<Coalesced>,
}

impl OutQueue {
    #[cfg(test)]
    pub(crate) fn new(capacity: usize, policy: OverflowPolicy) -> Arc<Self> {
        Self::with_coalesce(capacity, policy, Duration::from_millis(250))
    }

    /// A queue whose quote updates are coalesced per symbol over `coalesce`.
    pub(crate) fn with_coalesce(
        capacity: usize,
        policy: OverflowPolicy,
        coalesce: Duration,
    ) -> Arc<Self> {
        Arc::new(Self {
            items: std::sync::Mutex::new(VecDeque::with_capacity(capacity.min(1024))),
            notify: Notify::new(),
            capacity: capacity.max(1),
            policy,
            dropped: AtomicU64::new(0),
            overflowed: AtomicBool::new(false),
            closed: AtomicBool::new(false),
            coalesce,
            updates: std::sync::Mutex::new(Coalesced::default()),
        })
    }

    /// Queues a quote update, replacing a waiting one for the same symbol.
    pub(crate) fn push_update(&self, out: Out) -> bool {
        let Out::Update { symbol, .. } = &out else {
            return self.push(out);
        };
        if self.closed.load(Ordering::Relaxed) {
            return false;
        }
        if let Ok(mut u) = self.updates.lock() {
            let symbol = Arc::clone(symbol);
            if u.pending.insert(Arc::clone(&symbol), out).is_some() {
                metrics::counter!("wireroom_realtime_quotes_coalesced_total").increment(1);
            } else {
                u.order.push_back(symbol);
            }
        }
        self.notify.notify_one();
        true
    }

    /// Takes the updates whose symbol is due; returns when the next waiting one becomes due.
    fn due_updates(&self, now: Instant) -> (Vec<Out>, Option<Instant>) {
        let Ok(mut u) = self.updates.lock() else {
            return (Vec::new(), None);
        };
        let mut due = Vec::new();
        let mut next: Option<Instant> = None;
        let Coalesced {
            pending,
            order,
            sent,
        } = &mut *u;
        order.retain(|symbol| {
            let ready_at = sent.get(symbol).map_or(now, |t| *t + self.coalesce);
            if ready_at <= now {
                if let Some(out) = pending.remove(symbol) {
                    due.push(out);
                }
                sent.insert(Arc::clone(symbol), now);
                false
            } else {
                next = Some(next.map_or(ready_at, |n| n.min(ready_at)));
                true
            }
        });
        // Forget symbols idle for a while so the map stays small.
        if sent.len() > 4096 {
            sent.retain(|_, t| now.duration_since(*t) < self.coalesce * 4);
        }
        (due, next)
    }

    fn next_update_due(&self) -> Option<Instant> {
        let u = self.updates.lock().ok()?;
        u.order
            .iter()
            .map(|s| {
                u.sent
                    .get(s)
                    .map_or_else(Instant::now, |t| *t + self.coalesce)
            })
            .min()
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

    /// Waits until something can be sent (or the queue is closed).
    pub(crate) async fn ready(&self) {
        loop {
            let notified = self.notify.notified();
            let pending = self.items.lock().map_or(true, |i| !i.is_empty());
            if pending || self.closed.load(Ordering::Relaxed) {
                return;
            }
            match self.next_update_due() {
                Some(at) if at <= Instant::now() => return,
                Some(at) => {
                    tokio::select! {
                        () = notified => {}
                        () = tokio::time::sleep_until(tokio::time::Instant::from_std(at)) => return,
                    }
                }
                None => notified.await,
            }
        }
    }

    /// Takes everything queued plus the number of messages dropped since the last drain.
    pub(crate) fn drain(&self) -> (Vec<Out>, u64) {
        let mut items: Vec<Out> = self
            .items
            .lock()
            .map_or_else(|_| Vec::new(), |mut i| i.drain(..).collect());
        items.extend(self.due_updates(Instant::now()).0);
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
                Out::Item { .. } | Out::Update { .. } => String::new(),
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

    fn update(symbol: &str, n: u32) -> Out {
        Out::Update {
            subs: vec![Arc::from("q")],
            symbol: Arc::from(symbol),
            json: Arc::from(n.to_string()),
        }
    }

    fn json(out: &Out) -> String {
        match out {
            Out::Update { json, .. } | Out::Item { json, .. } | Out::Control(json) => {
                json.to_string()
            }
        }
    }

    #[tokio::test]
    async fn quote_updates_are_coalesced_per_symbol() {
        let q = OutQueue::with_coalesce(10, OverflowPolicy::DropOldest, Duration::from_millis(200));
        q.push_update(update("BTC", 1));
        q.push_update(update("ETH", 1));
        let (out, _) = q.drain();
        assert_eq!(out.len(), 2, "first update per symbol goes out at once");
        for n in 2..=50 {
            q.push_update(update("BTC", n));
        }
        let (out, _) = q.drain();
        assert!(out.is_empty(), "inside the interval nothing more is sent");
        let started = Instant::now();
        q.ready().await;
        assert!(started.elapsed() >= Duration::from_millis(150));
        let (out, _) = q.drain();
        assert_eq!(
            out.iter().map(json).collect::<Vec<_>>(),
            vec!["50"],
            "latest wins"
        );
    }
}
