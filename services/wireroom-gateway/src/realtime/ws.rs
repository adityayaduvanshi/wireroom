//! `GET /v1/ws`: the WebSocket protocol (v1).
//!
//! Client → server: `subscribe`, `unsubscribe`, `list`, `ping`. Server → client: `hello`,
//! `subscribed`, `unsubscribed`, `subscriptions`, `item`, `caught_up`, `lag`, `error`, `pong`,
//! `system`, `reconnect`. Every frame is a JSON text message with `"v": 1`.

use std::sync::Arc;
use std::time::{Duration, Instant};

use axum::extract::State;
use axum::extract::ws::{CloseFrame, Message, WebSocket, WebSocketUpgrade};
use axum::response::{IntoResponse, Response};
use futures::{SinkExt, StreamExt};
use serde::Deserialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use wireroom_filter::Filter;

use super::Realtime;
use super::hub::{ConnId, Refusal, render_ws};
use super::queue::OutQueue;
use crate::identity::ClientIdentity;
use crate::problem::Problem;

/// Close code for "service restart" (RFC 6455 registry).
const CLOSE_RESTART: u16 = 1012;
/// Close code for "message too big" / overload.
const CLOSE_OVERLOAD: u16 = 1013;

/// Channels clients can join besides item filters.
pub(crate) const CHANNELS: &[&str] = &["system"];
/// Channels that arrive in later milestones (refused with a clear message until then).
const FUTURE_CHANNELS: &[(&str, &str)] = &[("briefs", "M5b"), ("signals", "M5b")];

#[derive(Debug, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
enum ClientMsg {
    Subscribe {
        id: String,
        #[serde(default)]
        filter: Option<Box<Filter>>,
        #[serde(default)]
        channel: Option<String>,
        #[serde(default)]
        key: Option<String>,
        #[serde(default)]
        translate_to: Option<String>,
        #[serde(default)]
        since: Option<String>,
        #[serde(default)]
        v: Option<u8>,
    },
    Unsubscribe {
        id: String,
        #[serde(default)]
        v: Option<u8>,
    },
    List {
        #[serde(default)]
        v: Option<u8>,
    },
    Ping {
        #[serde(default)]
        ts: Option<Value>,
        #[serde(default)]
        v: Option<u8>,
    },
}

fn frame(value: &Value) -> Arc<str> {
    Arc::from(value.to_string())
}

fn error_frame(id: Option<&str>, problem: &Problem) -> Arc<str> {
    let body = problem.body_json();
    frame(&json!({ "v": 1, "op": "error", "id": id, "problem": body }))
}

