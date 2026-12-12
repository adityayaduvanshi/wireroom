//! `wireroom-admin search ...`: rebuild and inspect the search index.

use std::time::Instant;

use anyhow::Context;
use clap::Subcommand;
use wireroom_config::AppConfig;
use wireroom_search::{MeiliSearch, SearchIndex};
use wireroom_storage::connect_lazy;
use wireroom_storage::query::items_after;

/// Search commands.
#[derive(Subcommand)]
pub(crate) enum SearchCommand {
    /// Rebuild the index from Postgres into a new index, then swap it in (zero downtime).
    Reindex {
        /// Items per batch.
        #[arg(long, default_value_t = 1000)]
        batch: i64,
    },
    /// Show index statistics.
    Stats,
}

/// Bootstrap step: prepares the index and, if it is empty while items exist (fresh index or
/// first deployment of search), rebuilds it from Postgres.
pub(crate) async fn index_if_empty(config: &AppConfig) -> anyhow::Result<()> {
    let live = MeiliSearch::new(&config.meilisearch)?;
    live.ensure_ready()
        .await
        .context("cannot prepare the search index")?;
    let pool = connect_lazy(&config.database)?;
    let items = wireroom_storage::items::count_items(&pool, None).await?;
    pool.close().await;
    if items > 0 && live.stats().await?.documents == 0 {
        eprintln!("search index is empty but {items} items exist; reindexing");
        run(config, SearchCommand::Reindex { batch: 1000 }).await?;
    }
    Ok(())
}

pub(crate) async fn run(config: &AppConfig, command: SearchCommand) -> anyhow::Result<()> {
    let live = MeiliSearch::new(&config.meilisearch)?;
    match command {
        SearchCommand::Stats => {
            let stats = live.stats().await?;
            println!(
                "index `{}`: {} documents, indexing: {}",
                live.index_name(),
                stats.documents,
                stats.is_indexing
            );
        }
        SearchCommand::Reindex { batch } => {
            let started = Instant::now();
            live.ensure_ready()
                .await
                .context("cannot prepare the live index")?;
            let staging_name = format!(
                "{}_reindex_{}",
                config.meilisearch.index,
                ulid::Ulid::generate().to_string().to_lowercase()
            );
            let staging = MeiliSearch::with_index(&config.meilisearch, &staging_name)?;
            staging
                .ensure_ready()
                .await
                .context("cannot create the staging index")?;
            let pool = connect_lazy(&config.database)?;
            let mut after = None;
            let mut total = 0usize;
            loop {
                let items = items_after(&pool, after, batch.max(1)).await?;
                let Some(last) = items.last() else { break };
                after = Some(last.id);
                if let Err(e) = staging.upsert(&items).await {
                    let _ = staging.delete_index().await;
                    return Err(e).context("indexing failed; live index left untouched");
                }
                total += items.len();
                eprintln!("indexed {total} items");
            }
            pool.close().await;
            staging
                .swap_into(&config.meilisearch.index)
                .await
                .context("index swap failed")?;
            println!(
                "reindexed {total} items into `{}` in {:.1}s",
                config.meilisearch.index,
                started.elapsed().as_secs_f64()
            );
        }
    }
    Ok(())
}
