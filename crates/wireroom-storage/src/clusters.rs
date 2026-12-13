//! Story clusters: the same story covered by several outlets.
//!
//! Every new item stores its key terms (`item_terms`). Clustering looks for items published within
//! the window that share at least `min_shared` terms and whose term sets have a Jaccard
//! similarity of at least `min_similarity`; the best match's cluster is joined (or a cluster is
//! formed with it). Cluster statistics live in `clusters`.

use std::time::Duration;

use serde::Serialize;
use sqlx::{Postgres, Transaction};
use time::OffsetDateTime;
use ulid::Ulid;
use uuid::Uuid;
use wireroom_core::{Importance, Item};

use crate::StorageError;

/// Clustering parameters (from `enricher.clustering` / `enricher.importance`).
#[derive(Debug, Clone, Copy)]
pub struct ClusterParams {
    /// Candidates are items published within this distance.
    pub window: Duration,
    /// Minimum shared key terms.
    pub min_shared: u32,
    /// Minimum Jaccard similarity.
    pub min_similarity: f32,
    /// Importance added for multi-source coverage: `boost × min(n − 1, 5) / 5`.
    pub boost: f32,
}

impl ClusterParams {
    /// From the enricher configuration.
    pub fn from_config(config: &wireroom_config::EnricherConfig) -> Self {
        Self {
            window: config.clustering.window.get(),
            min_shared: config.clustering.min_shared_terms,
            min_similarity: config.clustering.min_similarity,
            boost: config.importance.cluster_boost,
        }
    }
}

/// A cluster summary.
#[derive(Debug, Clone, Serialize)]
pub struct ClusterRow {
    /// Cluster id.
    pub id: Ulid,
    /// Items in the cluster.
    pub item_count: i32,
    /// Distinct sources.
    pub source_count: i32,
    /// Most important item.
    pub lead_item_id: Ulid,
    /// Its title.
    pub title: String,
    /// Most common category.
    pub category: Option<String>,
    /// Most common country.
    pub country: Option<String>,
    /// Earliest item.
    #[serde(with = "time::serde::rfc3339")]
    pub first_published_at: OffsetDateTime,
    /// Latest item.
    #[serde(with = "time::serde::rfc3339")]
    pub last_published_at: OffsetDateTime,
    /// Highest importance.
    pub top_importance: f32,
}

/// Similarity to a story's lead item required to join it, relative to `min_similarity`.
const LEAD_FACTOR: f32 = 0.75;

struct Candidate {
    id: Uuid,
    published_at: OffsetDateTime,
    cluster_id: Option<Uuid>,
    shared: i64,
    total: i64,
}

fn window_bounds(at: OffsetDateTime, window: Duration) -> (OffsetDateTime, OffsetDateTime) {
    let w = time::Duration::try_from(window).unwrap_or(time::Duration::hours(36));
    (at - w, at + w)
}

