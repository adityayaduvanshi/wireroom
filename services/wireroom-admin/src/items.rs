//! `wireroom-admin items ...`: maintenance of stored items.

use std::collections::{BTreeMap, HashMap};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Context;
use clap::Subcommand;
use time::OffsetDateTime;
use wireroom_config::{AppConfig, HumanDuration, load_taxonomy};
use wireroom_core::SourceSnapshot;
use wireroom_enrich::knowledge::fingerprint;
use wireroom_enrich::reenrich::reenrich;
use wireroom_enrich::{Knowledge, Pipeline};
use wireroom_sources::load_definitions;
use wireroom_storage::clusters::ClusterParams;
use wireroom_storage::connect_lazy;
use wireroom_storage::items::{get_setting, items_in_order, save_reenriched, set_setting};

/// Setting key holding the fingerprint of the enrichment data stored items were built with.
const FINGERPRINT_KEY: &str = "enrichment.fingerprint";

/// Item commands.
#[derive(Subcommand)]
pub(crate) enum ItemsCommand {
    /// Re-run enrichment (place, category, entities, sentiment, importance, clustering) on stored
    /// items, oldest first. The search index follows; live subscribers are not notified.
    Reenrich {
        /// Only items published within this period (e.g. `7d`); all items if omitted.
        #[arg(long)]
        since: Option<HumanDuration>,
        /// Items per batch.
        #[arg(long, default_value_t = 500)]
        batch: i64,
        /// Compute and report, but do not save.
        #[arg(long)]
        dry_run: bool,
        /// Drop all story clusters first and rebuild them (use with a full run).
        #[arg(long)]
        recluster: bool,
    },
}

pub(crate) async fn run(config: &AppConfig, command: ItemsCommand) -> anyhow::Result<()> {
    match command {
        ItemsCommand::Reenrich {
            since,
            batch,
            dry_run,
            recluster,
        } => {
            if recluster && !dry_run {
                let pool = connect_lazy(&config.database)?;
                let released = wireroom_storage::clusters::reset_clusters(&pool).await?;
                eprintln!("cleared clusters ({released} items released)");
                pool.close().await;
            }
            let report =
                reenrich_items(config, since.map(HumanDuration::get), batch, dry_run).await?;
            println!("{report}");
        }
    }
    Ok(())
}

fn settings_fingerprint(config: &AppConfig) -> anyhow::Result<String> {
    let settings =
        serde_json::to_string(&(&config.enricher.importance, &config.enricher.clustering))?;
    fingerprint(&config.taxonomy.dir, &config.enricher.rules_dir, &settings)
        .context("cannot fingerprint enrichment data")
}

/// Bootstrap step: if the enrichment data changed since stored items were enriched, re-enrich
/// the items of the last `window` (older items keep their classification until
/// `items reenrich` is run for them).
pub(crate) async fn reenrich_if_changed(
    config: &AppConfig,
    window: Duration,
) -> anyhow::Result<()> {
    let current = settings_fingerprint(config)?;
    let pool = connect_lazy(&config.database)?;
    let stored = get_setting(&pool, FINGERPRINT_KEY).await?;
    pool.close().await;
    if stored.as_deref() == Some(current.as_str()) {
        return Ok(());
    }
    eprintln!(
        "enrichment data changed ({} → {current}); re-enriching recent items",
        stored.as_deref().unwrap_or("none")
    );
    let report = reenrich_items(config, Some(window), 500, false).await?;
    eprintln!("{report}");
    Ok(())
}

/// Summary of a re-enrichment run.
#[derive(Debug, Default)]
struct Report {
    items: u64,
    failed: u64,
    with_category: u64,
    with_country: u64,
    with_geo: u64,
    clustered: u64,
    categories: BTreeMap<String, u64>,
    precision: BTreeMap<String, u64>,
    seconds: f64,
}

