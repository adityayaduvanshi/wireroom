//! `wireroom-admin sources ...`: validate definitions, show health, test-fetch feeds.

use std::num::NonZeroU32;
use std::sync::Arc;
use std::time::Instant;

use anyhow::Context;
use clap::Subcommand;
use futures::StreamExt;
use serde::Serialize;
use wireroom_config::AppConfig;
use wireroom_sources::{FetchContext, MemoryLimiter, SourceRegistry, SourceState};
use wireroom_storage::connect_lazy;
use wireroom_storage::sources::source_health;

/// Source commands.
#[derive(Subcommand)]
pub(crate) enum SourcesCommand {
    /// Validate source definition files (types, ids, URLs).
    Validate,
    /// Show per-source health from the database.
    List {
        /// Only sources that are not `ok`.
        #[arg(long)]
        problems: bool,
    },
    /// Fetch and parse sources once without publishing anything (respects robots.txt).
    Check {
        /// Source ids to check (default: all).
        ids: Vec<String>,
        /// Concurrent fetches.
        #[arg(long, default_value_t = 16)]
        concurrency: usize,
        /// Print one JSON object per source instead of a table.
        #[arg(long)]
        json: bool,
    },
}

#[derive(Serialize)]
struct CheckResult {
    id: String,
    ok: bool,
    items: usize,
    status: Option<u16>,
    latency_ms: u128,
    language: Option<String>,
    error: Option<String>,
    error_kind: Option<&'static str>,
}

#[allow(clippy::too_many_lines)] // CLI dispatch: one arm per subcommand, mostly formatting
pub(crate) async fn run(config: &AppConfig, command: SourcesCommand) -> anyhow::Result<()> {
    match command {
        SourcesCommand::Validate => {
            let registry = SourceRegistry::load(&config.sources.dir)
                .with_context(|| format!("in {}", config.sources.dir.display()))?;
            let mut types = std::collections::BTreeMap::<String, usize>::new();
            for r in registry.iter() {
                *types.entry(r.definition.kind.clone()).or_default() += 1;
            }
            println!(
                "{} sources OK ({}): {types:?}",
                registry.len(),
                config.sources.dir.display()
            );
        }
        SourcesCommand::List { problems } => {
            let pool = connect_lazy(&config.database)?;
            let rows = source_health(&pool).await?;
            println!(
                "{:<34} {:<13} {:>6} {:>6} {:>7} {:>8}  last error",
                "source", "status", "polls", "fails", "items", "interval"
            );
            for h in rows
                .iter()
                .filter(|h| !problems || h.status.as_str() != "ok")
            {
                println!(
                    "{:<34} {:<13} {:>6} {:>6} {:>7} {:>7}s  {}",
                    h.id,
                    h.status.as_str(),
                    h.polls_total,
                    h.failures_total,
                    h.items_total,
                    h.interval.as_secs(),
                    h.last_error.as_deref().unwrap_or("")
                );
            }
            pool.close().await;
        }
        SourcesCommand::Check {
            ids,
            concurrency,
            json,
        } => {
            let registry = SourceRegistry::load(&config.sources.dir)?;
            let per_minute = NonZeroU32::new(config.fetch.per_domain.requests_per_minute)
                .unwrap_or(NonZeroU32::MIN);
            let ctx = Arc::new(FetchContext::new(
                config.fetch.clone(),
                Arc::new(MemoryLimiter::new(per_minute)),
            )?);
            let selected: Vec<_> = registry
                .iter()
                .filter(|r| ids.is_empty() || ids.iter().any(|i| i == r.definition.id.as_str()))
                .cloned()
                .collect();
            let results: Vec<CheckResult> = futures::stream::iter(selected)
                .map(|r| {
                    let ctx = Arc::clone(&ctx);
                    async move {
                        let mut state = SourceState {
                            seen_capacity: 1000,
                            ..SourceState::default()
                        };
                        let started = Instant::now();
                        let outcome = r.source.poll(&ctx, &mut state).await;
                        let latency_ms = started.elapsed().as_millis();
                        match outcome {
                            Ok(items) => CheckResult {
                                id: r.definition.id.to_string(),
                                ok: !items.is_empty(),
                                items: items.len(),
                                status: state.last_status,
                                latency_ms,
                                language: items.first().and_then(|i| i.language.clone()),
                                error: items.is_empty().then(|| "feed has no entries".to_owned()),
                                error_kind: items.is_empty().then_some("empty"),
                            },
                            Err(e) => CheckResult {
                                id: r.definition.id.to_string(),
                                ok: false,
                                items: 0,
                                status: e.status,
                                latency_ms,
                                language: None,
                                error: Some(e.message.clone()),
                                error_kind: Some(e.kind.as_str()),
                            },
                        }
                    }
                })
                .buffer_unordered(concurrency.max(1))
                .collect()
                .await;
            let ok = results.iter().filter(|r| r.ok).count();
            for r in &results {
                if json {
                    println!("{}", serde_json::to_string(r)?);
                } else {
                    println!(
                        "{:<4} {:<34} {:>4} items {:>6}ms  {}",
                        if r.ok { "ok" } else { "FAIL" },
                        r.id,
                        r.items,
                        r.latency_ms,
                        r.error.as_deref().unwrap_or("")
                    );
                }
            }
            eprintln!("{ok}/{} sources returned entries", results.len());
        }
    }
    Ok(())
}