/// Finds the cluster for a new item (inside its insert transaction) and sets `item.cluster_id`
/// and the coverage boost on `item.importance`. If the best match had no cluster yet, one is
/// created and the match joins it (its stored document and the search index are updated; it is
/// not re-broadcast).
#[allow(clippy::too_many_lines)] // candidate query, lead check and cluster creation in one transaction
pub(crate) async fn assign(
    tx: &mut Transaction<'_, Postgres>,
    item: &mut Item,
    terms: &[String],
    params: &ClusterParams,
) -> Result<(), StorageError> {
    if terms.is_empty() {
        return Ok(());
    }
    let (from, to) = window_bounds(item.published_at, params.window);
    let me = Uuid::from(item.id);
    let rows = sqlx::query!(
        r#"WITH cand AS (
               SELECT t.item_id, count(*) AS shared
               FROM item_terms t
               WHERE t.term = ANY($1::text[]) AND t.published_at BETWEEN $2 AND $3 AND t.item_id <> $4
               GROUP BY t.item_id
               HAVING count(*) >= $5
               ORDER BY count(*) DESC
               LIMIT 50)
           SELECT c.item_id AS "item_id!", c.shared AS "shared!",
                  (SELECT count(*) FROM item_terms x WHERE x.item_id = c.item_id) AS "total!",
                  i.published_at AS "published_at!", i.cluster_id
           FROM cand c
           JOIN items i ON i.id = c.item_id AND i.published_at BETWEEN $2 AND $3
           WHERE i.language = $6"#,
        terms,
        from,
        to,
        me,
        i64::from(params.min_shared),
        item.language.as_str(),
    )
    .fetch_all(&mut **tx)
    .await?;
    let mine = i64::try_from(terms.len()).unwrap_or(i64::MAX);
    #[allow(clippy::cast_precision_loss)] // small counts
    let similarity = |c: &Candidate| c.shared as f32 / (mine + c.total - c.shared).max(1) as f32;
    let mut candidates: Vec<Candidate> = rows
        .into_iter()
        .map(|r| Candidate {
            id: r.item_id,
            published_at: r.published_at,
            cluster_id: r.cluster_id,
            shared: r.shared,
            total: r.total,
        })
        .filter(|c| similarity(c) >= params.min_similarity)
        .collect();
    candidates.sort_by(|a, b| {
        similarity(b)
            .total_cmp(&similarity(a))
            .then(b.shared.cmp(&a.shared))
    });
    // Joining an existing story also requires resemblance to its lead item, so stories do not
    // chain into each other through one loosely related member.
    let mut best = None;
    for c in candidates {
        let Some(cluster) = c.cluster_id else {
            best = Some(c);
            break;
        };
        let lead_terms = sqlx::query_scalar!(
            "SELECT t.term FROM item_terms t JOIN clusters c ON c.lead_item_id = t.item_id WHERE c.id = $1",
            cluster
        )
        .fetch_all(&mut **tx)
        .await?;
        let shared = lead_terms.iter().filter(|t| terms.contains(t)).count();
        let union = (terms.len() + lead_terms.len())
            .saturating_sub(shared)
            .max(1);
        #[allow(clippy::cast_precision_loss)] // small counts
        let lead_similarity = shared as f32 / union as f32;
        if lead_terms.is_empty() || lead_similarity >= params.min_similarity * LEAD_FACTOR {
            best = Some(c);
            break;
        }
    }
    let Some(best) = best else { return Ok(()) };

    #[allow(clippy::single_match_else)] // the `None` arm is the long one
    let cluster = match best.cluster_id {
        Some(id) => id,
        None => {
            let id = Uuid::from(Ulid::generate());
            let doc = sqlx::query_scalar!(
                "UPDATE items SET cluster_id = $3, doc = jsonb_set(doc, '{cluster_id}', to_jsonb($4::text))
                 WHERE id = $1 AND published_at = $2
                 RETURNING doc",
                best.id,
                best.published_at,
                id,
                Ulid::from(id).to_string(),
            )
            .fetch_one(&mut **tx)
            .await?;
            sqlx::query!(
                "INSERT INTO outbox (item_id, subject, msg_id, payload, published_at)
                 VALUES ($1, 'cluster', $2, $3, now())",
                best.id,
                format!("cluster-{}-{}", Ulid::from(best.id), Ulid::from(id)),
                doc,
            )
            .execute(&mut **tx)
            .await?;
            id
        }
    };
    let existing = sqlx::query_scalar!("SELECT item_count FROM clusters WHERE id = $1", cluster)
        .fetch_optional(&mut **tx)
        .await?
        .unwrap_or(1);
    let others = existing.clamp(0, 5);
    #[allow(clippy::cast_precision_loss)]
    let boost = params.boost * others as f32 / 5.0;
    item.importance = Importance::clamped(f32::from(item.importance) + boost);
    item.cluster_id = Some(Ulid::from(cluster));
    Ok(())
}

/// Stores a new item's key terms and refreshes its cluster's statistics (after the insert).
pub(crate) async fn after_insert(
    tx: &mut Transaction<'_, Postgres>,
    item: &Item,
    terms: &[String],
    clustered: bool,
) -> Result<(), StorageError> {
    if !terms.is_empty() {
        sqlx::query!(
            "INSERT INTO item_terms (item_id, published_at, term)
             SELECT $1, $2, unnest($3::text[])
             ON CONFLICT DO NOTHING",
            Uuid::from(item.id),
            item.published_at,
            terms,
        )
        .execute(&mut **tx)
        .await?;
    }
    if clustered && let Some(cluster) = item.cluster_id {
        refresh(tx, Uuid::from(cluster), false).await?;
    }
    Ok(())
}

