//! Read queries for the API: filtered keyset listing, lookups by id, sources, status counters.

use sqlx::{PgPool, Postgres, QueryBuilder, Row};
use time::OffsetDateTime;
use ulid::Ulid;
use uuid::Uuid;
use wireroom_core::Item;
use wireroom_filter::ValidFilter;

use crate::StorageError;

/// Ordering for database listings.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ListSort {
    /// `published_at DESC, id DESC`.
    PublishedDesc,
    /// `importance DESC, published_at DESC, id DESC`.
    ImportanceDesc,
}

/// Position of the last row of a page (keyset pagination).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Keyset {
    /// `published_at` of the last row.
    pub published_at: OffsetDateTime,
    /// `importance` of the last row (used by `ImportanceDesc`).
    pub importance: f32,
    /// `id` of the last row.
    pub id: Ulid,
}

/// Items matching `filter`, after `after`, at most `limit`, plus the keyset of each row.
pub async fn list_items(
    pool: &PgPool,
    filter: &ValidFilter,
    sort: ListSort,
    after: Option<Keyset>,
    limit: i64,
) -> Result<Vec<(Item, Keyset)>, StorageError> {
    let mut qb = QueryBuilder::<Postgres>::new(
        "SELECT i.doc, i.published_at, i.importance, i.id FROM items i WHERE TRUE",
    );
    filter.push_sql(&mut qb);
    if let Some(k) = after {
        match sort {
            ListSort::PublishedDesc => {
                qb.push(" AND (i.published_at, i.id) < (")
                    .push_bind(k.published_at)
                    .push(", ")
                    .push_bind(Uuid::from(k.id))
                    .push(")");
            }
            ListSort::ImportanceDesc => {
                qb.push(" AND (i.importance, i.published_at, i.id) < (")
                    .push_bind(k.importance)
                    .push(", ")
                    .push_bind(k.published_at)
                    .push(", ")
                    .push_bind(Uuid::from(k.id))
                    .push(")");
            }
        }
    }
    qb.push(match sort {
        ListSort::PublishedDesc => " ORDER BY i.published_at DESC, i.id DESC",
        ListSort::ImportanceDesc => " ORDER BY i.importance DESC, i.published_at DESC, i.id DESC",
    });
    qb.push(" LIMIT ").push_bind(limit);
    let rows = qb.build().fetch_all(pool).await?;
    rows.into_iter()
        .map(|row| {
            let doc: serde_json::Value = row.try_get("doc")?;
            let item: Item = serde_json::from_value(doc)?;
            let keyset = Keyset {
                published_at: row.try_get("published_at")?,
                importance: row.try_get("importance")?,
                id: Ulid::from(row.try_get::<Uuid, _>("id")?),
            };
            Ok((item, keyset))
        })
        .collect()
}

/// Ids of all items matching `filter` (tests and diagnostics; bounded by `limit`).
pub async fn matching_ids(
    pool: &PgPool,
    filter: &ValidFilter,
    limit: i64,
) -> Result<Vec<Ulid>, StorageError> {
    let mut qb = QueryBuilder::<Postgres>::new("SELECT i.id FROM items i WHERE TRUE");
    filter.push_sql(&mut qb);
    qb.push(" ORDER BY i.id LIMIT ").push_bind(limit);
    let rows = qb.build().fetch_all(pool).await?;
    rows.into_iter()
        .map(|r| Ok(Ulid::from(r.try_get::<Uuid, _>("id")?)))
        .collect()
}

/// Loads items by id, returned in the order of `ids` (missing ids are skipped).
pub async fn items_by_ids(pool: &PgPool, ids: &[Ulid]) -> Result<Vec<Item>, StorageError> {
    if ids.is_empty() {
        return Ok(Vec::new());
    }
    let uuids: Vec<Uuid> = ids.iter().copied().map(Uuid::from).collect();
    let rows = sqlx::query!("SELECT id, doc FROM items WHERE id = ANY($1)", &uuids)
        .fetch_all(pool)
        .await?;
    let mut by_id = std::collections::HashMap::with_capacity(rows.len());
    for row in rows {
        by_id.insert(Ulid::from(row.id), serde_json::from_value::<Item>(row.doc)?);
    }
    Ok(ids.iter().filter_map(|id| by_id.remove(id)).collect())
}

/// Items read from a stream for reindexing: up to `limit` items with id greater than `after`.
pub async fn items_after(
    pool: &PgPool,
    after: Option<Ulid>,
    limit: i64,
) -> Result<Vec<Item>, StorageError> {
    let after = after.map_or(Uuid::nil(), Uuid::from);
    let rows = sqlx::query_scalar!(
        "SELECT doc FROM items WHERE id > $1 ORDER BY id LIMIT $2",
        after,
        limit
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|d| Ok(serde_json::from_value(d)?))
        .collect()
}

