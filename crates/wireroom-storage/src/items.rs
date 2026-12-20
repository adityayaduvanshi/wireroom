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
    /// The item was stored before and deleted by retention; it is not imported again.
    Expired,
}

impl UpsertOutcome {
    /// Stable string form (metric label).
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Inserted => "inserted",
            Self::Updated => "updated",
            Self::Unchanged => "unchanged",
            Self::Expired => "expired",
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

#[allow(clippy::too_many_lines)] // one bound parameter per column, for insert and update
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
    let event = item.event.as_ref();
    let event_kind = event.map(|e| e.kind.as_str().to_owned());
    let severity = event.map(|e| f32::from(e.severity));
    let event_status = enum_str(event.map(|e| &e.status));
    let event_ends_at = event.and_then(|e| e.ends_at);
    let footprint = event
        .and_then(|e| e.geometry.as_ref())
        .map(serde_json::to_string)
        .transpose()?;
    if insert {
        sqlx::query!(
            "INSERT INTO items (id, published_at, item_type, source_id, title, summary, url,
                 image_url, guid, ingested_at, updated_at, language, category, subcategory, tags,
                 continent, subregion, country, state, city, scope, geo, geo_precision,
                 sentiment, importance, cluster_id, doc, event_kind, severity, event_status,
                 event_ends_at, footprint)
             VALUES ($1, $2, $3, $4, $5, $6, $7, $8, $9, $10, $11, $12, $13, $14, $15, $16, $17,
                 $18, $19, $20, $21,
                 CASE WHEN $22::float8 IS NULL THEN NULL
                      ELSE ST_SetSRID(ST_MakePoint($23, $22), 4326)::geography END,
                 $24, $25, $26, $27, $28, $29, $30, $31, $32,
                 CASE WHEN $33::text IS NULL THEN NULL
                      ELSE ST_GeomFromGeoJSON($33)::geography END)",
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
            event_kind,
            severity,
            event_status,
            event_ends_at,
            footprint,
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
                 doc = $24, event_kind = $25, severity = $26, event_status = $27,
                 event_ends_at = $28,
                 footprint = CASE WHEN $29::text IS NULL THEN NULL
                                  ELSE ST_GeomFromGeoJSON($29)::geography END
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
            event_kind,
            severity,
            event_status,
            event_ends_at,
            footprint,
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
    candidate: Item,
    keys: &[String],
    outbox: &OutboxMessage,
) -> Result<(UpsertOutcome, Item), StorageError> {
    upsert_item_clustered(pool, candidate, keys, &[], outbox, None).await
}

/// [`upsert_item`] plus story clustering: a new item with key `terms` joins (or forms) the
/// cluster of the most similar recent item (see [`crate::clusters`]). For an existing item, its
/// cluster and coverage-boosted importance are kept.
pub async fn upsert_item_clustered(
    pool: &PgPool,
    mut candidate: Item,
    keys: &[String],
    terms: &[String],
    outbox: &OutboxMessage,
    clustering: Option<&crate::clusters::ClusterParams>,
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
        None if keys_known(&mut tx, keys).await? => {
            // Deleted by retention: the dedupe key outlives the item (ADR-0017).
            tx.commit().await?;
            return Ok((UpsertOutcome::Expired, candidate));
        }
        None => {
            if let Some(params) = clustering {
                crate::clusters::assign(&mut tx, &mut candidate, terms, params).await?;
            }
            write_row(&mut tx, &candidate, true).await?;
            crate::clusters::after_insert(&mut tx, &candidate, terms, clustering.is_some()).await?;
            UpsertOutcome::Inserted
        }
        Some(row) => {
            let stored: Item = serde_json::from_value(row.doc)?;
            candidate.id = stored.id;
            candidate.published_at = stored.published_at;
            candidate.ingested_at = stored.ingested_at;
            candidate.updated_at = stored.updated_at;
            // Owned by clustering, not by the feed: keep them so a re-poll is not a change.
            candidate.cluster_id = stored.cluster_id;
            candidate.importance = stored.importance;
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

/// Whether any of `keys` is known (its item may have been deleted).
async fn keys_known(
    tx: &mut Transaction<'_, Postgres>,
    keys: &[String],
) -> Result<bool, StorageError> {
    Ok(sqlx::query_scalar!(
        r#"SELECT EXISTS (SELECT 1 FROM item_keys WHERE key = ANY($1::text[])) AS "known!""#,
        keys
    )
    .fetch_one(&mut **tx)
    .await?)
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

/// Stored items in publication order (for re-enrichment), after `after` = `(published_at, id)`.
pub async fn items_in_order(
    pool: &PgPool,
    after: Option<(OffsetDateTime, ulid::Ulid)>,
    limit: i64,
) -> Result<Vec<Item>, StorageError> {
    let (at, id) = after.map_or((OffsetDateTime::UNIX_EPOCH, Uuid::nil()), |(t, i)| {
        (t, Uuid::from(i))
    });
    let rows = sqlx::query_scalar!(
        "SELECT doc FROM items WHERE (published_at, id) > ($1, $2) ORDER BY published_at, id LIMIT $3",
        at,
        id,
        limit
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|doc| serde_json::from_value(doc).map_err(StorageError::from))
        .collect()
}

/// Saves a re-enriched stored item (classification, place, scores) and re-clusters it with
/// `terms`. The search index follows via an outbox row marked as already published, so the item
/// is **not** re-broadcast to live subscribers. Returns the item as stored.
pub async fn save_reenriched(
    pool: &PgPool,
    mut item: Item,
    terms: &[String],
    clustering: Option<&crate::clusters::ClusterParams>,
) -> Result<Item, StorageError> {
    let mut tx = pool.begin().await?;
    let id = Uuid::from(item.id);
    let previous_cluster = item.cluster_id.take().map(Uuid::from);
    sqlx::query!("DELETE FROM item_terms WHERE item_id = $1", id)
        .execute(&mut *tx)
        .await?;
    if let Some(params) = clustering {
        crate::clusters::assign(&mut tx, &mut item, terms, params).await?;
    }
    write_row(&mut tx, &item, false).await?;
    crate::clusters::after_insert(&mut tx, &item, terms, clustering.is_some()).await?;
    if let Some(old) = previous_cluster
        && Some(old) != item.cluster_id.map(Uuid::from)
    {
        crate::clusters::refresh(&mut tx, old, true).await?;
    }
    sqlx::query!(
        "INSERT INTO outbox (item_id, subject, msg_id, payload, published_at)
         VALUES ($1, 'reenrich', $2, $3, now())",
        id,
        format!(
            "reenrich-{}-{}",
            item.id,
            OffsetDateTime::now_utc().unix_timestamp_nanos()
        ),
        serde_json::to_value(&item)?,
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(item)
}

/// Reads an operational setting.
pub async fn get_setting(pool: &PgPool, key: &str) -> Result<Option<String>, StorageError> {
    Ok(
        sqlx::query_scalar!("SELECT value FROM settings WHERE key = $1", key)
            .fetch_optional(pool)
            .await?,
    )
}

/// Writes an operational setting.
pub async fn set_setting(pool: &PgPool, key: &str, value: &str) -> Result<(), StorageError> {
    sqlx::query!(
        "INSERT INTO settings (key, value) VALUES ($1, $2)
         ON CONFLICT (key) DO UPDATE SET value = EXCLUDED.value, updated_at = now()",
        key,
        value
    )
    .execute(pool)
    .await?;
    Ok(())
}
