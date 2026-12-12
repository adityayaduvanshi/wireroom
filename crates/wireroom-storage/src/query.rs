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
