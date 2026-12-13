//! `wireroom-admin items ...`: maintenance of stored items.

use anyhow::Context;
use clap::Subcommand;
use wireroom_config::{AppConfig, load_taxonomy};
use wireroom_enrich::stages::place_item_at_country;
use wireroom_storage::connect_lazy;
use wireroom_storage::items::{items_missing_geo, save_item_geo};

/// Item commands.
#[derive(Subcommand)]
pub(crate) enum ItemsCommand {
    /// Give stored items that have a country but no coordinates a country-centroid map position
    /// (what the enricher does for new items). Idempotent; the search index follows via the
    /// outbox, live subscribers are not notified.
    BackfillGeo {
        /// Items per batch.
        #[arg(long, default_value_t = 500)]
        batch: i64,
    },
}

pub(crate) async fn run(config: &AppConfig, command: ItemsCommand) -> anyhow::Result<()> {
    match command {
        ItemsCommand::BackfillGeo { batch } => {
            let placed = backfill_geo(config, batch).await?;
            println!("placed {placed} items at their country centroid");
        }
    }
    Ok(())
}

/// Returns the number of items placed.
pub(crate) async fn backfill_geo(config: &AppConfig, batch: i64) -> anyhow::Result<u64> {
    let taxonomy = load_taxonomy(&config.taxonomy.dir).context("cannot load taxonomy")?;
    let pool = connect_lazy(&config.database)?;
    let mut after = None;
    let mut placed = 0u64;
    loop {
        let items = items_missing_geo(&pool, after, batch).await?;
        let Some(last) = items.last() else { break };
        after = Some(last.id);
        for mut item in items {
            if place_item_at_country(&mut item, &taxonomy) {
                save_item_geo(&pool, &item).await?;
                placed += 1;
            }
        }
    }
    pool.close().await;
    Ok(placed)
}
