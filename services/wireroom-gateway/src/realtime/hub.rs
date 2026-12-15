//! The real-time hub of one gateway replica.
//!
//! * Subscribes to exactly the NATS `items.*` subjects its local subscriptions need (re-planned
//!   whenever subscriptions change) — replicas are independent, so any load balancer works.
//! * De-duplicates messages (overlapping subjects, JetStream redeliveries) by `Nats-Msg-Id`.
//! * Matches each item against the [`SubscriptionIndex`] and pushes one frame per connection
//!   into its bounded [`OutQueue`] — never blocking on a client.
//! * Buffers items for subscriptions that are still replaying history (`since`) so the switch
//!   from catch-up to live has neither gaps nor duplicates.
//! * Delivers live quote updates (`quotes.>`, core NATS) to subscriptions that ask for market
//!   types or tickers, coalesced per symbol per connection by the [`OutQueue`].

use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};
use std::net::IpAddr;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use futures::StreamExt;
use tokio::sync::{Notify, mpsc};
use tokio_util::sync::CancellationToken;
use ulid::Ulid;
use wireroom_config::RealtimeConfig;
use wireroom_core::{Item, Quote, Taxonomy};
use wireroom_filter::{QuoteMatcher, SubscriptionIndex, ValidFilter};

use super::queue::{Out, OutQueue};
use super::subjects;

/// Connection id (unique per replica).
pub(crate) type ConnId = u64;
/// Global subscription key inside the index.
type SubKey = u64;

/// Messages remembered for de-duplication.
const DEDUPE_CAPACITY: usize = 50_000;

struct SubMeta {
    conn: ConnId,
    client_id: Arc<str>,
    /// `Some` while the subscription replays history; live items wait here.
    buffer: Option<Vec<(Ulid, Arc<str>)>>,
    /// Ids replayed from history that may still arrive live (an item committed before the
    /// history query can be published by the outbox relay after the switch to live). Each id
    /// is skipped once; the set is dropped after [`REPLAYED_TTL`].
    replayed: Option<(HashSet<Ulid>, Instant)>,
    /// `since` of a catch-up subscription: the client has everything up to this id, so live
    /// items at or below it (published late by the outbox relay) are not sent again.
    floor: Option<Ulid>,
    /// Set when the subscription also receives quote updates.
    quotes: Option<QuoteMatcher>,
}

/// How long replayed ids are remembered for boundary de-duplication (well above outbox lag).
const REPLAYED_TTL: Duration = Duration::from_secs(120);

struct ConnEntry {
    queue: Arc<OutQueue>,
    ip: IpAddr,
    subs: HashMap<Arc<str>, SubKey>,
    channels: HashSet<String>,
}

#[derive(Default)]
struct State {
    index: SubscriptionIndex<SubKey>,
    subs: HashMap<SubKey, SubMeta>,
    conns: HashMap<ConnId, ConnEntry>,
    per_ip: HashMap<IpAddr, u32>,
    /// Subscriptions with a quote matcher.
    quote_subs: HashSet<SubKey>,
}

struct Dedupe {
    seen: HashSet<String>,
    order: VecDeque<String>,
}

impl Dedupe {
    fn first_time(&mut self, id: &str) -> bool {
        if self.seen.contains(id) {
            return false;
        }
        if self.order.len() >= DEDUPE_CAPACITY
            && let Some(old) = self.order.pop_front()
        {
            self.seen.remove(&old);
        }
        self.seen.insert(id.to_owned());
        self.order.push_back(id.to_owned());
        true
    }
}

/// Why a connection or subscription was refused.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Refusal {
    TooManyConnections,
    TooManySubscriptions,
    DuplicateId,
    UnknownConnection,
}

/// One replica's hub.
pub(crate) struct Hub {
    state: Mutex<State>,
    next_id: AtomicU64,
    replan: Notify,
    /// Bumped whenever subscriptions change; the run loop records the value it has applied.
    requested: AtomicU64,
    applied: AtomicU64,
    applied_notify: Notify,
    taxonomy: Arc<Taxonomy>,
    pub(crate) config: RealtimeConfig,
    dedupe: Mutex<Dedupe>,
}

