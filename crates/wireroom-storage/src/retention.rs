//! Data retention storage (ADR-0017): settings and their audit log, size measurement, previews,
//! batched deletion per [`RetentionTarget`], the search-deletion queue and daily counters.
//!
//! Every delete is bounded (`LIMIT batch`) so a run never holds long locks; callers loop.
//! Deleted item ids are queued in `search_deletions` by the same statement, so search never keeps
//! documents of items Postgres no longer has.

use std::collections::BTreeMap;

use sqlx::PgPool;
use time::OffsetDateTime;
use uuid::Uuid;
use wireroom_core::retention::STALE_ACTIVE_EVENT_SECS;
use wireroom_core::{Policies, RetentionSettings, RetentionTarget, TargetMeasure};

use crate::StorageError;

/// Session advisory-lock key held by the running retention job.
const LOCK_KEY: i64 = 0x7769_7265_7265_746e; // "wireretn"

/// News newer than this (by ingestion) is never deleted, so the daily counters see it first.
const MIN_INGEST_AGE_SECS: f64 = 300.0;

#[allow(clippy::cast_precision_loss)] // retention times are far below 2^52 seconds
fn secs(keep: u64) -> f64 {
    keep as f64
}

fn to_u64(v: i64) -> u64 {
    u64::try_from(v).unwrap_or(0)
}

fn to_i64(v: u64) -> i64 {
    i64::try_from(v).unwrap_or(i64::MAX)
}

// ------------------------------------------------------------------------------------ settings

/// Current settings: stored overrides on top of `defaults`.
pub async fn load_settings(
    pool: &PgPool,
    defaults: &RetentionSettings,
) -> Result<RetentionSettings, StorageError> {
    let mut settings = defaults.clone();
    let rows = sqlx::query!("SELECT target, keep_for_secs FROM retention_policies")
        .fetch_all(pool)
        .await?;
    for row in rows {
        // Rows of targets this build does not know (newer schema) are ignored.
        if let Ok(target) = row.target.parse::<RetentionTarget>() {
            settings
                .policies
                .insert(target, row.keep_for_secs.map(to_u64));
        }
    }
    if let Some(row) =
        sqlx::query!("SELECT paused, quota_bytes, pressure_pct FROM retention_settings")
            .fetch_optional(pool)
            .await?
    {
        settings.paused = row.paused;
        settings.quota_bytes = row.quota_bytes.map(to_u64);
        settings.pressure_pct = u8::try_from(row.pressure_pct).unwrap_or(defaults.pressure_pct);
    }
    Ok(settings)
}

/// One recorded settings change.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct SettingsChange {
    /// When.
    #[serde(with = "time::serde::rfc3339")]
    pub at: OffsetDateTime,
    /// Field (`policies.news`, `paused`, ...).
    pub field: String,
    /// Previous value.
    pub old_value: Option<String>,
    /// New value.
    pub new_value: Option<String>,
    /// Who made it (client address).
    pub client: Option<String>,
}

fn keep_text(keep: Option<u64>) -> String {
    wireroom_core::retention::format_keep(keep)
}

