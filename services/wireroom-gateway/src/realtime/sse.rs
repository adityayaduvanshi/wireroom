//! `GET /v1/stream?<filter>`: Server-Sent Events, one-way equivalent of a single WebSocket
//! subscription. Each item is an `item` event whose `id` is the item id, so browsers resume with
//! `Last-Event-ID` automatically (`?since=` works too).

use std::convert::Infallible;
use std::sync::Arc;

use axum::extract::{RawQuery, State};
use axum::http::HeaderMap;
use axum::response::sse::{Event, KeepAlive, Sse};
use axum::response::{IntoResponse, Response};
use futures::stream::Stream;
use serde_json::json;
use time::OffsetDateTime;
use wireroom_filter::Filter;

use super::Realtime;
use super::queue::{Out, OutQueue};
use crate::identity::ClientIdentity;
use crate::problem::Problem;

/// Subscription id used for the single SSE subscription.
const SSE_SUB: &str = "sse";

/// Removes the connection from the hub when the response stream is dropped.
struct Guard {
    rt: Arc<Realtime>,
    conn: super::hub::ConnId,
}

impl Drop for Guard {
    fn drop(&mut self) {
        self.rt.hub.disconnect(self.conn);
    }
}

fn to_event(out: &Out) -> Event {
    match out {
        Out::Item { id, json, .. } => Event::default()
            .event("item")
            .id(id.to_string())
            .data(json.as_ref()),
        Out::Update { json, .. } => Event::default().event("update").data(json.as_ref()),
        Out::Control(frame) => {
            let op = serde_json::from_str::<serde_json::Value>(frame)
                .ok()
                .and_then(|v| v.get("op").and_then(|o| o.as_str().map(str::to_owned)))
                .unwrap_or_else(|| "message".to_owned());
            Event::default().event(op).data(frame.as_ref())
        }
    }
}

fn stream(
    rt: Arc<Realtime>,
    queue: Arc<OutQueue>,
    guard: Guard,
) -> impl Stream<Item = Result<Event, Infallible>> {
    futures::stream::unfold(
        (rt, queue, guard, Vec::<Event>::new(), false),
        |(rt, queue, guard, mut pending, done)| async move {
            if let Some(event) = pending.pop() {
                return Some((Ok(event), (rt, queue, guard, pending, done)));
            }
            if done {
                return None;
            }
            tokio::select! {
                () = rt.shutdown.cancelled() => {
                    let event = Event::default().event("reconnect").retry(std::time::Duration::from_secs(2)).data(json!({ "v": 1, "op": "reconnect", "after_ms": 2000 }).to_string());
                    Some((Ok(event), (rt, queue, guard, pending, true)))
                }
                () = queue.ready() => {
                    let (items, dropped) = queue.drain();
                    if queue.is_closed() && items.is_empty() {
                        return None;
                    }
                    let mut events: Vec<Event> = Vec::with_capacity(items.len() + 1);
                    if dropped > 0 {
                        events.push(Event::default().event("lag").data(json!({ "v": 1, "op": "lag", "dropped": dropped }).to_string()));
                    }
                    events.extend(items.iter().map(to_event));
                    events.reverse();
                    let first = events.pop()?;
                    Some((Ok(first), (rt, queue, guard, events, false)))
                }
            }
        },
    )
}

/// Live items for one filter as Server-Sent Events.
///
/// Events: `item` (data = Item JSON, id = item id), `caught_up`, `lag`, `reconnect`; keep-alive
/// comments in between. Resume with the `Last-Event-ID` header or `since`; `q`, `sort`, `limit`
/// and `cursor` are not accepted.
#[utoipa::path(
    get, path = "/v1/stream", tag = "realtime",
    params(
        crate::openapi::FilterParams,
        ("since" = Option<String>, Query, description = "Replay matching items with a larger id first (item ULID)"),
        ("Last-Event-ID" = Option<String>, Header, description = "Same as `since`; sent by browsers on reconnect"),
    ),
    responses(
        (status = 200, description = "An endless `text/event-stream`", content_type = "text/event-stream", body = String),
        (status = 400, description = "Invalid filter or `since`", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "Too many concurrent connections from this client", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn handler(
    State(rt): State<Arc<Realtime>>,
    client: ClientIdentity,
    RawQuery(query): RawQuery,
    headers: HeaderMap,
) -> Response {
    let raw = query.as_deref().unwrap_or("");
    if raw.len() > rt.max_query_string_bytes {
        return Problem::bad_request(format!(
            "query string longer than {} bytes",
            rt.max_query_string_bytes
        ))
        .into_response();
    }
    let (filter, reserved) = match Filter::from_query(raw) {
        Ok(f) => f,
        Err(e) => return Problem::invalid_filter(e).into_response(),
    };
    let mut since_param = None;
    for (key, value) in reserved {
        match key.as_str() {
            "since" => since_param = Some(value),
            "translate_to" => {
                return Problem::bad_request("`translate_to` is not available yet (milestone M6)")
                    .into_response();
            }
            "client" => {}
            other => {
                return Problem::bad_request(format!("`{other}` is not supported on /v1/stream"))
                    .into_response();
            }
        }
    }
    let valid = match filter.validate_with_layers(
        &rt.taxonomy,
        &rt.layers.filters,
        rt.filter_limits,
        OffsetDateTime::now_utc(),
    ) {
        Ok(v) => v,
        Err(e) => return Problem::invalid_filter(e).into_response(),
    };
    if valid.q.is_some() {
        return Problem::bad_request("`q` is not supported for live streams; use GET /v1/items?q=")
            .into_response();
    }
    let last_event_id = headers
        .get("last-event-id")
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned);
    let since = match last_event_id
        .or(since_param)
        .map(|s| rt.parse_since(&s))
        .transpose()
    {
        Ok(s) => s,
        Err(e) => return Problem::bad_request(e.to_string()).into_response(),
    };
    let Ok((conn, queue)) = rt.hub.connect(client.ip) else {
        return Problem::rate_limited(10)
            .detail(format!(
                "at most {} concurrent connections per client",
                rt.hub.config.max_connections_per_ip
            ))
            .into_response();
    };
    let guard = Guard {
        rt: Arc::clone(&rt),
        conn,
    };
    let Ok(generation) = rt.hub.subscribe(conn, SSE_SUB, valid.clone(), since) else {
        return Problem::internal(&"cannot register the stream").into_response();
    };
    if let Some(since) = since {
        match rt
            .catch_up(conn, SSE_SUB, &valid, since, generation, &queue)
            .await
        {
            Ok(c) => {
                queue.push(Out::Control(Arc::from(
                    json!({ "v": 1, "op": "caught_up", "count": c.count, "truncated": c.truncated, "live_buffered": c.released }).to_string(),
                )));
            }
            Err(e) => return Problem::unavailable(e.to_string()).into_response(),
        }
    }
    let keepalive = rt.hub.config.sse_keepalive.get();
    Sse::new(stream(Arc::clone(&rt), queue, guard))
        .keep_alive(KeepAlive::new().interval(keepalive).text("keepalive"))
        .into_response()
}
