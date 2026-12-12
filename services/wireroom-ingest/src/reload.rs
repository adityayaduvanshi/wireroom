//! Loading source definitions, mirroring them to Postgres, and hot reload on file changes.

use std::path::{Path, PathBuf};
use std::time::Duration;

use notify_debouncer_full::notify::RecursiveMode;
use notify_debouncer_full::{DebounceEventResult, new_debouncer};
use sqlx::PgPool;
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;
use wireroom_config::PollDefaults;
use wireroom_sources::{RegistryError, SourceRegistry};
use wireroom_storage::sources::{SourceRecord, SourceSyncReport, sync_sources};

use crate::scheduler::RegistryHandle;

/// Loading or syncing sources failed.
#[derive(Debug, thiserror::Error)]
pub enum ReloadError {
    /// Definitions are invalid.
    #[error(transparent)]
    Registry(#[from] RegistryError),
    /// Database write failed.
    #[error(transparent)]
    Storage(#[from] wireroom_storage::StorageError),
    /// File watching failed.
    #[error("cannot watch {path}: {reason}")]
    Watch {
        /// Directory.
        path: PathBuf,
        /// Cause.
        reason: String,
    },
}

/// Converts the registry into rows for the `sources` table.
pub fn records(registry: &SourceRegistry, poll_defaults: &PollDefaults) -> Vec<SourceRecord> {
    registry
        .iter()
        .map(|r| {
            let d = &r.definition;
            SourceRecord {
                id: d.id.to_string(),
                kind: d.kind.clone(),
                name: d.name.clone(),
                domain: d.domain(),
                url: d.url.as_ref().map(ToString::to_string),
                enabled: d.enabled,
                definition: serde_json::to_value(d).unwrap_or(serde_json::Value::Null),
                config_hash: d.config_hash(),
                initial_interval: d.poll_bounds(poll_defaults).0,
            }
        })
        .collect()
}

/// Loads definitions from `dir` and mirrors them to Postgres. New sources' first polls are
/// spread over the minimum interval to avoid a thundering herd at startup.
pub async fn load_and_sync(
    dir: &Path,
    pool: &PgPool,
    poll_defaults: &PollDefaults,
) -> Result<(SourceRegistry, SourceSyncReport), ReloadError> {
    let registry = SourceRegistry::load(dir)?;
    let report = sync_sources(
        pool,
        &records(&registry, poll_defaults),
        poll_defaults.min_interval.get(),
    )
    .await?;
    Ok((registry, report))
}

/// Reloads `dir` into `handle`. On error the previous registry stays active.
pub async fn reload(
    dir: &Path,
    pool: &PgPool,
    poll_defaults: &PollDefaults,
    handle: &RegistryHandle,
) -> Result<SourceSyncReport, ReloadError> {
    let (registry, report) = load_and_sync(dir, pool, poll_defaults).await?;
    let count = registry.len();
    if let Ok(mut guard) = handle.write() {
        *guard = registry;
    }
    metrics::gauge!("wireroom_ingest_sources")
        .set(f64::from(u32::try_from(count).unwrap_or(u32::MAX)));
    Ok(report)
}

/// Watches `dir` and reloads sources after changes settle (debounced). Runs until `cancel`.
pub fn spawn_watcher(
    dir: PathBuf,
    pool: PgPool,
    poll_defaults: PollDefaults,
    handle: RegistryHandle,
    cancel: CancellationToken,
) -> Result<tokio::task::JoinHandle<()>, ReloadError> {
    let (tx, mut rx) = mpsc::channel::<()>(16);
    let mut debouncer = new_debouncer(
        Duration::from_secs(2),
        None,
        move |result: DebounceEventResult| {
            if result.is_ok_and(|events| !events.is_empty()) {
                let _ = tx.try_send(());
            }
        },
    )
    .map_err(|e| ReloadError::Watch {
        path: dir.clone(),
        reason: e.to_string(),
    })?;
    debouncer
        .watch(&dir, RecursiveMode::Recursive)
        .map_err(|e| ReloadError::Watch {
            path: dir.clone(),
            reason: e.to_string(),
        })?;
    tracing::info!(dir = %dir.display(), "watching source definitions for changes");
    Ok(tokio::spawn(async move {
        let _debouncer = debouncer; // keep the watcher alive for the task's lifetime
        loop {
            tokio::select! {
                () = cancel.cancelled() => break,
                event = rx.recv() => {
                    if event.is_none() { break; }
                    while rx.try_recv().is_ok() {}
                    match reload(&dir, &pool, &poll_defaults, &handle).await {
                        Ok(report) => {
                            metrics::counter!("wireroom_ingest_reloads_total", "result" => "ok").increment(1);
                            tracing::info!(added = report.added, changed = report.changed, removed = report.removed, "sources reloaded");
                        }
                        Err(e) => {
                            metrics::counter!("wireroom_ingest_reloads_total", "result" => "error").increment(1);
                            tracing::error!(error = %e, "source reload failed; keeping previous definitions");
                        }
                    }
                }
            }
        }
    }))
}