/// Stores `new` (already validated) as the current settings and logs every changed field.
/// Returns the number of changed fields.
pub async fn save_settings(
    pool: &PgPool,
    current: &RetentionSettings,
    new: &RetentionSettings,
    client: Option<&str>,
) -> Result<usize, StorageError> {
    let mut changes: Vec<(String, Option<String>, Option<String>)> = Vec::new();
    let mut tx = pool.begin().await?;
    for target in RetentionTarget::ALL {
        let old = current.policies.get(&target).copied().flatten();
        let Some(&keep) = new.policies.get(&target) else {
            continue;
        };
        if current.policies.get(&target) == Some(&keep) {
            continue;
        }
        sqlx::query!(
            "INSERT INTO retention_policies (target, keep_for_secs) VALUES ($1, $2)
             ON CONFLICT (target) DO UPDATE
               SET keep_for_secs = EXCLUDED.keep_for_secs, updated_at = now()",
            target.as_str(),
            keep.map(to_i64)
        )
        .execute(&mut *tx)
        .await?;
        changes.push((
            format!("policies.{target}"),
            Some(keep_text(old)),
            Some(keep_text(keep)),
        ));
    }
    if current.paused != new.paused {
        changes.push((
            "paused".into(),
            Some(current.paused.to_string()),
            Some(new.paused.to_string()),
        ));
    }
    if current.quota_bytes != new.quota_bytes {
        changes.push((
            "quota_bytes".into(),
            current.quota_bytes.map(|q| q.to_string()),
            new.quota_bytes.map(|q| q.to_string()),
        ));
    }
    if current.pressure_pct != new.pressure_pct {
        changes.push((
            "pressure_pct".into(),
            Some(current.pressure_pct.to_string()),
            Some(new.pressure_pct.to_string()),
        ));
    }
    sqlx::query!(
        "INSERT INTO retention_settings (id, paused, quota_bytes, pressure_pct)
         VALUES (true, $1, $2, $3)
         ON CONFLICT (id) DO UPDATE SET paused = EXCLUDED.paused,
             quota_bytes = EXCLUDED.quota_bytes, pressure_pct = EXCLUDED.pressure_pct,
             updated_at = now()",
        new.paused,
        new.quota_bytes.map(to_i64),
        i16::from(new.pressure_pct)
    )
    .execute(&mut *tx)
    .await?;
    for (field, old, new) in &changes {
        sqlx::query!(
            "INSERT INTO retention_changes (field, old_value, new_value, client)
             VALUES ($1, $2, $3, $4)",
            field,
            old.as_deref(),
            new.as_deref(),
            client
        )
        .execute(&mut *tx)
        .await?;
    }
    tx.commit().await?;
    Ok(changes.len())
}

/// Most recent settings changes, newest first.
pub async fn recent_changes(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<SettingsChange>, StorageError> {
    Ok(sqlx::query_as!(
        SettingsChange,
        "SELECT at, field, old_value, new_value, client FROM retention_changes
         ORDER BY id DESC LIMIT $1",
        limit
    )
    .fetch_all(pool)
    .await?)
}

// ------------------------------------------------------------------------------------- runs

/// What one retention run did.
#[derive(Debug, Clone, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct RunRecord {
    /// Start.
    #[serde(with = "time::serde::rfc3339")]
    pub started_at: OffsetDateTime,
    /// End.
    #[serde(with = "time::serde::rfc3339")]
    pub finished_at: OffsetDateTime,
    /// `schedule` or `manual`.
    pub trigger: String,
    /// Whether deletion was paused.
    pub paused: bool,
    /// Whether storage pressure shortened retention.
    pub pressure: bool,
    /// Database size at the start of the run.
    pub db_bytes: u64,
    /// Rows (or chunks, for candles) deleted per target, plus `clusters`, `search_documents`
    /// and `daily_stats_rows` (counters added).
    pub deleted: BTreeMap<String, u64>,
    /// First error, if the run stopped early.
    pub error: Option<String>,
}

/// Stores a run and trims the history to the newest 2,000 runs.
pub async fn record_run(pool: &PgPool, run: &RunRecord) -> Result<(), StorageError> {
    sqlx::query!(
        "INSERT INTO retention_runs (started_at, finished_at, trigger, paused, pressure, db_bytes,
             deleted, error)
         VALUES ($1, $2, $3, $4, $5, $6, $7, $8)",
        run.started_at,
        run.finished_at,
        run.trigger,
        run.paused,
        run.pressure,
        to_i64(run.db_bytes),
        serde_json::to_value(&run.deleted)?,
        run.error
    )
    .execute(pool)
    .await?;
    sqlx::query!(
        "DELETE FROM retention_runs WHERE id < (SELECT min(id) FROM
             (SELECT id FROM retention_runs ORDER BY id DESC LIMIT 2000) newest)"
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Most recent runs, newest first.
pub async fn recent_runs(pool: &PgPool, limit: i64) -> Result<Vec<RunRecord>, StorageError> {
    let rows = sqlx::query!(
        "SELECT started_at, finished_at, trigger, paused, pressure, db_bytes, deleted, error
         FROM retention_runs ORDER BY id DESC LIMIT $1",
        limit
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|r| {
            Ok(RunRecord {
                started_at: r.started_at,
                finished_at: r.finished_at,
                trigger: r.trigger,
                paused: r.paused,
                pressure: r.pressure,
                db_bytes: to_u64(r.db_bytes),
                deleted: serde_json::from_value(r.deleted)?,
                error: r.error,
            })
        })
        .collect()
}

