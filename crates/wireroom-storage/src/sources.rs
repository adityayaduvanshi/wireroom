//! Source registry mirror, poll leases and per-source health.

use std::time::Duration;

use sqlx::PgPool;
use time::OffsetDateTime;

use crate::StorageError;

/// A source definition to mirror into the `sources` table.
#[derive(Debug, Clone)]
pub struct SourceRecord {
    /// Source id.
    pub id: String,
    /// Adapter type (`rss`, ...).
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Publisher domain.
    pub domain: Option<String>,
    /// Primary URL.
    pub url: Option<String>,
    /// Whether it should be polled.
    pub enabled: bool,
    /// Full definition as JSON.
    pub definition: serde_json::Value,
    /// Hash of the definition, to detect changes.
    pub config_hash: String,
    /// Initial polling interval for newly added sources.
    pub initial_interval: Duration,
}

/// Counts from [`sync_sources`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct SourceSyncReport {
    /// New sources.
    pub added: u64,
    /// Sources whose definition changed.
    pub changed: u64,
    /// Sources no longer defined (marked removed, not polled).
    pub removed: u64,
}

fn millis(d: Duration) -> i64 {
    i64::try_from(d.as_millis()).unwrap_or(i64::MAX)
}

fn secs(d: Duration) -> f64 {
    d.as_secs_f64()
}

/// Upserts definitions, creates state rows for new sources (first poll spread over
/// `spread`), and marks sources missing from `records` as removed.
pub async fn sync_sources(
    pool: &PgPool,
    records: &[SourceRecord],
    spread: Duration,
) -> Result<SourceSyncReport, StorageError> {
    let mut tx = pool.begin().await?;
    let mut report = SourceSyncReport::default();
    for r in records {
        let row = sqlx::query!(
            r#"INSERT INTO sources (id, kind, name, domain, url, enabled, definition, config_hash)
               VALUES ($1, $2, $3, $4, $5, $6, $7, $8)
               ON CONFLICT (id) DO UPDATE SET kind = EXCLUDED.kind, name = EXCLUDED.name,
                   domain = EXCLUDED.domain, url = EXCLUDED.url, enabled = EXCLUDED.enabled,
                   definition = EXCLUDED.definition, config_hash = EXCLUDED.config_hash,
                   updated_at = CASE WHEN sources.config_hash = EXCLUDED.config_hash
                                     AND sources.removed_at IS NULL
                                     THEN sources.updated_at ELSE now() END,
                   removed_at = NULL
               RETURNING (xmax = 0) AS "inserted!", updated_at = now() AS "touched!""#,
            r.id,
            r.kind,
            r.name,
            r.domain,
            r.url,
            r.enabled,
            r.definition,
            r.config_hash,
        )
        .fetch_one(&mut *tx)
        .await?;
        if row.inserted {
            report.added += 1;
        } else if row.touched {
            report.changed += 1;
        }
        sqlx::query!(
            "INSERT INTO source_state (source_id, interval_ms, next_poll_at)
             VALUES ($1, $2, now() + make_interval(secs => random() * $3))
             ON CONFLICT (source_id) DO NOTHING",
            r.id,
            millis(r.initial_interval).max(1),
            secs(spread),
        )
        .execute(&mut *tx)
        .await?;
    }
    let ids: Vec<String> = records.iter().map(|r| r.id.clone()).collect();
    report.removed = sqlx::query!(
        "UPDATE sources SET removed_at = now(), updated_at = now()
         WHERE removed_at IS NULL AND id <> ALL($1::text[])",
        &ids
    )
    .execute(&mut *tx)
    .await?
    .rows_affected();
    tx.commit().await?;
    Ok(report)
}

/// A source claimed for polling.
#[derive(Debug, Clone)]
pub struct ClaimedSource {
    /// Source id.
    pub source_id: String,
    /// Stored `ETag`.
    pub etag: Option<String>,
    /// Stored `Last-Modified`.
    pub last_modified: Option<String>,
    /// Recently seen GUID hashes.
    pub seen_guids: Vec<String>,
    /// Current adaptive interval.
    pub interval: Duration,
    /// Failures in a row so far.
    pub consecutive_failures: u32,
}

