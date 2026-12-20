//! `GET /v1/system/storage`: database size and data-retention summary (read-only).
//!
//! Settings are changed on the dashboard's `/admin` page through the loopback-only admin API of
//! `wireroom-intel-worker` (ADR-0017); this endpoint only reports them.

use axum::Json;
use axum::extract::State;
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use wireroom_core::RetentionTarget;
use wireroom_storage::retention::{database_bytes, load_settings, recent_runs};

use crate::problem::Problem;
use crate::state::SharedState;

/// Retention of one kind of data.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RetentionEntry {
    /// Target id (`news`, `flights`, `events`, `quote_ticks`, `candles`, `dedupe_keys`,
    /// `outbox`, `daily_stats`).
    pub(crate) target: RetentionTarget,
    /// Display label.
    pub(crate) label: &'static str,
    /// What the retention time means.
    pub(crate) description: &'static str,
    /// Configured retention in seconds (`null` = forever).
    pub(crate) keep_secs: Option<u64>,
    /// Retention applied now (shorter under storage pressure).
    pub(crate) effective_secs: Option<u64>,
}

/// The most recent retention run.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LastRun {
    /// When it finished.
    #[serde(with = "time::serde::rfc3339")]
    pub(crate) finished_at: OffsetDateTime,
    /// Rows deleted (all targets).
    pub(crate) deleted: u64,
    /// Error, if the run stopped early.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Database size and retention.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct StorageStatus {
    /// PostgreSQL database size in bytes.
    pub(crate) db_bytes: u64,
    /// Storage quota in bytes, if configured.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) quota_bytes: Option<u64>,
    /// Share of the quota used (percent).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) used_pct: Option<f64>,
    /// Share of the quota above which retention is halved (percent).
    pub(crate) pressure_pct: u8,
    /// Whether storage pressure is shortening retention now.
    pub(crate) pressure: bool,
    /// Whether deletion is paused.
    pub(crate) paused: bool,
    /// Retention per target.
    pub(crate) retention: Vec<RetentionEntry>,
    /// The most recent run.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_run: Option<LastRun>,
}

#[allow(clippy::cast_precision_loss)] // percentages of byte counts
fn pct(part: u64, of: u64) -> f64 {
    if of == 0 {
        0.0
    } else {
        (part as f64 / of as f64 * 1000.0).round() / 10.0
    }
}

/// Database size and how long each kind of data is kept.
#[utoipa::path(get, path = "/v1/system/storage", tag = "system", responses((status = 200, body = StorageStatus), (status = 503, description = "Database unavailable", body = crate::problem::ProblemBody, content_type = "application/problem+json")))]
pub(crate) async fn storage(
    State(state): State<SharedState>,
) -> Result<Json<StorageStatus>, Problem> {
    let unavailable = |e: wireroom_storage::StorageError| Problem::unavailable(e.to_string());
    let settings = load_settings(&state.pool, &state.retention_defaults)
        .await
        .map_err(unavailable)?;
    let db_bytes = database_bytes(&state.pool).await.map_err(unavailable)?;
    let pressure = settings.under_pressure(db_bytes);
    let effective = settings.effective(pressure);
    let last_run = recent_runs(&state.pool, 1)
        .await
        .map_err(unavailable)?
        .into_iter()
        .next()
        .map(|r| LastRun {
            finished_at: r.finished_at,
            deleted: r
                .deleted
                .iter()
                .filter(|(k, _)| k.as_str() != "stats_items_counted")
                .map(|(_, v)| v)
                .sum(),
            error: r.error,
        });
    Ok(Json(StorageStatus {
        db_bytes,
        quota_bytes: settings.quota_bytes,
        used_pct: settings.quota_bytes.map(|q| pct(db_bytes, q)),
        pressure_pct: settings.pressure_pct,
        pressure,
        paused: settings.paused,
        retention: RetentionTarget::ALL
            .into_iter()
            .map(|target| RetentionEntry {
                target,
                label: target.label(),
                description: target.description(),
                keep_secs: settings.policies.get(&target).copied().flatten(),
                effective_secs: effective.get(&target).copied().flatten(),
            })
            .collect(),
        last_run,
    }))
}