fn update_frame(subs: &[Arc<str>], json: &str) -> String {
    let ids: Vec<&str> = subs.iter().map(AsRef::as_ref).collect();
    format!(
        r#"{{"v":1,"op":"update","sub":{},"data":{json}}}"#,
        serde_json::to_string(&ids).unwrap_or_default()
    )
}

fn item_frame(subs: &[Arc<str>], json: &str) -> String {
    let ids: Vec<&str> = subs.iter().map(AsRef::as_ref).collect();
    format!(
        r#"{{"v":1,"op":"item","sub":{},"data":{json}}}"#,
        serde_json::to_string(&ids).unwrap_or_default()
    )
}

/// Renders a queued item for WebSocket clients.
pub(crate) fn render_ws(out: &Out) -> String {
    match out {
        Out::Item { subs, json, .. } => item_frame(subs, json),
        Out::Update { subs, json, .. } => update_frame(subs, json),
        Out::Control(frame) => frame.to_string(),
    }
}

impl Hub {
    pub(crate) fn new(taxonomy: Arc<Taxonomy>, config: RealtimeConfig) -> Arc<Self> {
        Arc::new(Self {
            state: Mutex::new(State::default()),
            next_id: AtomicU64::new(1),
            replan: Notify::new(),
            requested: AtomicU64::new(0),
            applied: AtomicU64::new(0),
            applied_notify: Notify::new(),
            taxonomy,
            config,
            dedupe: Mutex::new(Dedupe {
                seen: HashSet::new(),
                order: VecDeque::new(),
            }),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    fn gauges(state: &State) {
        metrics::gauge!("wireroom_realtime_connections").set(f64::from(
            u32::try_from(state.conns.len()).unwrap_or(u32::MAX),
        ));
        metrics::gauge!("wireroom_realtime_subscriptions").set(f64::from(
            u32::try_from(state.subs.len()).unwrap_or(u32::MAX),
        ));
    }

    /// Registers a connection (enforcing the per-IP limit) and returns its id and queue.
    pub(crate) fn connect(&self, ip: IpAddr) -> Result<(ConnId, Arc<OutQueue>), Refusal> {
        let mut state = self.state();
        let count = state.per_ip.entry(ip).or_insert(0);
        if *count >= self.config.max_connections_per_ip {
            return Err(Refusal::TooManyConnections);
        }
        *count += 1;
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let queue = OutQueue::with_coalesce(
            self.config.send_queue,
            self.config.overflow,
            self.config.quote_coalesce.get(),
        );
        state.conns.insert(
            id,
            ConnEntry {
                queue: Arc::clone(&queue),
                ip,
                subs: HashMap::new(),
                channels: HashSet::new(),
            },
        );
        Self::gauges(&state);
        Ok((id, queue))
    }

    /// Removes a connection and all its subscriptions.
    pub(crate) fn disconnect(&self, conn: ConnId) {
        let mut state = self.state();
        let Some(entry) = state.conns.remove(&conn) else {
            return;
        };
        entry.queue.close();
        for key in entry.subs.values() {
            state.index.remove(key);
            state.subs.remove(key);
            state.quote_subs.remove(key);
        }
        if let Some(count) = state.per_ip.get_mut(&entry.ip) {
            *count = count.saturating_sub(1);
            if *count == 0 {
                state.per_ip.remove(&entry.ip);
            }
        }
        Self::gauges(&state);
        drop(state);
        self.replan.notify_one();
    }

    /// Adds a filter subscription. With `since`, live items are held until
    /// [`Hub::finish_catchup`] and items at or below `since` are never sent live.
    /// Returns the plan generation that must be applied before history can be replayed safely.
    pub(crate) fn subscribe(
        &self,
        conn: ConnId,
        client_id: &str,
        filter: ValidFilter,
        since: Option<Ulid>,
    ) -> Result<u64, Refusal> {
        let mut state = self.state();
        let max =
            usize::try_from(self.config.max_subscriptions_per_connection).unwrap_or(usize::MAX);
        let key = self.next_id.fetch_add(1, Ordering::Relaxed);
        let client_id: Arc<str> = Arc::from(client_id);
        {
            let entry = state
                .conns
                .get_mut(&conn)
                .ok_or(Refusal::UnknownConnection)?;
            if entry.subs.contains_key(&client_id) {
                return Err(Refusal::DuplicateId);
            }
            if entry.subs.len() + entry.channels.len() >= max {
                return Err(Refusal::TooManySubscriptions);
            }
            entry.subs.insert(Arc::clone(&client_id), key);
        }
        let quotes = filter.quote_matcher();
        if quotes.is_some() {
            state.quote_subs.insert(key);
        }
        state.index.insert(key, filter);
        state.subs.insert(
            key,
            SubMeta {
                conn,
                client_id,
                buffer: since.map(|_| Vec::new()),
                replayed: None,
                floor: since,
                quotes,
            },
        );
        Self::gauges(&state);
        let generation = self.requested.fetch_add(1, Ordering::SeqCst) + 1;
        drop(state);
        self.replan.notify_one();
        Ok(generation)
    }

    /// Waits until the bus subscriptions reflect plan `generation` (or `timeout` passes).
    pub(crate) async fn wait_applied(&self, generation: u64, timeout: Duration) -> bool {
        let deadline = tokio::time::Instant::now() + timeout;
        loop {
            let notified = self.applied_notify.notified();
            if self.applied.load(Ordering::SeqCst) >= generation {
                return true;
            }
            if tokio::time::timeout_at(deadline, notified).await.is_err() {
                return self.applied.load(Ordering::SeqCst) >= generation;
            }
        }
    }

    /// Ends a catch-up: queues buffered live items not already sent (`sent`), then goes live.
    /// Returns how many buffered items were released.
    pub(crate) fn finish_catchup(
        &self,
        conn: ConnId,
        client_id: &str,
        sent: HashSet<Ulid>,
    ) -> usize {
        let mut state = self.state();
        let Some(key) = state
            .conns
            .get(&conn)
            .and_then(|c| c.subs.get(client_id).copied())
        else {
            return 0;
        };
        let queue = state.conns.get(&conn).map(|c| Arc::clone(&c.queue));
        let Some(meta) = state.subs.get_mut(&key) else {
            return 0;
        };
        let buffered = meta.buffer.take().unwrap_or_default();
        let sub: Arc<str> = Arc::clone(&meta.client_id);
        let mut sent = sent;
        let mut released = 0;
        if let Some(queue) = queue {
            for (id, json) in buffered {
                // Each replayed id is expected at most once live; consume it here.
                if !sent.remove(&id) {
                    queue.push(Out::Item {
                        subs: vec![Arc::clone(&sub)],
                        id,
                        json,
                    });
                    released += 1;
                }
            }
        }
        if !sent.is_empty() {
            meta.replayed = Some((sent, Instant::now()));
        }
        released
    }

    /// Removes a subscription or channel by client id; `false` if unknown.
    pub(crate) fn unsubscribe(&self, conn: ConnId, client_id: &str) -> bool {
        let mut state = self.state();
        let Some(entry) = state.conns.get_mut(&conn) else {
            return false;
        };
        if entry.channels.remove(client_id) {
            return true;
        }
        let Some(key) = entry.subs.remove(client_id) else {
            return false;
        };
        state.index.remove(&key);
        state.subs.remove(&key);
        state.quote_subs.remove(&key);
        Self::gauges(&state);
        drop(state);
        self.replan.notify_one();
        true
    }

    /// Delivers one quote update to the matching quote subscriptions. Returns how many
    /// connections it was queued for.
    pub(crate) fn deliver_quote(&self, quote: &Quote, json: &Arc<str>) -> usize {
        let guard = self.state();
        let mut per_conn: HashMap<ConnId, Vec<Arc<str>>> = HashMap::new();
        for key in &guard.quote_subs {
            let Some(meta) = guard.subs.get(key) else {
                continue;
            };
            if meta.quotes.as_ref().is_some_and(|m| m.matches(quote)) {
                per_conn
                    .entry(meta.conn)
                    .or_default()
                    .push(Arc::clone(&meta.client_id));
            }
        }
        let symbol: Arc<str> = Arc::from(quote.market.symbol.as_str());
        for (conn, subs) in &per_conn {
            if let Some(entry) = guard.conns.get(conn) {
                entry.queue.push_update(Out::Update {
                    subs: subs.clone(),
                    symbol: Arc::clone(&symbol),
                    json: Arc::clone(json),
                });
            }
        }
        drop(guard);
        metrics::counter!("wireroom_realtime_quote_updates_total").increment(1);
        per_conn.len()
    }

    /// Subscribes a connection to a named channel (`system`). The client id is the channel name.
    pub(crate) fn join_channel(&self, conn: ConnId, channel: &str) -> Result<(), Refusal> {
        let mut state = self.state();
        let max =
            usize::try_from(self.config.max_subscriptions_per_connection).unwrap_or(usize::MAX);
        let entry = state
            .conns
            .get_mut(&conn)
            .ok_or(Refusal::UnknownConnection)?;
        if entry.channels.contains(channel) {
            return Err(Refusal::DuplicateId);
        }
        if entry.subs.len() + entry.channels.len() >= max {
            return Err(Refusal::TooManySubscriptions);
        }
        entry.channels.insert(channel.to_owned());
        Ok(())
    }

    /// Lists a connection's subscriptions as `(id, kind)` pairs.
    pub(crate) fn list(&self, conn: ConnId) -> Vec<(String, &'static str)> {
        let state = self.state();
        let Some(entry) = state.conns.get(&conn) else {
            return Vec::new();
        };
        let mut out: Vec<(String, &'static str)> = entry
            .subs
            .keys()
            .map(|k| (k.to_string(), "filter"))
            .collect();
        out.extend(entry.channels.iter().map(|c| (c.clone(), "channel")));
        out.sort();
        out
    }

    /// Sends a control frame to every connection on `channel`.
    pub(crate) fn broadcast_channel(&self, channel: &str, frame: &Arc<str>) {
        let state = self.state();
        for entry in state
            .conns
            .values()
            .filter(|c| c.channels.contains(channel))
        {
            entry.queue.push(Out::Control(Arc::clone(frame)));
        }
    }

    /// Delivers one item (JSON as published) to every matching subscription. Returns the
    /// number of connections it was queued for.
    pub(crate) fn deliver(&self, item: &Item, json: &Arc<str>) -> usize {
        let mut guard = self.state();
        let State {
            index, subs, conns, ..
        } = &mut *guard;
        let mut per_conn: HashMap<ConnId, Vec<Arc<str>>> = HashMap::new();
        for key in index.matching(item) {
            let Some(meta) = subs.get_mut(&key) else {
                continue;
            };
            if meta.floor.is_some_and(|floor| item.id <= floor) {
                continue;
            }
            if let Some(buffer) = meta.buffer.as_mut() {
                buffer.push((item.id, Arc::clone(json)));
                continue;
            }
            if let Some((replayed, since)) = meta.replayed.as_mut() {
                let already_sent = replayed.remove(&item.id);
                if replayed.is_empty() || since.elapsed() > REPLAYED_TTL {
                    meta.replayed = None;
                }
                if already_sent {
                    continue;
                }
            }
            per_conn
                .entry(meta.conn)
                .or_default()
                .push(Arc::clone(&meta.client_id));
        }
        for (conn, subs) in &per_conn {
            if let Some(entry) = conns.get(conn) {
                entry.queue.push(Out::Item {
                    subs: subs.clone(),
                    id: item.id,
                    json: Arc::clone(json),
                });
            }
        }
        drop(guard);
        metrics::counter!("wireroom_realtime_items_total").increment(1);
        metrics::counter!("wireroom_realtime_deliveries_total").increment(per_conn.len() as u64);
        per_conn.len()
    }

    /// Handles one bus message: de-duplicate, decode, deliver.
    fn handle(&self, message: &async_nats::Message) {
        let msg_id = message
            .headers
            .as_ref()
            .and_then(|h| h.get(async_nats::header::NATS_MESSAGE_ID))
            .map(|v| v.as_str().to_owned());
        if let Some(id) = &msg_id {
            let fresh = self.dedupe.lock().map_or(true, |mut d| d.first_time(id));
            if !fresh {
                return;
            }
        }
        let Ok(text) = std::str::from_utf8(&message.payload) else {
            return;
        };
        if message
            .subject
            .starts_with(wireroom_bus::subjects::QUOTES_PREFIX)
        {
            match serde_json::from_str::<Quote>(text) {
                Ok(quote) => {
                    self.deliver_quote(&quote, &Arc::from(text));
                }
                Err(e) => {
                    tracing::warn!(subject = %message.subject, error = %e, "undecodable quote on bus");
                }
            }
            return;
        }
        match serde_json::from_str::<Item>(text) {
            Ok(item) => {
                self.deliver(&item, &Arc::from(text));
            }
            Err(e) => {
                tracing::warn!(subject = %message.subject, error = %e, "undecodable item on bus");
            }
        }
    }

    fn planned_subjects(&self) -> BTreeSet<String> {
        let state = self.state();
        let mut plan = subjects::plan(state.index.filters(), &self.taxonomy);
        if !state.quote_subs.is_empty() {
            plan.insert(format!("{}.>", wireroom_bus::subjects::QUOTES_PREFIX));
        }
        plan
    }

    /// Runs the NATS side: keeps subscriptions in sync with the plan and delivers messages.
    pub(crate) async fn run(
        self: Arc<Self>,
        client: async_nats::Client,
        cancel: CancellationToken,
    ) {
        let (tx, mut rx) = mpsc::channel::<async_nats::Message>(10_000);
        let mut active: HashMap<String, CancellationToken> = HashMap::new();
        let mut replan_tick = tokio::time::interval(Duration::from_secs(30));
        loop {
            // Reconcile subscriptions with the current plan.
            let generation = self.requested.load(Ordering::SeqCst);
            let wanted = self.planned_subjects();
            for subject in active
                .keys()
                .filter(|s| !wanted.contains(*s))
                .cloned()
                .collect::<Vec<_>>()
            {
                if let Some(token) = active.remove(&subject) {
                    token.cancel();
                }
            }
            let missing: Vec<String> = wanted
                .iter()
                .filter(|s| !active.contains_key(*s))
                .cloned()
                .collect();
            for subject in &missing {
                match client.subscribe(subject.clone()).await {
                    Ok(mut sub) => {
                        let token = cancel.child_token();
                        let (tx, stop) = (tx.clone(), token.clone());
                        tokio::spawn(async move {
                            loop {
                                tokio::select! {
                                    () = stop.cancelled() => break,
                                    msg = sub.next() => match msg {
                                        Some(m) => {
                                            if tx.try_send(m).is_err() {
                                                metrics::counter!("wireroom_realtime_hub_overflow_total").increment(1);
                                            }
                                        }
                                        None => break,
                                    },
                                }
                            }
                            let _ = sub.unsubscribe().await;
                        });
                        active.insert(subject.clone(), token);
                    }
                    Err(e) => tracing::warn!(%subject, error = %e, "cannot subscribe"),
                }
            }
            metrics::gauge!("wireroom_realtime_bus_subjects")
                .set(f64::from(u32::try_from(active.len()).unwrap_or(u32::MAX)));
            // Make sure the server has processed the SUBs before declaring the plan applied.
            if let Err(e) = client.flush().await {
                tracing::warn!(error = %e, "cannot flush subscriptions");
            }
            self.applied.fetch_max(generation, Ordering::SeqCst);
            self.applied_notify.notify_waiters();

            // Deliver until the plan may have changed.
            loop {
                tokio::select! {
                    () = cancel.cancelled() => return,
                    () = self.replan.notified() => {
                        // Debounce bursts of (un)subscribes.
                        tokio::time::sleep(Duration::from_millis(50)).await;
                        break;
                    }
                    _ = replan_tick.tick() => break,
                    msg = rx.recv() => match msg {
                        Some(m) => self.handle(&m),
                        None => return,
                    },
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use wireroom_filter::{Filter, FilterLimits};

    fn tax() -> Arc<Taxonomy> {
        Arc::new(
            wireroom_config::load_taxonomy(
                &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy"),
            )
            .unwrap(),
        )
    }

    fn item(tax: &Taxonomy, country: &str) -> Item {
        item_n(tax, country, 0)
    }

    /// Items with explicitly ordered ids (ULIDs made in the same millisecond are unordered).
    fn item_n(tax: &Taxonomy, country: &str, n: u128) -> Item {
        let mut item: Item = serde_json::from_value(serde_json::json!({
            "id": Ulid::generate().to_string(),
            "item_type": "news",
            "title": "t",
            "source": { "id": "s", "name": "s", "reliability_tier": 2 },
            "published_at": "2026-12-10T00:00:00Z",
            "ingested_at": "2026-12-10T00:00:00Z",
            "updated_at": "2026-12-10T00:00:00Z",
            "language": "en",
            "importance": 0.5,
            "region": {},
        }))
        .unwrap();
        item.region = tax.region_for_country(country).unwrap();
        if n > 0 {
            item.id = Ulid::from_parts(1_765_000_000_000, n);
        }
        item
    }

    fn items(queue: &OutQueue) -> Vec<Ulid> {
        queue
            .drain()
            .0
            .into_iter()
            .filter_map(|o| match o {
                Out::Item { id, .. } => Some(id),
                Out::Control(_) | Out::Update { .. } => None,
            })
            .collect()
    }

    #[test]
    fn delivers_once_per_connection_and_respects_catch_up_boundary() {
        let tax = tax();
        let hub = Hub::new(Arc::clone(&tax), RealtimeConfig::default());
        let any = |f: Filter| {
            f.validate(
                &tax,
                FilterLimits::default(),
                time::OffsetDateTime::now_utc(),
            )
            .unwrap()
        };
        let (conn, queue) = hub.connect("127.0.0.1".parse().unwrap()).unwrap();
        hub.subscribe(
            conn,
            "gb",
            any(Filter {
                country: vec!["GB".into()],
                ..Filter::default()
            }),
            None,
        )
        .unwrap();
        hub.subscribe(conn, "all", any(Filter::default()), None)
            .unwrap();

        // One frame per connection, naming both subscriptions.
        let gb = item(&tax, "GB");
        assert_eq!(hub.deliver(&gb, &Arc::from("{}")), 1);
        let (out, _) = queue.drain();
        match &out[..] {
            [Out::Item { subs, .. }] => {
                let mut names: Vec<&str> = subs.iter().map(AsRef::as_ref).collect();
                names.sort_unstable();
                assert_eq!(names, vec!["all", "gb"]);
            }
            other => panic!("{other:?}"),
        }

        // Catch-up: live items are buffered, history wins at the boundary, `since` is a floor.
        let old = item_n(&tax, "FR", 1);
        let since = Ulid::from_parts(1_765_000_000_000, 2);
        let (c2, q2) = hub.connect("127.0.0.2".parse().unwrap()).unwrap();
        hub.subscribe(c2, "x", any(Filter::default()), Some(since))
            .unwrap();
        let replayed = item_n(&tax, "FR", 3);
        let live = item_n(&tax, "FR", 4);
        hub.deliver(&old, &Arc::from("{}")); // at/below since: never sent
        // `replayed` is in history; its live copy arrives only after the switch (below).
        hub.deliver(&live, &Arc::from("{}"));
        assert!(items(&q2).is_empty(), "buffered during catch-up");
        let released = hub.finish_catchup(c2, "x", HashSet::from([replayed.id]));
        assert_eq!(released, 1);
        assert_eq!(items(&q2), vec![live.id]);
        // The relay publishing the replayed item late does not duplicate it.
        let late = item_n(&tax, "FR", 5);
        hub.deliver(&replayed, &Arc::from("{}"));
        hub.deliver(&late, &Arc::from("{}"));
        assert_eq!(items(&q2), vec![late.id]);

        hub.disconnect(conn);
        hub.disconnect(c2);
        assert_eq!(hub.deliver(&gb, &Arc::from("{}")), 0);
    }

    #[test]
    fn per_ip_connection_and_subscription_limits() {
        let tax = tax();
        let config = RealtimeConfig {
            max_connections_per_ip: 1,
            max_subscriptions_per_connection: 1,
            ..RealtimeConfig::default()
        };
        let hub = Hub::new(Arc::clone(&tax), config);
        let ip = "10.0.0.1".parse().unwrap();
        let (conn, _q) = hub.connect(ip).unwrap();
        assert_eq!(hub.connect(ip).err(), Some(Refusal::TooManyConnections));
        hub.join_channel(conn, "system").unwrap();
        let f = Filter::default()
            .validate(
                &tax,
                FilterLimits::default(),
                time::OffsetDateTime::now_utc(),
            )
            .unwrap();
        assert_eq!(
            hub.subscribe(conn, "a", f, None).err(),
            Some(Refusal::TooManySubscriptions)
        );
        hub.disconnect(conn);
        assert!(hub.connect(ip).is_ok());
    }

    #[test]
    fn quote_updates_reach_market_subscriptions_only() {
        let tax = tax();
        let hub = Hub::new(Arc::clone(&tax), RealtimeConfig::default());
        let valid = |f: Filter| {
            f.validate(
                &tax,
                FilterLimits::default(),
                time::OffsetDateTime::now_utc(),
            )
            .unwrap()
        };
        let (conn, queue) = hub.connect("127.0.0.1".parse().unwrap()).unwrap();
        hub.subscribe(conn, "news", valid(Filter::default()), None)
            .unwrap();
        hub.subscribe(
            conn,
            "crypto",
            valid(Filter {
                item_type: vec!["crypto".into()],
                ..Filter::default()
            }),
            None,
        )
        .unwrap();
        assert!(
            hub.planned_subjects().contains("quotes.>"),
            "{:?}",
            hub.planned_subjects()
        );
        let quote: Quote = serde_json::from_value(serde_json::json!({
            "kind": "crypto", "symbol": "BTCUSDT", "price": 45000.0,
            "ts": "2026-12-15T10:00:00Z", "source": "binance-spot"
        }))
        .unwrap();
        assert_eq!(hub.deliver_quote(&quote, &Arc::from("{}")), 1);
        let (out, _) = queue.drain();
        match &out[..] {
            [Out::Update { subs, symbol, .. }] => {
                assert_eq!(subs, &vec![Arc::<str>::from("crypto")]);
                assert_eq!(symbol.as_ref(), "BTCUSDT");
                assert!(render_ws(&out[0]).starts_with(r#"{"v":1,"op":"update","sub":["crypto"]"#));
            }
            other => panic!("unexpected {other:?}"),
        }
        hub.unsubscribe(conn, "crypto");
        assert!(!hub.planned_subjects().contains("quotes.>"));
        assert_eq!(hub.deliver_quote(&quote, &Arc::from("{}")), 0);
    }
}
