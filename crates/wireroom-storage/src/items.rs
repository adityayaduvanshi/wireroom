//! Item persistence: idempotent upsert keyed by dedupe keys, written together with an outbox row.

use sqlx::{PgPool, Postgres, Transaction};
use time::OffsetDateTime;
use uuid::Uuid;
use wireroom_core::Item;

use crate::StorageError;

/// What [`upsert_item`] did.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpsertOutcome {
    /// A new item was stored.
    Inserted,
    /// An existing item changed and was updated.
    Updated,
    /// The item already existed with identical content.
    Unchanged,
}

impl UpsertOutcome {
    /// Stable string form (metric label).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inserted => "inserted",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
        }
    }
}

/// An outbox message to write in the same transaction as the item.
#[derive(Debug, Clone)]
pub struct OutboxMessage {
    /// Bus subject.
    pub subject: String,
}

fn str_opt<T: AsRef<str>>(value: Option<&T>) -> Option<String> {
    value.map(|v| v.as_ref().to_owned())
}

fn enum_str<T: serde::Serialize>(value: Option<&T>) -> Option<String> {
    value
        .and_then(|v| serde_json::to_value(v).ok())
        .and_then(|v| v.as_str().map(str::to_owned))
}

/// Hex SHA-256 used for outbox message ids.
fn outbox_msg_id(item: &Item) -> String {
    use sha2::{Digest, Sha256};
    let input = format!("{}|{}", item.id, item.updated_at.unix_timestamp_nanos());
    hex::encode(Sha256::digest(input.as_bytes()))
}

/// Takes transaction-scoped advisory locks on all keys (sorted, to avoid deadlocks), so two
/// enrichers processing the same story serialize instead of inserting it twice.
async fn lock_keys(
    tx: &mut Transaction<'_, Postgres>,
    keys: &[String],
) -> Result<(), StorageError> {
    let mut sorted: Vec<&String> = keys.iter().collect();
    sorted.sort();
    sorted.dedup();
    for key in sorted {
        sqlx::query!("SELECT pg_advisory_xact_lock(hashtextextended($1, 0))", key)
            .execute(&mut **tx)
            .await?;
    }
    Ok(())
}