impl std::fmt::Display for Report {
    #[allow(clippy::cast_precision_loss)] // percentages of counts
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let pct = |n: u64| {
            if self.items == 0 {
                0.0
            } else {
                n as f64 * 100.0 / self.items as f64
            }
        };
        writeln!(
            f,
            "re-enriched {} items in {:.1}s ({} failed)",
            self.items, self.seconds, self.failed
        )?;
        writeln!(f, "  country:  {:.1}%", pct(self.with_country))?;
        writeln!(f, "  category: {:.1}%", pct(self.with_category))?;
        writeln!(
            f,
            "  geo:      {:.1}%  {:?}",
            pct(self.with_geo),
            self.precision
        )?;
        writeln!(f, "  in a story cluster: {:.1}%", pct(self.clustered))?;
        write!(f, "  categories: {:?}", self.categories)
    }
}

async fn reenrich_items(
    config: &AppConfig,
    since: Option<Duration>,
    batch: i64,
    dry_run: bool,
) -> anyhow::Result<Report> {
    let started = Instant::now();
    let taxonomy = Arc::new(load_taxonomy(&config.taxonomy.dir).context("cannot load taxonomy")?);
    let knowledge = Knowledge::load(&config.taxonomy.dir, &config.enricher.rules_dir, &taxonomy)
        .context("cannot load enrichment reference data")?;
    let pipeline = Pipeline::standard(Arc::clone(&taxonomy), &config.enricher, knowledge);
    let snapshots: HashMap<String, SourceSnapshot> = load_definitions(&config.sources.dir)
        .context("cannot load source definitions")?
        .into_iter()
        .map(|(_, d)| (d.id.as_str().to_owned(), d.snapshot()))
        .collect();
    let clustering = ClusterParams::from_config(&config.enricher);
    let pool = connect_lazy(&config.database)?;
    let fingerprint = settings_fingerprint(config)?;

    let now = OffsetDateTime::now_utc();
    let mut after = since.map(|w| {
        (
            now - time::Duration::try_from(w).unwrap_or(time::Duration::days(7)),
            ulid::Ulid::nil(),
        )
    });
    let mut report = Report::default();
    loop {
        let items = items_in_order(&pool, after, batch).await?;
        let Some(last) = items.last() else { break };
        after = Some((last.published_at, last.id));
        for item in items {
            let snapshot = snapshots.get(item.source.id.as_str()).cloned();
            let enriched = match reenrich(&pipeline, &item, snapshot, OffsetDateTime::now_utc()) {
                Ok(e) => e,
                Err(e) => {
                    report.failed += 1;
                    tracing::warn!(item = %item.id, error = %e, "re-enrichment failed; item kept as is");
                    continue;
                }
            };
            let fresh = if dry_run {
                enriched.item
            } else {
                save_reenriched(&pool, enriched.item, &enriched.terms, Some(&clustering)).await?
            };
            report.items += 1;
            report.with_country += u64::from(fresh.region.country.is_some());
            report.with_geo += u64::from(fresh.geo.is_some());
            report.clustered += u64::from(fresh.cluster_id.is_some());
            if let Some(cat) = &fresh.category {
                report.with_category += 1;
                *report
                    .categories
                    .entry(cat.as_str().to_owned())
                    .or_default() += 1;
            }
            let precision = fresh
                .geo_precision
                .map_or_else(|| "none".to_owned(), |p| format!("{p:?}").to_lowercase());
            *report.precision.entry(precision).or_default() += 1;
        }
        if report.items % 5000 < u64::try_from(batch).unwrap_or(500) {
            eprintln!("  … {} items", report.items);
        }
    }
    if !dry_run && since.is_none_or(|w| w >= Duration::from_hours(24)) {
        set_setting(&pool, FINGERPRINT_KEY, &fingerprint).await?;
    }
    pool.close().await;
    report.seconds = started.elapsed().as_secs_f64();
    Ok(report)
}