/// A source with its definition and health, for `GET /v1/sources`.
#[derive(Debug, Clone)]
pub struct SourceOverview {
    /// Definition as configured.
    pub definition: serde_json::Value,
    /// Health.
    pub health: crate::sources::SourceHealth,
}

/// All active sources with definitions and health.
pub async fn sources_overview(pool: &PgPool) -> Result<Vec<SourceOverview>, StorageError> {
    let health = crate::sources::source_health(pool).await?;
    let defs = sqlx::query!("SELECT id, definition FROM sources WHERE removed_at IS NULL")
        .fetch_all(pool)
        .await?;
    let mut defs: std::collections::HashMap<String, serde_json::Value> =
        defs.into_iter().map(|r| (r.id, r.definition)).collect();
    let mut out: Vec<SourceOverview> = health
        .into_iter()
        .map(|h| SourceOverview {
            definition: defs.remove(&h.id).unwrap_or(serde_json::Value::Null),
            health: h,
        })
        .collect();
    out.sort_by(|a, b| a.health.id.cmp(&b.health.id));
    Ok(out)
}

/// Pipeline counters for `GET /v1/system/status`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PipelineCounts {
    /// Items stored.
    pub items_total: i64,
    /// Items ingested in the last hour.
    pub items_last_hour: i64,
    /// Outbox rows not yet relayed to the bus.
    pub outbox_unpublished: i64,
    /// Outbox rows not yet indexed into search.
    pub outbox_unindexed: i64,
}

/// Current pipeline counters (estimates are exact counts; fine at this scale).
pub async fn pipeline_counts(
    pool: &PgPool,
) -> Result<(PipelineCounts, Option<OffsetDateTime>), StorageError> {
    let row = sqlx::query!(
        r#"SELECT
            (SELECT count(*) FROM items) AS "items_total!",
            (SELECT count(*) FROM items WHERE ingested_at > now() - interval '1 hour') AS "items_last_hour!",
            (SELECT count(*) FROM outbox WHERE published_at IS NULL) AS "outbox_unpublished!",
            (SELECT count(*) FROM outbox WHERE indexed_at IS NULL) AS "outbox_unindexed!",
            (SELECT max(ingested_at) FROM items) AS last_ingested"#
    )
    .fetch_one(pool)
    .await?;
    Ok((
        PipelineCounts {
            items_total: row.items_total,
            items_last_hour: row.items_last_hour,
            outbox_unpublished: row.outbox_unpublished,
            outbox_unindexed: row.outbox_unindexed,
        },
        row.last_ingested,
    ))
}

/// Catch-up: items matching `filter` with id greater than `since` (ULIDs sort by creation time),
/// oldest first, at most `limit`. Returns the items and whether more were available.
pub async fn items_since(
    pool: &PgPool,
    filter: &ValidFilter,
    since: Ulid,
    limit: i64,
) -> Result<(Vec<Item>, bool), StorageError> {
    let mut qb = QueryBuilder::<Postgres>::new("SELECT i.doc FROM items i WHERE i.id > ");
    qb.push_bind(Uuid::from(since));
    filter.push_sql(&mut qb);
    qb.push(" ORDER BY i.id ASC LIMIT ").push_bind(limit + 1);
    let rows = qb.build().fetch_all(pool).await?;
    let more = i64::try_from(rows.len()).unwrap_or(i64::MAX) > limit;
    let items = rows
        .into_iter()
        .take(usize::try_from(limit).unwrap_or(0))
        .map(|row| {
            let doc: serde_json::Value = row.try_get("doc")?;
            Ok(serde_json::from_value(doc)?)
        })
        .collect::<Result<Vec<Item>, StorageError>>()?;
    Ok((items, more))
}

/// A trending story.
#[derive(Debug, Clone)]
pub struct Trending {
    /// The cluster.
    pub cluster: crate::clusters::ClusterRow,
    /// Matching items in the window.
    pub items: i64,
    /// Matching items in the recent part of the window.
    pub recent: i64,
    /// Distinct sources in the window.
    pub sources: i64,
    /// Ranking score (see [`trending`]).
    pub score: f64,
}