/// Exclusive right to run retention, held on one connection (session advisory lock).
pub struct RetentionLock {
    conn: sqlx::pool::PoolConnection<sqlx::Postgres>,
}

impl RetentionLock {
    /// Takes the lock, or returns `None` if another run holds it.
    pub async fn try_acquire(pool: &PgPool) -> Result<Option<Self>, StorageError> {
        let mut conn = pool.acquire().await?;
        let locked =
            sqlx::query_scalar!(r#"SELECT pg_try_advisory_lock($1) AS "locked!""#, LOCK_KEY)
                .fetch_one(&mut *conn)
                .await?;
        Ok(locked.then_some(Self { conn }))
    }

    /// Releases the lock.
    pub async fn release(mut self) -> Result<(), StorageError> {
        sqlx::query_scalar!(r#"SELECT pg_advisory_unlock($1) AS "unlocked!""#, LOCK_KEY)
            .fetch_one(&mut *self.conn)
            .await?;
        Ok(())
    }
}

// ---------------------------------------------------------------------------------- storage

/// Size of the database in bytes (what hosted plans count against their quota).
pub async fn database_bytes(pool: &PgPool) -> Result<u64, StorageError> {
    let bytes = sqlx::query_scalar!(r#"SELECT pg_database_size(current_database()) AS "bytes!""#)
        .fetch_one(pool)
        .await?;
    Ok(to_u64(bytes))
}

/// Total size (data + indexes + TOAST) of each table, largest first. Hypertables and continuous
/// aggregates are reported under their own names with all their chunks.
pub async fn table_sizes(pool: &PgPool) -> Result<Vec<(String, u64)>, StorageError> {
    let mut sizes: BTreeMap<String, u64> = sqlx::query!(
        r#"SELECT c.relname AS "name!", pg_total_relation_size(c.oid) AS "bytes!"
           FROM pg_class c JOIN pg_namespace n ON n.oid = c.relnamespace
           WHERE n.nspname = 'public' AND c.relkind IN ('r', 'p')"#
    )
    .fetch_all(pool)
    .await?
    .into_iter()
    .map(|r| (r.name, to_u64(r.bytes)))
    .collect();
    let hyper = sqlx::query!(
        r#"SELECT coalesce(ca.view_name::text, h.hypertable_name::text) AS "name!",
                  coalesce(hypertable_size(format('%I.%I', h.hypertable_schema,
                      h.hypertable_name)::regclass), 0) AS "bytes!"
           FROM timescaledb_information.hypertables h
           LEFT JOIN timescaledb_information.continuous_aggregates ca
             ON ca.materialization_hypertable_schema = h.hypertable_schema
            AND ca.materialization_hypertable_name = h.hypertable_name"#
    )
    .fetch_all(pool)
    .await?;
    for row in hyper {
        sizes.insert(row.name, to_u64(row.bytes));
    }
    let mut sizes: Vec<(String, u64)> = sizes.into_iter().collect();
    sizes.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
    Ok(sizes)
}

const CANDLE_VIEWS: [&str; 4] = ["quotes_1m", "quotes_5m", "quotes_1h", "quotes_1d"];

/// Rows, attributed bytes and daily growth of every target.
#[allow(clippy::too_many_lines)] // two counting queries and one measure per target
pub async fn measure(pool: &PgPool) -> Result<Vec<TargetMeasure>, StorageError> {
    let sizes: BTreeMap<String, u64> = table_sizes(pool).await?.into_iter().collect();
    let size = |name: &str| sizes.get(name).copied().unwrap_or(0);
    let items = sqlx::query!(
        r#"SELECT
             count(*) AS "all!",
             count(*) FILTER (WHERE item_type <> 'event') AS "news!",
             count(*) FILTER (WHERE item_type <> 'event'
                 AND ingested_at > now() - interval '1 day') AS "news_day!",
             count(*) FILTER (WHERE event_kind = 'flight') AS "flights!",
             count(*) FILTER (WHERE event_kind = 'flight'
                 AND ingested_at > now() - interval '1 day') AS "flights_day!",
             count(*) FILTER (WHERE item_type = 'event'
                 AND event_kind IS DISTINCT FROM 'flight') AS "events!",
             count(*) FILTER (WHERE item_type = 'event' AND event_kind IS DISTINCT FROM 'flight'
                 AND ingested_at > now() - interval '1 day') AS "events_day!"
           FROM items"#
    )
    .fetch_one(pool)
    .await?;
    let other = sqlx::query!(
        r#"SELECT
             (SELECT count(*) FROM quotes) AS "ticks!",
             (SELECT count(*) FROM quotes WHERE ts > now() - interval '1 day') AS "ticks_day!",
             (SELECT count(*) FROM quotes_1m) + (SELECT count(*) FROM quotes_5m)
               + (SELECT count(*) FROM quotes_1h) + (SELECT count(*) FROM quotes_1d)
               AS "candles!",
             (SELECT count(*) FROM quotes_1m WHERE bucket > now() - interval '1 day')
               + (SELECT count(*) FROM quotes_5m WHERE bucket > now() - interval '1 day')
               + (SELECT count(*) FROM quotes_1h WHERE bucket > now() - interval '1 day')
               + (SELECT count(*) FROM quotes_1d WHERE bucket > now() - interval '1 day')
               AS "candles_day!",
             (SELECT count(*) FROM item_keys WHERE orphaned_at IS NOT NULL) AS "keys!",
             (SELECT count(*) FROM item_keys
               WHERE orphaned_at > now() - interval '1 day') AS "keys_day!",
             (SELECT count(*) FROM item_keys) AS "all_keys!",
             (SELECT count(*) FROM outbox) AS "outbox!",
             (SELECT count(*) FROM outbox
               WHERE created_at > now() - interval '1 day') AS "outbox_day!",
             (SELECT count(*) FROM daily_stats) AS "stats!",
             (SELECT count(*) FROM daily_stats
               WHERE day >= (now() - interval '1 day')::date) AS "stats_day!""#
    )
    .fetch_one(pool)
    .await?;

    let items_bytes = size("items");
    let share = |rows: i64, of: i64, bytes: u64| -> u64 {
        if of <= 0 {
            0
        } else {
            u64::try_from(u128::from(bytes) * u128::from(to_u64(rows)) / u128::from(to_u64(of)))
                .unwrap_or(u64::MAX)
        }
    };
    let candle_bytes: u64 = CANDLE_VIEWS.iter().map(|v| size(v)).sum();
    let m = |target, rows: i64, bytes, per_day: i64| TargetMeasure {
        target,
        rows: to_u64(rows),
        bytes,
        rows_per_day: to_u64(per_day),
    };
    Ok(vec![
        m(
            RetentionTarget::News,
            items.news,
            share(items.news, items.all, items_bytes) + size("item_terms") + size("clusters"),
            items.news_day,
        ),
        m(
            RetentionTarget::Flights,
            items.flights,
            share(items.flights, items.all, items_bytes),
            items.flights_day,
        ),
        m(
            RetentionTarget::Events,
            items.events,
            share(items.events, items.all, items_bytes),
            items.events_day,
        ),
        m(
            RetentionTarget::QuoteTicks,
            other.ticks,
            size("quotes"),
            other.ticks_day,
        ),
        m(
            RetentionTarget::Candles,
            other.candles,
            candle_bytes,
            other.candles_day,
        ),
        m(
            RetentionTarget::DedupeKeys,
            other.keys,
            share(other.keys, other.all_keys, size("item_keys")),
            other.keys_day,
        ),
        m(
            RetentionTarget::Outbox,
            other.outbox,
            size("outbox"),
            other.outbox_day,
        ),
        m(
            RetentionTarget::DailyStats,
            other.stats,
            size("daily_stats"),
            other.stats_day,
        ),
    ])
}

/// Rows each target would lose under `policies` right now (candles: rows older than the cut-off).
pub async fn count_expired(
    pool: &PgPool,
    policies: &Policies,
) -> Result<BTreeMap<RetentionTarget, u64>, StorageError> {
    // `None` = forever: a NULL cut-off matches nothing.
    let keep = |t: RetentionTarget| policies.get(&t).copied().flatten().map(secs);
    let items = sqlx::query!(
        r#"SELECT
             count(*) FILTER (WHERE item_type <> 'event'
                 AND published_at < now() - make_interval(secs => $1::float8)
                 AND ingested_at < now() - make_interval(secs => $4::float8)) AS "news!",
             count(*) FILTER (WHERE item_type = 'event' AND event_kind = 'flight'
                 AND updated_at < now() - make_interval(secs => $2::float8)) AS "flights!",
             count(*) FILTER (WHERE item_type = 'event' AND event_kind IS DISTINCT FROM 'flight'
                 AND updated_at < now() - make_interval(secs => $3::float8)
                 AND (event_ends_at IS NULL OR event_ends_at < now() - make_interval(secs => $3::float8))
                 AND (event_status IS DISTINCT FROM 'active' OR event_ends_at IS NOT NULL
                      OR updated_at < now() - make_interval(secs => greatest($3::float8, $5::float8))))
               AS "events!"
           FROM items"#,
        keep(RetentionTarget::News),
        keep(RetentionTarget::Flights),
        keep(RetentionTarget::Events),
        MIN_INGEST_AGE_SECS,
        secs(STALE_ACTIVE_EVENT_SECS),
    )
    .fetch_one(pool)
    .await?;
    let other = sqlx::query!(
        r#"SELECT
             (SELECT count(*) FROM quotes
               WHERE ts < now() - make_interval(secs => $1::float8)) AS "ticks!",
             (SELECT count(*) FROM quotes_1m WHERE bucket < now() - make_interval(secs => $2::float8))
               + (SELECT count(*) FROM quotes_5m WHERE bucket < now() - make_interval(secs => $2::float8))
               + (SELECT count(*) FROM quotes_1h WHERE bucket < now() - make_interval(secs => $2::float8))
               + (SELECT count(*) FROM quotes_1d WHERE bucket < now() - make_interval(secs => $2::float8))
               AS "candles!",
             (SELECT count(*) FROM item_keys
               WHERE orphaned_at < now() - make_interval(secs => $3::float8)) AS "keys!",
             (SELECT count(*) FROM outbox
               WHERE published_at < now() - make_interval(secs => $4::float8)
                 AND indexed_at < now() - make_interval(secs => $4::float8)) AS "outbox!",
             (SELECT count(*) FROM daily_stats
               WHERE day < (now() - make_interval(secs => $5::float8))::date) AS "stats!""#,
        keep(RetentionTarget::QuoteTicks),
        keep(RetentionTarget::Candles),
        keep(RetentionTarget::DedupeKeys),
        keep(RetentionTarget::Outbox),
        keep(RetentionTarget::DailyStats),
    )
    .fetch_one(pool)
    .await?;
    Ok(BTreeMap::from([
        (RetentionTarget::News, to_u64(items.news)),
        (RetentionTarget::Flights, to_u64(items.flights)),
        (RetentionTarget::Events, to_u64(items.events)),
        (RetentionTarget::QuoteTicks, to_u64(other.ticks)),
        (RetentionTarget::Candles, to_u64(other.candles)),
        (RetentionTarget::DedupeKeys, to_u64(other.keys)),
        (RetentionTarget::Outbox, to_u64(other.outbox)),
        (RetentionTarget::DailyStats, to_u64(other.stats)),
    ]))
}

// ---------------------------------------------------------------------------------- pruning

/// Deletes one batch of news older than `keep` seconds (with story terms, search queue entries
/// and orphaned dedupe keys). Returns rows deleted.
pub async fn prune_news(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    let n = sqlx::query_scalar!(
        r#"WITH doomed AS (
             SELECT id, published_at FROM items
             WHERE item_type <> 'event'
               AND published_at < now() - make_interval(secs => $1::float8)
               AND ingested_at < now() - make_interval(secs => $3::float8)
             LIMIT $2),
           gone AS (
             DELETE FROM items i USING doomed d
             WHERE i.id = d.id AND i.published_at = d.published_at RETURNING i.id),
           terms AS (DELETE FROM item_terms t USING gone g WHERE t.item_id = g.id),
           keys AS (UPDATE item_keys k SET orphaned_at = now() FROM gone g WHERE k.item_id = g.id),
           queued AS (INSERT INTO search_deletions (item_id) SELECT id FROM gone
                      ON CONFLICT DO NOTHING)
           SELECT count(*) AS "count!" FROM gone"#,
        secs(keep),
        i64::from(batch),
        MIN_INGEST_AGE_SECS
    )
    .fetch_one(pool)
    .await?;
    Ok(to_u64(n))
}

/// Deletes one batch of story clusters whose newest item is older than `keep` seconds.
pub async fn prune_clusters(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    Ok(sqlx::query!(
        "DELETE FROM clusters WHERE id IN (
             SELECT id FROM clusters
             WHERE last_published_at < now() - make_interval(secs => $1::float8) LIMIT $2)",
        secs(keep),
        i64::from(batch)
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// Deletes one batch of aircraft not updated for `keep` seconds, with their dedupe keys (an
/// aircraft seen again is a new sighting).
pub async fn prune_flights(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    let n = sqlx::query_scalar!(
        r#"WITH doomed AS (
             SELECT id, published_at FROM items
             WHERE item_type = 'event' AND event_kind = 'flight'
               AND updated_at < now() - make_interval(secs => $1::float8)
             LIMIT $2),
           gone AS (
             DELETE FROM items i USING doomed d
             WHERE i.id = d.id AND i.published_at = d.published_at RETURNING i.id),
           keys AS (DELETE FROM item_keys k USING gone g WHERE k.item_id = g.id),
           queued AS (INSERT INTO search_deletions (item_id) SELECT id FROM gone
                      ON CONFLICT DO NOTHING)
           SELECT count(*) AS "count!" FROM gone"#,
        secs(keep),
        i64::from(batch)
    )
    .fetch_one(pool)
    .await?;
    Ok(to_u64(n))
}

/// Deletes one batch of events (other than flights) that are over and were last updated more
/// than `keep` seconds ago. Events still reported active (without an end time) are kept until
/// [`STALE_ACTIVE_EVENT_SECS`] after their last update.
pub async fn prune_events(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    let n = sqlx::query_scalar!(
        r#"WITH doomed AS (
             SELECT id, published_at FROM items
             WHERE item_type = 'event' AND event_kind IS DISTINCT FROM 'flight'
               AND updated_at < now() - make_interval(secs => $1::float8)
               AND (event_ends_at IS NULL OR event_ends_at < now() - make_interval(secs => $1::float8))
               AND (event_status IS DISTINCT FROM 'active' OR event_ends_at IS NOT NULL
                    OR updated_at < now() - make_interval(secs => greatest($1::float8, $3::float8)))
             LIMIT $2),
           gone AS (
             DELETE FROM items i USING doomed d
             WHERE i.id = d.id AND i.published_at = d.published_at RETURNING i.id),
           keys AS (UPDATE item_keys k SET orphaned_at = now() FROM gone g WHERE k.item_id = g.id),
           queued AS (INSERT INTO search_deletions (item_id) SELECT id FROM gone
                      ON CONFLICT DO NOTHING)
           SELECT count(*) AS "count!" FROM gone"#,
        secs(keep),
        i64::from(batch),
        secs(STALE_ACTIVE_EVENT_SECS)
    )
    .fetch_one(pool)
    .await?;
    Ok(to_u64(n))
}

/// Deletes quote ticks older than `keep` seconds: whole chunks first, then (for retention within
/// the uncompressed week) one batch of remaining rows. Returns rows deleted (counted first).
pub async fn prune_quote_ticks(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    let expired = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM quotes
           WHERE ts < now() - make_interval(secs => $1::float8)"#,
        secs(keep)
    )
    .fetch_one(pool)
    .await?;
    if expired == 0 {
        return Ok(0);
    }
    sqlx::query_scalar!(
        r#"SELECT drop_chunks('quotes', older_than => now() - make_interval(secs => $1::float8))::text
             AS "chunk!""#,
        secs(keep)
    )
    .fetch_all(pool)
    .await?;
    // Compressed chunks (older than 7 days) are only dropped whole; rows of the chunk spanning
    // the cut-off wait for the next run once it is entirely older.
    if keep <= 7 * 86_400 {
        sqlx::query!(
            "DELETE FROM quotes q USING (
                 SELECT symbol, ts FROM quotes
                 WHERE ts < now() - make_interval(secs => $1::float8) LIMIT $2) d
             WHERE q.symbol = d.symbol AND q.ts = d.ts",
            secs(keep),
            i64::from(batch)
        )
        .execute(pool)
        .await?;
    }
    let left = sqlx::query_scalar!(
        r#"SELECT count(*) AS "count!" FROM quotes
           WHERE ts < now() - make_interval(secs => $1::float8)"#,
        secs(keep)
    )
    .fetch_one(pool)
    .await?;
    Ok(to_u64(expired - left))
}