async fn write_row(
    tx: &mut Transaction<'_, Postgres>,
    item: &Item,
    insert: bool,
) -> Result<(), StorageError> {
    let id = Uuid::from(item.id);
    let doc = serde_json::to_value(item)?;
    let tags: Vec<String> = item.tags.iter().map(|t| t.as_str().to_owned()).collect();
    let (lat, lon) = item
        .geo
        .map_or((None, None), |g| (Some(g.lat()), Some(g.lon())));
    let guid = item
        .extra
        .get("guid")
        .and_then(|g| g.as_str())
        .map(str::to_owned);
    let r = &item.region;
    if insert {
        sqlx::query!(
            "INSERT INTO items (id, published_at, item_type, source_id, title, summary, url,
                 image_url, guid, ingested_at, updated_at, language, category, subcategory, tags,
                 continent, subregion, country, state, city, scope, geo, geo_precision,
                 sentiment, importance, cluster_id, doc)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21,
                 CASE WHEN $22::float8 IS NULL THEN NULL
                      ELSE ST_SetSRID(ST_MakePoint($23, $22), 4326)::geography END,
                 $24, $25, $26, $27, $28)",
            id,
            item.published_at,
            item.item_type.as_str(),
            item.source.id.as_str(),
            item.title,
            item.summary,
            item.url.as_ref().map(url::Url::as_str),
            item.image_url.as_ref().map(url::Url::as_str),
            guid,
            item.ingested_at,
            item.updated_at,
            item.language.as_str(),
            str_opt(item.category.as_ref()),
            str_opt(item.subcategory.as_ref()),
            &tags,
            str_opt(r.continent.as_ref()),
            str_opt(r.subregion.as_ref()),
            str_opt(r.country.as_ref()),
            str_opt(r.state.as_ref()),
            r.city,
            enum_str(item.scope.as_ref()),
            lat,
            lon,
            enum_str(item.geo_precision.as_ref()),
            item.sentiment.map(f32::from),
            f32::from(item.importance),
            item.cluster_id.map(Uuid::from),
            doc,
        )
        .execute(&mut **tx)
        .await?;
    } else {
        sqlx::query!(
            "UPDATE items SET title = $3, summary = $4, url = $5, image_url = $6, updated_at = $7,
                 language = $8, category = $9, subcategory = $10, tags = $11, continent = $12,
                 subregion = $13, country = $14, state = $15, city = $16, scope = $17,
                 geo = CASE WHEN $18::float8 IS NULL THEN NULL
                            ELSE ST_SetSRID(ST_MakePoint($19, $18), 4326)::geography END,
                 geo_precision = $20, sentiment = $21, importance = $22, cluster_id = $23,
                 doc = $24
             WHERE id = $1 AND published_at = $2",
            id,
            item.published_at,
            item.title,
            item.summary,
            item.url.as_ref().map(url::Url::as_str),
            item.image_url.as_ref().map(url::Url::as_str),
            item.updated_at,
            item.language.as_str(),
            str_opt(item.category.as_ref()),
            str_opt(item.subcategory.as_ref()),
            &tags,
            str_opt(r.continent.as_ref()),
            str_opt(r.subregion.as_ref()),
            str_opt(r.country.as_ref()),
            str_opt(r.state.as_ref()),
            r.city,
            enum_str(item.scope.as_ref()),
            lat,
            lon,
            enum_str(item.geo_precision.as_ref()),
            item.sentiment.map(f32::from),
            f32::from(item.importance),
            item.cluster_id.map(Uuid::from),
            doc,
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Stores `candidate` idempotently.
///
/// If any of `keys` is already known, the existing item keeps its id, `published_at` and
/// `ingested_at`; it is updated only if its content differs. New and updated items get an outbox
/// row in the same transaction. Returns the outcome and the item as stored.
pub async fn upsert_item(
    pool: &PgPool,
    mut candidate: Item,
    keys: &[String],
    outbox: &OutboxMessage,
) -> Result<(UpsertOutcome, Item), StorageError> {
    let mut tx = pool.begin().await?;
    lock_keys(&mut tx, keys).await?;

    let existing = sqlx::query!(
        "SELECT k.item_id, i.doc FROM item_keys k
         JOIN items i ON i.id = k.item_id AND i.published_at = k.published_at
         WHERE k.key = ANY($1::text[])
         ORDER BY k.created_at LIMIT 1",
        keys
    )
    .fetch_optional(&mut *tx)
    .await?;

    let outcome = match existing {
        None => {
            write_row(&mut tx, &candidate, true).await?;
            UpsertOutcome::Inserted
        }
        Some(row) => {
            let stored: Item = serde_json::from_value(row.doc)?;
            candidate.id = stored.id;
            candidate.published_at = stored.published_at;
            candidate.ingested_at = stored.ingested_at;
            candidate.updated_at = stored.updated_at;
            if candidate == stored {
                UpsertOutcome::Unchanged
            } else {
                candidate.updated_at = OffsetDateTime::now_utc().max(stored.updated_at);
                write_row(&mut tx, &candidate, false).await?;
                UpsertOutcome::Updated
            }
        }
    };

    let id = Uuid::from(candidate.id);
    sqlx::query!(
        "INSERT INTO item_keys (key, item_id, published_at)
         SELECT unnest($1::text[]), $2, $3
         ON CONFLICT (key) DO NOTHING",
        keys,
        id,
        candidate.published_at
    )
    .execute(&mut *tx)
    .await?;

    if outcome != UpsertOutcome::Unchanged {
        sqlx::query!(
            "INSERT INTO outbox (item_id, subject, msg_id, payload) VALUES ($1, $2, $3, $4)",
            id,
            outbox.subject,
            outbox_msg_id(&candidate),
            serde_json::to_value(&candidate)?,
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok((outcome, candidate))
}

/// Loads an item by id.
pub async fn get_item(pool: &PgPool, id: ulid::Ulid) -> Result<Option<Item>, StorageError> {
    let row = sqlx::query_scalar!(
        "SELECT doc FROM items WHERE id = $1 LIMIT 1",
        Uuid::from(id)
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(serde_json::from_value).transpose()?)
}

/// Counts stored items (optionally for one source).
pub async fn count_items(pool: &PgPool, source_id: Option<&str>) -> Result<i64, StorageError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM items WHERE $1::text IS NULL OR source_id = $1"#,
        source_id
    )
    .fetch_one(pool)
    .await?)
}

/// Items that have a country but no map position, after `after` (by id), oldest id first.
pub async fn items_missing_geo(
    pool: &PgPool,
    after: Option<ulid::Ulid>,
    limit: i64,
) -> Result<Vec<Item>, StorageError> {
    let after = after.map_or(Uuid::nil(), Uuid::from);
    let rows = sqlx::query_scalar!(
        "SELECT doc FROM items
         WHERE geo IS NULL AND country IS NOT NULL AND id > $1
         ORDER BY id LIMIT $2",
        after,
        limit
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|doc| serde_json::from_value(doc).map_err(StorageError::from))
        .collect()
}

/// Saves a changed map position of a stored item (backfill). The search index is refreshed
/// through an outbox row that is marked as already published, so the item is **not**
/// re-broadcast to live subscribers.
pub async fn save_item_geo(pool: &PgPool, item: &Item) -> Result<(), StorageError> {
    let (lat, lon) = item
        .geo
        .map_or((None, None), |g| (Some(g.lat()), Some(g.lon())));
    let doc = serde_json::to_value(item)?;
    let mut tx = pool.begin().await?;
    sqlx::query!(
        "UPDATE items SET
             geo = CASE WHEN $3::float8 IS NULL THEN NULL
                        ELSE ST_SetSRID(ST_MakePoint($4, $3), 4326)::geography END,
             geo_precision = $5, doc = $6
         WHERE id = $1 AND published_at = $2",
        Uuid::from(item.id),
        item.published_at,
        lat,
        lon,
        enum_str(item.geo_precision.as_ref()),
        doc,
    )
    .execute(&mut *tx)
    .await?;
    sqlx::query!(
        "INSERT INTO outbox (item_id, subject, msg_id, payload, published_at)
         VALUES ($1, 'backfill', $2, $3, now())",
        Uuid::from(item.id),
        format!("backfill-geo-{}", item.id),
        doc,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(())
}