/// Claims up to `limit` due sources (among `known_ids`) for `owner`, holding them for `lease`.
/// Uses `FOR UPDATE SKIP LOCKED`, so concurrent replicas never claim the same source.
pub async fn claim_due_sources(
    pool: &PgPool,
    owner: &str,
    known_ids: &[String],
    limit: i64,
    lease: Duration,
) -> Result<Vec<ClaimedSource>, StorageError> {
    let rows = sqlx::query!(
        r#"WITH due AS (
               SELECT st.source_id
               FROM source_state st
               JOIN sources s ON s.id = st.source_id
               WHERE s.enabled AND s.removed_at IS NULL
                 AND st.source_id = ANY($3::text[])
                 AND st.next_poll_at <= now()
                 AND (st.lease_until IS NULL OR st.lease_until < now())
               ORDER BY st.next_poll_at
               LIMIT $1
               FOR UPDATE OF st SKIP LOCKED
           )
           UPDATE source_state st
           SET lease_owner = $2,
               lease_until = now() + make_interval(secs => $4),
               last_attempt_at = now()
           FROM due
           WHERE st.source_id = due.source_id
           RETURNING st.source_id, st.etag, st.last_modified, st.seen_guids, st.interval_ms,
                     st.consecutive_failures"#,
        limit,
        owner,
        known_ids,
        secs(lease),
    )
    .fetch_all(pool)
    .await?;
    Ok(rows
        .into_iter()
        .map(|r| ClaimedSource {
            source_id: r.source_id,
            etag: r.etag,
            last_modified: r.last_modified,
            seen_guids: r.seen_guids,
            interval: Duration::from_millis(u64::try_from(r.interval_ms).unwrap_or(1)),
            consecutive_failures: u32::try_from(r.consecutive_failures).unwrap_or(0),
        })
        .collect())
}

/// Outcome of a successful poll (including `304 Not Modified`).
#[derive(Debug, Clone)]
pub struct PollSuccess {
    /// New adaptive interval; the next poll is scheduled this far ahead.
    pub interval: Duration,
    /// `ETag` to send next time.
    pub etag: Option<String>,
    /// `Last-Modified` to send next time.
    pub last_modified: Option<String>,
    /// Updated recently-seen GUID hashes.
    pub seen_guids: Vec<String>,
    /// HTTP status.
    pub status: Option<u16>,
    /// Fetch latency.
    pub latency: Duration,
    /// Newly published items.
    pub new_items: u32,
}

