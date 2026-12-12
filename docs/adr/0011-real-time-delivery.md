# ADR-0011: Real-time delivery (WebSocket, SSE, multi-replica fan-out)

Status: accepted (M3)

## Context

Clients subscribe to live items with the same filter language as REST, possibly 100k
subscriptions per replica, behind any load balancer, with gap-free catch-up after reconnects
and without one slow client affecting others.

## Decision

* **Per-replica hub, no shared state.** Each gateway replica keeps its subscriptions in memory and
  subscribes (core NATS, not a durable consumer) to the `items.<type>.<continent>.<country>.<category>`
  subjects derived from the *union* of its local filters. Filters that cannot narrow a token
  (subcategories, languages, …) or unions over 256 patterns collapse to `items.>`. No sticky
  sessions, no cross-replica coordination; a replica that has no subscribers receives nothing.
* **Inverted subscription index** (`wireroom_filter::SubscriptionIndex`): each subscription is
  indexed under its most selective field (countries ∩ bloc, else categories, else tickers, else
  item types, else wildcard); an item is checked only against the buckets for its own country,
  category/subcategory, tickers and type, plus wildcards, then by the reference matcher. A
  property test proves it returns exactly what a full scan returns. Benchmark (criterion, 100k
  mixed subscriptions, one item): **2.3 ms** with the index vs **13.5 ms** full scan.
* **Delivery never blocks the hub.** Each connection has a bounded queue (`send_queue`); the hub
  pushes in O(1). Overflow either drops the oldest messages and tells the client (`lag`) or closes
  the connection (1013), per configuration. One frame per item and connection, listing every
  matching subscription id; the item JSON from the bus is forwarded unchanged.
* **De-duplication** of bus messages by `Nats-Msg-Id` (bounded LRU) covers overlapping subjects
  and relay re-publishes.
* **Catch-up contract:** "every matching item with id > `since`, exactly once". The subscription
  is registered first in buffering mode; once the replica's NATS `SUB` is flushed, history is read
  from Postgres (`id > since`, oldest first, bounded by `catchup_limit` / `catchup_max_age`);
  buffered live items not in history are then released, and history ids are remembered (≤ 2 min)
  so a late relay publish of a replayed item is not sent twice. Live items with id ≤ `since` are
  dropped.
* **SSE** reuses the hub and queue with a single subscription; the event id is the item id.

## Consequences

* Adding replicas scales connections linearly; each replica receives only the subjects it needs.
* ULIDs are assigned by the enricher shortly before commit; if two enricher replicas commit out of
  id order within that window, an item can be committed with an id below a `since` the client
  already holds and be missed on reconnect. The window is milliseconds and only matters across
  a reconnect; accepted for now (a publish-sequence cursor would close it).
* Core NATS delivery is at-most-once per replica; a replica that is disconnected from NATS misses
  items while disconnected. Clients recover them through `since` after the reconnect.