/// Drops candle chunks older than `keep` seconds from every candle view. Returns rows removed.
pub async fn prune_candles(pool: &PgPool, keep: u64) -> Result<u64, StorageError> {
    let before = candle_rows_older(pool, keep).await?;
    if before == 0 {
        return Ok(0);
    }
    for view in CANDLE_VIEWS {
        sqlx::query_scalar!(
            r#"SELECT drop_chunks($1::text::regclass,
                   older_than => now() - make_interval(secs => $2::float8))::text AS "chunk!""#,
            view,
            secs(keep)
        )
        .fetch_all(pool)
        .await?;
    }
    Ok(before.saturating_sub(candle_rows_older(pool, keep).await?))
}

async fn candle_rows_older(pool: &PgPool, keep: u64) -> Result<u64, StorageError> {
    let n = sqlx::query_scalar!(
        r#"SELECT
             (SELECT count(*) FROM quotes_1m WHERE bucket < now() - make_interval(secs => $1::float8))
           + (SELECT count(*) FROM quotes_5m WHERE bucket < now() - make_interval(secs => $1::float8))
           + (SELECT count(*) FROM quotes_1h WHERE bucket < now() - make_interval(secs => $1::float8))
           + (SELECT count(*) FROM quotes_1d WHERE bucket < now() - make_interval(secs => $1::float8))
             AS "count!""#,
        secs(keep)
    )
    .fetch_one(pool)
    .await?;
    Ok(to_u64(n))
}