/// Live items over WebSocket (protocol v1, JSON text frames).
///
/// Client messages: `subscribe` (with a `filter` or a `channel`, optional `since` for catch-up),
/// `unsubscribe`, `list`, `ping`. Server messages: `hello`, `subscribed`, `item`, `caught_up`,
/// `lag`, `system`, `error` (problem+json), `pong`, `reconnect`. See `docs/api.md`.
#[utoipa::path(
    get, path = "/v1/ws", tag = "realtime",
    params(("client" = Option<String>, Query, description = "Free-form client label for logs and metrics")),
    responses(
        (status = 101, description = "Switching Protocols: the WebSocket session starts"),
        (status = 400, description = "Not a WebSocket upgrade request"),
        (status = 429, description = "Too many concurrent connections from this client", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
// The per-IP connection limit is enforced before upgrading.
pub(crate) async fn handler(
    State(rt): State<Arc<Realtime>>,
    client: ClientIdentity,
    upgrade: WebSocketUpgrade,
) -> Response {
    let Ok((conn, queue)) = rt.hub.connect(client.ip) else {
        return Problem::rate_limited(10)
            .detail(format!(
                "at most {} concurrent connections per client",
                rt.hub.config.max_connections_per_ip
            ))
            .into_response();
    };
    let max = rt.hub.config.max_message_bytes;
    upgrade
        .max_message_size(max)
        .max_frame_size(max)
        .on_upgrade(move |socket| async move {
            run(Arc::clone(&rt), socket, conn, Arc::clone(&queue)).await;
            rt.hub.disconnect(conn);
        })
}

/// Token bucket for client messages.
struct Bucket {
    tokens: f64,
    rate: f64,
    last: Instant,
}

impl Bucket {
    fn new(rate: u32) -> Self {
        let rate = f64::from(rate);
        Self {
            tokens: rate,
            rate,
            last: Instant::now(),
        }
    }

    fn take(&mut self) -> bool {
        let now = Instant::now();
        self.tokens =
            (self.tokens + now.duration_since(self.last).as_secs_f64() * self.rate).min(self.rate);
        self.last = now;
        if self.tokens >= 1.0 {
            self.tokens -= 1.0;
            true
        } else {
            false
        }
    }
}

#[allow(clippy::too_many_lines)] // reader + writer of one connection
async fn run(rt: Arc<Realtime>, socket: WebSocket, conn: ConnId, queue: Arc<OutQueue>) {
    let (mut sink, mut stream) = socket.split();
    let cfg = rt.hub.config.clone();
    queue.push(super::queue::Out::Control(frame(&json!({
        "v": 1,
        "op": "hello",
        "connection": conn.to_string(),
        "limits": {
            "max_subscriptions": cfg.max_subscriptions_per_connection,
            "max_message_bytes": cfg.max_message_bytes,
            "messages_per_second": cfg.client_messages_per_second,
            "catchup_limit": cfg.catchup_limit,
        },
        "channels": CHANNELS,
    }))));

    // Writer: drains the queue, sends pings, closes on shutdown or overflow.
    let writer_queue = Arc::clone(&queue);
    let shutdown = rt.shutdown.clone();
    let ping_every = cfg.ping_interval.get();
    let writer = tokio::spawn(async move {
        let mut ping = tokio::time::interval(ping_every);
        ping.tick().await;
        loop {
            tokio::select! {
                biased;
                () = shutdown.cancelled() => {
                    let after_ms = 1000 + u64::from(rand_jitter()) % 4000;
                    let _ = sink.send(Message::Text(json!({ "v": 1, "op": "reconnect", "after_ms": after_ms }).to_string().into())).await;
                    let _ = sink.send(Message::Close(Some(CloseFrame { code: CLOSE_RESTART, reason: "server restarting".into() }))).await;
                    return;
                }
                _ = ping.tick() => {
                    if sink.send(Message::Ping(Vec::new().into())).await.is_err() {
                        return;
                    }
                }
                () = writer_queue.ready() => {
                    let (items, dropped) = writer_queue.drain();
                    if dropped > 0 {
                        let lag = json!({ "v": 1, "op": "lag", "dropped": dropped }).to_string();
                        if sink.send(Message::Text(lag.into())).await.is_err() {
                            return;
                        }
                    }
                    for out in &items {
                        if sink.send(Message::Text(render_ws(out).into())).await.is_err() {
                            return;
                        }
                    }
                    metrics::counter!("wireroom_realtime_frames_sent_total").increment(items.len() as u64);
                    if writer_queue.is_closed() {
                        let (code, reason) = if writer_queue.overflowed() {
                            (CLOSE_OVERLOAD, "client too slow")
                        } else {
                            (1000, "closing")
                        };
                        let _ = sink.send(Message::Close(Some(CloseFrame { code, reason: reason.into() }))).await;
                        return;
                    }
                }
            }
        }
    });

    let idle = cfg.idle_timeout.get();
    let mut bucket = Bucket::new(cfg.client_messages_per_second);
    let mut strikes = 0u32;
    loop {
        let next = tokio::select! {
            () = rt.shutdown.cancelled() => break,
            next = tokio::time::timeout(idle, stream.next()) => next,
        };
        let message = match next {
            Err(_) => {
                tracing::debug!(conn, "idle timeout");
                break;
            }
            Ok(None | Some(Err(_))) => break,
            Ok(Some(Ok(m))) => m,
        };
        let text = match message {
            Message::Text(t) => t,
            Message::Binary(_) => {
                queue.push(super::queue::Out::Control(error_frame(
                    None,
                    &Problem::bad_request("binary frames are not supported"),
                )));
                continue;
            }
            Message::Close(_) => break,
            Message::Ping(_) | Message::Pong(_) => continue,
        };
        if !bucket.take() {
            strikes += 1;
            queue.push(super::queue::Out::Control(error_frame(
                None,
                &Problem::rate_limited(1).detail(format!(
                    "at most {} messages per second",
                    cfg.client_messages_per_second
                )),
            )));
            if strikes > 20 {
                // Persistent flooding: policy violation.
                queue.push(super::queue::Out::Control(error_frame(
                    None,
                    &Problem::bad_request("message rate limit exceeded repeatedly; closing"),
                )));
                queue.close();
                break;
            }
            continue;
        }
        handle(&rt, conn, &queue, text.as_str()).await;
    }
    // On shutdown the writer sends `reconnect` + close itself; otherwise stop it.
    if !rt.shutdown.is_cancelled() {
        queue.close();
    }
    let _ = tokio::time::timeout(Duration::from_secs(2), writer).await;
}

fn rand_jitter() -> u32 {
    let nanos = OffsetDateTime::now_utc().nanosecond();
    nanos.wrapping_mul(2_654_435_761)
}

fn refusal_problem(r: &Refusal, max: u32) -> Problem {
    match r {
        Refusal::TooManySubscriptions => {
            Problem::bad_request(format!("at most {max} subscriptions per connection"))
        }
        Refusal::DuplicateId => Problem::bad_request("a subscription with this id already exists"),
        Refusal::TooManyConnections | Refusal::UnknownConnection => {
            Problem::bad_request("connection is closing")
        }
    }
}

#[allow(clippy::too_many_lines)] // one arm per operation
async fn handle(rt: &Arc<Realtime>, conn: ConnId, queue: &Arc<OutQueue>, text: &str) {
    let send = |f: Arc<str>| {
        queue.push(super::queue::Out::Control(f));
    };
    let msg: ClientMsg = match serde_json::from_str(text) {
        Ok(m) => m,
        Err(e) => {
            send(error_frame(
                None,
                &Problem::bad_request(format!("invalid message: {e}")),
            ));
            return;
        }
    };
    let version_ok = |v: Option<u8>| v.is_none_or(|v| v == 1);
    match msg {
        ClientMsg::Ping { ts, v } if version_ok(v) => {
            send(frame(&json!({ "v": 1, "op": "pong", "ts": ts })));
        }
        ClientMsg::List { v } if version_ok(v) => {
            let subs: Vec<Value> = rt
                .hub
                .list(conn)
                .into_iter()
                .map(|(id, kind)| json!({ "id": id, "kind": kind }))
                .collect();
            send(frame(
                &json!({ "v": 1, "op": "subscriptions", "items": subs }),
            ));
        }
        ClientMsg::Unsubscribe { id, v } if version_ok(v) => {
            if rt.hub.unsubscribe(conn, &id) {
                send(frame(&json!({ "v": 1, "op": "unsubscribed", "id": id })));
            } else {
                send(error_frame(
                    Some(&id),
                    &Problem::not_found(format!("no subscription `{id}`")),
                ));
            }
        }
        ClientMsg::Subscribe {
            id,
            filter,
            channel,
            key,
            translate_to,
            since,
            v,
        } if version_ok(v) => {
            if id.is_empty() || id.len() > 64 || id.chars().any(char::is_control) {
                send(error_frame(
                    None,
                    &Problem::bad_request("`id` must be 1-64 printable characters"),
                ));
                return;
            }
            if translate_to.is_some() {
                send(error_frame(
                    Some(&id),
                    &Problem::bad_request("`translate_to` is not available yet (milestone M6)"),
                ));
                return;
            }
            let max = rt.hub.config.max_subscriptions_per_connection;
            if let Some(channel) = channel {
                if let Some((_, milestone)) = FUTURE_CHANNELS.iter().find(|(c, _)| *c == channel) {
                    send(error_frame(
                        Some(&id),
                        &Problem::bad_request(format!(
                            "channel `{channel}` arrives in milestone {milestone}"
                        )),
                    ));
                } else if !CHANNELS.contains(&channel.as_str()) {
                    send(error_frame(
                        Some(&id),
                        &Problem::bad_request(format!(
                            "unknown channel `{channel}`; available: {}",
                            CHANNELS.join(", ")
                        )),
                    ));
                } else if key.is_some() {
                    send(error_frame(
                        Some(&id),
                        &Problem::bad_request(format!("channel `{channel}` takes no key")),
                    ));
                } else {
                    match rt.hub.join_channel(conn, &channel) {
                        Ok(()) => send(frame(
                            &json!({ "v": 1, "op": "subscribed", "id": id, "channel": channel }),
                        )),
                        Err(r) => send(error_frame(Some(&id), &refusal_problem(&r, max))),
                    }
                }
                return;
            }
            let filter = filter.map_or_else(Filter::default, |f| *f);
            let valid = match filter.validate_with_layers(
                &rt.taxonomy,
                &rt.layers.filters,
                rt.filter_limits,
                OffsetDateTime::now_utc(),
            ) {
                Ok(v) => v,
                Err(e) => {
                    send(error_frame(Some(&id), &Problem::invalid_filter(e)));
                    return;
                }
            };
            if valid.q.is_some() {
                send(error_frame(
                    Some(&id),
                    &Problem::bad_request(
                        "`q` is not supported for live subscriptions; use GET /v1/items?q=",
                    ),
                ));
                return;
            }
            let since = match since.as_deref().map(|s| rt.parse_since(s)).transpose() {
                Ok(s) => s,
                Err(e) => {
                    send(error_frame(Some(&id), &Problem::bad_request(e.to_string())));
                    return;
                }
            };
            match rt.hub.subscribe(conn, &id, valid.clone(), since) {
                Err(r) => send(error_frame(Some(&id), &refusal_problem(&r, max))),
                Ok(generation) => {
                    send(frame(&json!({ "v": 1, "op": "subscribed", "id": id })));
                    if let Some(since) = since {
                        match rt
                            .catch_up(conn, &id, &valid, since, generation, queue)
                            .await
                        {
                            Ok(c) => send(frame(&json!({
                                "v": 1, "op": "caught_up", "id": id, "count": c.count,
                                "truncated": c.truncated, "live_buffered": c.released,
                            }))),
                            Err(e) => {
                                rt.hub.unsubscribe(conn, &id);
                                send(error_frame(Some(&id), &Problem::unavailable(e.to_string())));
                            }
                        }
                    }
                }
            }
        }
        _ => send(error_frame(
            None,
            &Problem::bad_request("unsupported protocol version; use \"v\": 1"),
        )),
    }
}