/// Records a successful poll and releases the lease. Returns `false` if the lease was lost.
pub async fn record_poll_success(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
    success: &PollSuccess,
) -> Result<bool, StorageError> {
    let result = sqlx::query!(
        "UPDATE source_state SET
             lease_owner = NULL, lease_until = NULL,
             next_poll_at = now() + make_interval(secs => $3),
             interval_ms = $4, etag = $5, last_modified = $6, seen_guids = $7,
             consecutive_failures = 0, circuit_open_until = NULL,
             last_success_at = now(), last_status = $8, last_latency_ms = $9,
             last_new_items = $10::int4, polls_total = polls_total + 1,
             items_total = items_total + $10::int4
         WHERE source_id = $1 AND lease_owner = $2",
        source_id,
        owner,
        secs(success.interval),
        millis(success.interval).max(1),
        success.etag,
        success.last_modified,
        &success.seen_guids,
        success.status.map(i32::from),
        i32::try_from(success.latency.as_millis()).unwrap_or(i32::MAX),
        i32::try_from(success.new_items).unwrap_or(i32::MAX),
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Outcome of a failed poll.
#[derive(Debug, Clone)]
pub struct PollFailure {
    /// When to try again.
    pub retry_in: Duration,
    /// Set when the circuit breaker opens.
    pub circuit_open_for: Option<Duration>,
    /// Error category (`timeout`, `http_5xx`, `robots_disallowed`, ...).
    pub kind: String,
    /// Error message.
    pub message: String,
    /// HTTP status, if any.
    pub status: Option<u16>,
    /// Fetch latency.
    pub latency: Duration,
}

/// Records a failed poll and releases the lease. Returns `false` if the lease was lost.
pub async fn record_poll_failure(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
    failure: &PollFailure,
) -> Result<bool, StorageError> {
    let result = sqlx::query!(
        "UPDATE source_state SET
             lease_owner = NULL, lease_until = NULL,
             next_poll_at = now() + make_interval(secs => $3),
             consecutive_failures = consecutive_failures + 1,
             circuit_open_until = CASE WHEN $4::float8 IS NULL THEN circuit_open_until
                                       ELSE now() + make_interval(secs => $4) END,
             last_error_at = now(), last_error = left($5, 1000), last_error_kind = $6,
             last_status = $7, last_latency_ms = $8,
             polls_total = polls_total + 1, failures_total = failures_total + 1
         WHERE source_id = $1 AND lease_owner = $2",
        source_id,
        owner,
        secs(failure.retry_in),
        failure.circuit_open_for.map(secs),
        failure.message,
        failure.kind,
        failure.status.map(i32::from),
        i32::try_from(failure.latency.as_millis()).unwrap_or(i32::MAX),
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Postpones a poll the source's robots.txt does not allow yet (outside its visit window):
/// releases the lease and schedules the next attempt, without counting a failure.
pub async fn record_poll_deferred(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
    retry_in: Duration,
) -> Result<bool, StorageError> {
    let result = sqlx::query!(
        "UPDATE source_state SET
             lease_owner = NULL, lease_until = NULL,
             next_poll_at = now() + make_interval(secs => $3)
         WHERE source_id = $1 AND lease_owner = $2",
        source_id,
        owner,
        secs(retry_in),
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Releases a lease without recording an outcome (e.g. the source vanished from config).
pub async fn release_lease(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
) -> Result<(), StorageError> {
    sqlx::query!(
        "UPDATE source_state SET lease_owner = NULL, lease_until = NULL
         WHERE source_id = $1 AND lease_owner = $2",
        source_id,
        owner
    )
    .execute(pool)
    .await?;
    Ok(())
}

/// Health classification of a source.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HealthStatus {
    /// Last poll succeeded.
    Ok,
    /// Recent failures, circuit still closed.
    Degraded,
    /// Circuit breaker open.
    CircuitOpen,
    /// Never polled yet.
    Pending,
    /// Disabled in config.
    Disabled,
}

impl HealthStatus {
    /// Stable string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Ok => "ok",
            Self::Degraded => "degraded",
            Self::CircuitOpen => "circuit_open",
            Self::Pending => "pending",
            Self::Disabled => "disabled",
        }
    }
}

/// Health row for one source.
#[derive(Debug, Clone)]
pub struct SourceHealth {
    /// Source id.
    pub id: String,
    /// Adapter type.
    pub kind: String,
    /// Display name.
    pub name: String,
    /// Classification.
    pub status: HealthStatus,
    /// Next scheduled poll.
    pub next_poll_at: OffsetDateTime,
    /// Current interval.
    pub interval: Duration,
    /// Last successful poll.
    pub last_success_at: Option<OffsetDateTime>,
    /// Last error.
    pub last_error: Option<String>,
    /// Last error category.
    pub last_error_kind: Option<String>,
    /// Failures in a row.
    pub consecutive_failures: i32,
    /// Total polls.
    pub polls_total: i64,
    /// Total failed polls.
    pub failures_total: i64,
    /// Total new items published.
    pub items_total: i64,
    /// Latency of the last poll.
    pub last_latency_ms: Option<i32>,
}

/// Health of every active source, worst first.
pub async fn source_health(pool: &PgPool) -> Result<Vec<SourceHealth>, StorageError> {
    let rows = sqlx::query!(
        r#"SELECT s.id, s.kind, s.name, s.enabled, st.next_poll_at, st.interval_ms,
                  st.last_success_at, st.last_error, st.last_error_kind, st.consecutive_failures,
                  st.circuit_open_until, st.polls_total, st.failures_total, st.items_total,
                  st.last_latency_ms, st.last_attempt_at
           FROM sources s JOIN source_state st ON st.source_id = s.id
           WHERE s.removed_at IS NULL
           ORDER BY st.consecutive_failures DESC, s.id"#
    )
    .fetch_all(pool)
    .await?;
    let now = OffsetDateTime::now_utc();
    Ok(rows
        .into_iter()
        .map(|r| {
            let status = if !r.enabled {
                HealthStatus::Disabled
            } else if r.circuit_open_until.is_some_and(|t| t > now) {
                HealthStatus::CircuitOpen
            } else if r.consecutive_failures > 0 {
                HealthStatus::Degraded
            } else if r.last_attempt_at.is_none() {
                HealthStatus::Pending
            } else {
                HealthStatus::Ok
            };
            SourceHealth {
                id: r.id,
                kind: r.kind,
                name: r.name,
                status,
                next_poll_at: r.next_poll_at,
                interval: Duration::from_millis(u64::try_from(r.interval_ms).unwrap_or(0)),
                last_success_at: r.last_success_at,
                last_error: r.last_error,
                last_error_kind: r.last_error_kind,
                consecutive_failures: r.consecutive_failures,
                polls_total: r.polls_total,
                failures_total: r.failures_total,
                items_total: r.items_total,
                last_latency_ms: r.last_latency_ms,
            }
        })
        .collect())
}

/// Takes (or keeps) the lease of a stream source for `lease`; `false` if another replica holds it.
pub async fn claim_stream(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
    lease: Duration,
) -> Result<bool, StorageError> {
    let result = sqlx::query!(
        "UPDATE source_state st SET lease_owner = $2,
             lease_until = now() + make_interval(secs => $3), last_attempt_at = now()
         FROM sources s
         WHERE st.source_id = $1 AND s.id = st.source_id AND s.enabled AND s.removed_at IS NULL
           AND (st.lease_owner = $2 OR st.lease_until IS NULL OR st.lease_until < now())",
        source_id,
        owner,
        secs(lease),
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Renews a stream lease and records activity (`published` new items since the last renewal).
/// Returns `false` if the lease was lost.
pub async fn renew_stream(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
    lease: Duration,
    published: u32,
) -> Result<bool, StorageError> {
    let n = i32::try_from(published).unwrap_or(i32::MAX);
    let result = sqlx::query!(
        "UPDATE source_state SET lease_until = now() + make_interval(secs => $3),
             last_success_at = CASE WHEN $4 > 0 THEN now() ELSE last_success_at END,
             last_new_items = $4, items_total = items_total + $4,
             polls_total = polls_total + 1, consecutive_failures = 0
         WHERE source_id = $1 AND lease_owner = $2",
        source_id,
        owner,
        secs(lease),
        n,
    )
    .execute(pool)
    .await?;
    Ok(result.rows_affected() == 1)
}

/// Ends a stream run: releases the lease and records the error that ended it, if any.
pub async fn end_stream(
    pool: &PgPool,
    source_id: &str,
    owner: &str,
    error: Option<(&str, &str)>,
) -> Result<(), StorageError> {
    let (kind, message) = error.map_or((None, None), |(k, m)| (Some(k), Some(m)));
    sqlx::query!(
        "UPDATE source_state SET lease_owner = NULL, lease_until = NULL,
             last_error_at = CASE WHEN $3::text IS NULL THEN last_error_at ELSE now() END,
             last_error = COALESCE(left($4, 1000), last_error),
             last_error_kind = COALESCE($3, last_error_kind),
             failures_total = failures_total + CASE WHEN $3::text IS NULL THEN 0 ELSE 1 END,
             consecutive_failures = consecutive_failures + CASE WHEN $3::text IS NULL THEN 0 ELSE 1 END
         WHERE source_id = $1 AND lease_owner = $2",
        source_id,
        owner,
        kind,
        message,
    )
    .execute(pool)
    .await?;
    Ok(())
}