/// Deletes one batch of dedupe keys whose item was deleted more than `keep` seconds ago.
pub async fn prune_dedupe_keys(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    Ok(sqlx::query!(
        "DELETE FROM item_keys WHERE key IN (
             SELECT key FROM item_keys
             WHERE orphaned_at < now() - make_interval(secs => $1::float8) LIMIT $2)",
        secs(keep),
        i64::from(batch)
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// Deletes one batch of outbox rows relayed and indexed more than `keep` seconds ago.
pub async fn prune_outbox(pool: &PgPool, keep: u64, batch: u32) -> Result<u64, StorageError> {
    Ok(sqlx::query!(
        "DELETE FROM outbox WHERE id IN (
             SELECT id FROM outbox
             WHERE published_at < now() - make_interval(secs => $1::float8)
               AND indexed_at < now() - make_interval(secs => $1::float8)
             LIMIT $2)",
        secs(keep),
        i64::from(batch)
    )
    .execute(pool)
    .await?
    .rows_affected())
}

/// Deletes daily counters of days older than `keep` seconds.
pub async fn prune_daily_stats(pool: &PgPool, keep: u64) -> Result<u64, StorageError> {
    Ok(sqlx::query!(
        "DELETE FROM daily_stats WHERE day < (now() - make_interval(secs => $1::float8))::date",
        secs(keep)
    )
    .execute(pool)
    .await?
    .rows_affected())
}

// ------------------------------------------------------------------------- search deletions

/// Up to `limit` item ids whose search documents still have to be deleted, oldest first.
pub async fn pending_search_deletions(
    pool: &PgPool,
    limit: i64,
) -> Result<Vec<ulid::Ulid>, StorageError> {
    let ids = sqlx::query_scalar!(
        "SELECT item_id FROM search_deletions ORDER BY queued_at LIMIT $1",
        limit
    )
    .fetch_all(pool)
    .await?;
    Ok(ids.into_iter().map(ulid::Ulid::from).collect())
}

/// Marks search deletions as done.
pub async fn ack_search_deletions(pool: &PgPool, ids: &[ulid::Ulid]) -> Result<(), StorageError> {
    let ids: Vec<Uuid> = ids.iter().copied().map(Uuid::from).collect();
    sqlx::query!("DELETE FROM search_deletions WHERE item_id = ANY($1)", &ids)
        .execute(pool)
        .await?;
    Ok(())
}

// ------------------------------------------------------------------------------ daily stats

/// Adds items ingested since the last call (up to two minutes ago) to the daily counters.
/// Returns how many items were counted.
pub async fn rollup_daily_stats(pool: &PgPool) -> Result<u64, StorageError> {
    let mut tx = pool.begin().await?;
    sqlx::query!(
        "INSERT INTO settings (key, value) VALUES ('stats.ingested_through', '1970-01-01T00:00:00Z')
         ON CONFLICT (key) DO NOTHING"
    )
    .execute(&mut *tx)
    .await?;
    let window = sqlx::query!(
        r#"SELECT value::timestamptz AS "from!", now() - interval '2 minutes' AS "to!"
           FROM settings WHERE key = 'stats.ingested_through' FOR UPDATE"#
    )
    .fetch_one(&mut *tx)
    .await?;
    if window.from >= window.to {
        return Ok(0);
    }
    let counted = sqlx::query_scalar!(
        r#"WITH src AS (
             SELECT (published_at AT TIME ZONE 'UTC')::date AS day, item_type,
                    coalesce(country, '') AS country, coalesce(category, '') AS category,
                    count(*)::int AS items,
                    (count(*) FILTER (WHERE sentiment < -0.25))::int AS negative,
                    coalesce(sum(sentiment), 0)::float8 AS sentiment_sum,
                    count(sentiment)::int AS sentiment_n,
                    sum(importance)::float8 AS importance_sum
             FROM items
             WHERE item_type <> 'event' AND ingested_at >= $1 AND ingested_at < $2
             GROUP BY 1, 2, 3, 4),
           ins AS (
             INSERT INTO daily_stats (day, item_type, country, category, items, negative,
                 sentiment_sum, sentiment_n, importance_sum)
             SELECT day, item_type, country, category, items, negative, sentiment_sum,
                    sentiment_n, importance_sum FROM src
             ON CONFLICT (day, item_type, country, category) DO UPDATE SET
                 items = daily_stats.items + EXCLUDED.items,
                 negative = daily_stats.negative + EXCLUDED.negative,
                 sentiment_sum = daily_stats.sentiment_sum + EXCLUDED.sentiment_sum,
                 sentiment_n = daily_stats.sentiment_n + EXCLUDED.sentiment_n,
                 importance_sum = daily_stats.importance_sum + EXCLUDED.importance_sum)
           SELECT coalesce(sum(items), 0)::bigint AS "count!" FROM src"#,
        window.from,
        window.to
    )
    .fetch_one(&mut *tx)
    .await?;
    sqlx::query!(
        "UPDATE settings SET value = $1::timestamptz::text, updated_at = now()
         WHERE key = 'stats.ingested_through'",
        window.to
    )
    .execute(&mut *tx)
    .await?;
    tx.commit().await?;
    Ok(to_u64(counted))
}

/// Daily counters of one day.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct DailyStat {
    /// Item type.
    pub item_type: String,
    /// Country code (`""` = unknown).
    pub country: String,
    /// Category (`""` = none).
    pub category: String,
    /// Items.
    pub items: i32,
    /// Items with sentiment below -0.25.
    pub negative: i32,
}

/// Counters of `day`.
pub async fn daily_stats(pool: &PgPool, day: time::Date) -> Result<Vec<DailyStat>, StorageError> {
    Ok(sqlx::query_as!(
        DailyStat,
        "SELECT item_type, country, category, items, negative FROM daily_stats WHERE day = $1
         ORDER BY item_type, country, category",
        day
    )
    .fetch_all(pool)
    .await?)
}