/// Recomputes one cluster's statistics from its items.
/// With `release_singletons`, a cluster left with fewer than two items (after members moved
/// away during re-enrichment) is deleted and its last member released.
pub(crate) async fn refresh(
    tx: &mut Transaction<'_, Postgres>,
    cluster: Uuid,
    release_singletons: bool,
) -> Result<(), StorageError> {
    sqlx::query!(
        "INSERT INTO clusters (id, first_published_at, last_published_at, item_count, source_count,
                               lead_item_id, title, category, country, top_importance)
         SELECT $1, min(published_at), max(published_at), count(*)::int, count(DISTINCT source_id)::int,
                (array_agg(id ORDER BY importance DESC, published_at))[1],
                (array_agg(title ORDER BY importance DESC, published_at))[1],
                mode() WITHIN GROUP (ORDER BY category),
                mode() WITHIN GROUP (ORDER BY country),
                max(importance)
         FROM items WHERE cluster_id = $1
         HAVING count(*) > 1
         ON CONFLICT (id) DO UPDATE SET
             updated_at = now(),
             first_published_at = EXCLUDED.first_published_at,
             last_published_at = EXCLUDED.last_published_at,
             item_count = EXCLUDED.item_count,
             source_count = EXCLUDED.source_count,
             lead_item_id = EXCLUDED.lead_item_id,
             title = EXCLUDED.title,
             category = EXCLUDED.category,
             country = EXCLUDED.country,
             top_importance = EXCLUDED.top_importance",
        cluster
    )
    .execute(&mut **tx)
    .await?;
    if !release_singletons {
        return Ok(());
    }
    // A story with fewer than two items is no story: drop it and release a lone member.
    let remaining = sqlx::query_scalar!(
        r#"SELECT count(*) AS "n!" FROM items WHERE cluster_id = $1"#,
        cluster
    )
    .fetch_one(&mut **tx)
    .await?;
    if remaining < 2 {
        sqlx::query!("DELETE FROM clusters WHERE id = $1", cluster)
            .execute(&mut **tx)
            .await?;
        sqlx::query!(
            "UPDATE items SET cluster_id = NULL, doc = doc - 'cluster_id' WHERE cluster_id = $1",
            cluster
        )
        .execute(&mut **tx)
        .await?;
    }
    Ok(())
}

/// Removes all clusters and key terms (before rebuilding them with `items reenrich --recluster`).
pub async fn reset_clusters(pool: &sqlx::PgPool) -> Result<u64, StorageError> {
    let mut tx = pool.begin().await?;
    let released = sqlx::query!(
        "UPDATE items SET cluster_id = NULL, doc = doc - 'cluster_id' WHERE cluster_id IS NOT NULL"
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    sqlx::query!("TRUNCATE clusters, item_terms")
        .execute(&mut *tx)
        .await?;
    tx.commit().await?;
    Ok(released)
}

/// One cluster's summary.
pub async fn get_cluster(
    pool: &sqlx::PgPool,
    id: Ulid,
) -> Result<Option<ClusterRow>, StorageError> {
    let row = sqlx::query!(
        "SELECT id, item_count, source_count, lead_item_id, title, category, country,
                first_published_at, last_published_at, top_importance
         FROM clusters WHERE id = $1",
        Uuid::from(id)
    )
    .fetch_optional(pool)
    .await?;
    Ok(row.map(|r| ClusterRow {
        id: Ulid::from(r.id),
        item_count: r.item_count,
        source_count: r.source_count,
        lead_item_id: Ulid::from(r.lead_item_id),
        title: r.title,
        category: r.category,
        country: r.country,
        first_published_at: r.first_published_at,
        last_published_at: r.last_published_at,
        top_importance: r.top_importance,
    }))
}

/// Items of a cluster, most important first.
pub async fn cluster_items(
    pool: &sqlx::PgPool,
    id: Ulid,
    limit: i64,
) -> Result<Vec<Item>, StorageError> {
    let docs = sqlx::query_scalar!(
        "SELECT doc FROM items WHERE cluster_id = $1 ORDER BY importance DESC, published_at DESC LIMIT $2",
        Uuid::from(id),
        limit
    )
    .fetch_all(pool)
    .await?;
    docs.into_iter()
        .map(|d| serde_json::from_value(d).map_err(StorageError::from))
        .collect()
}