/// Story clusters ranked by coverage velocity: `ln(1 + sources) × (recent rate + 0.2) /
/// (earlier rate + 0.2)`, rates in items per hour over the last `recent_hours` versus the rest of
/// the `window_hours`. Only clusters with at least two matching items in the window count; the
/// filter applies to the items.
pub async fn trending(
    pool: &PgPool,
    filter: &ValidFilter,
    window_hours: i32,
    recent_hours: i32,
    limit: i64,
) -> Result<Vec<Trending>, StorageError> {
    let earlier_hours = f64::from((window_hours - recent_hours).max(1));
    let mut qb = QueryBuilder::<Postgres>::new(
        "WITH s AS (
           SELECT i.cluster_id,
                  count(*) AS items,
                  count(*) FILTER (WHERE i.published_at > now() - make_interval(hours => ",
    );
    qb.push_bind(recent_hours)
        .push(")) AS recent, count(DISTINCT i.source_id) AS sources FROM items i WHERE i.cluster_id IS NOT NULL AND i.published_at > now() - make_interval(hours => ")
        .push_bind(window_hours)
        .push(") AND i.published_at <= now() + interval '1 hour'");
    filter.push_sql(&mut qb);
    qb.push(
        " GROUP BY i.cluster_id HAVING count(*) >= 2)
         SELECT c.id, c.item_count, c.source_count, c.lead_item_id, c.title, c.category, c.country,
                c.first_published_at, c.last_published_at, c.top_importance,
                s.items, s.recent, s.sources,
                ln(1 + s.sources) * (s.recent::float8 / ",
    )
    .push_bind(f64::from(recent_hours.max(1)))
    .push(" + 0.2) / ((s.items - s.recent)::float8 / ")
    .push_bind(earlier_hours)
    .push(
        " + 0.2) AS score
         FROM s JOIN clusters c ON c.id = s.cluster_id
         ORDER BY score DESC, c.last_published_at DESC LIMIT ",
    )
    .push_bind(limit);
    let rows = qb.build().fetch_all(pool).await?;
    rows.into_iter()
        .map(|r| {
            Ok(Trending {
                cluster: crate::clusters::ClusterRow {
                    id: Ulid::from(r.try_get::<Uuid, _>("id")?),
                    item_count: r.try_get("item_count")?,
                    source_count: r.try_get("source_count")?,
                    lead_item_id: Ulid::from(r.try_get::<Uuid, _>("lead_item_id")?),
                    title: r.try_get("title")?,
                    category: r.try_get("category")?,
                    country: r.try_get("country")?,
                    first_published_at: r.try_get("first_published_at")?,
                    last_published_at: r.try_get("last_published_at")?,
                    top_importance: r.try_get("top_importance")?,
                },
                items: r.try_get("items")?,
                recent: r.try_get("recent")?,
                sources: r.try_get("sources")?,
                score: r.try_get("score")?,
            })
        })
        .collect()
}

/// Options of [`layer_items`].
#[derive(Debug, Clone, Copy)]
pub struct LayerQuery {
    /// Only events still in effect at `now`: status `active` and not past `ends_at`.
    pub active_only: bool,
    /// Reference time for `active_only`.
    pub now: OffsetDateTime,
    /// Footprints must intersect this `[min_lon, min_lat, max_lon, max_lat]` box.
    pub area: Option<[f64; 4]>,
    /// Most rows.
    pub limit: i64,
}

/// Items of a map layer: matching `filter`, highest severity (then newest) first. The area test
/// uses the event footprint (track or polygon) when there is one, else the item's point.
pub async fn layer_items(
    pool: &PgPool,
    filter: &ValidFilter,
    q: LayerQuery,
) -> Result<Vec<Item>, StorageError> {
    let mut qb = QueryBuilder::<Postgres>::new("SELECT i.doc FROM items i WHERE TRUE");
    filter.push_sql(&mut qb);
    if q.active_only {
        qb.push(
            " AND i.event_status = 'active' AND (i.event_ends_at IS NULL OR i.event_ends_at > ",
        )
        .push_bind(q.now)
        .push(")");
    }
    if let Some([min_lon, min_lat, max_lon, max_lat]) = q.area {
        qb.push(" AND ST_Intersects(COALESCE(i.footprint, i.geo), ST_MakeEnvelope(")
            .push_bind(min_lon)
            .push(", ")
            .push_bind(min_lat)
            .push(", ")
            .push_bind(max_lon)
            .push(", ")
            .push_bind(max_lat)
            .push(", 4326)::geography)");
    }
    qb.push(" ORDER BY i.severity DESC NULLS LAST, i.published_at DESC, i.id DESC LIMIT ")
        .push_bind(q.limit);
    let rows = qb.build().fetch_all(pool).await?;
    rows.into_iter()
        .map(|row| {
            let doc: serde_json::Value = row.try_get("doc")?;
            Ok(serde_json::from_value(doc)?)
        })
        .collect()
}
