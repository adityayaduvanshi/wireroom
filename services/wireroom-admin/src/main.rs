//! `wireroom-admin`: operator CLI. Admin operations are CLI-only in this version (no public admin
//! HTTP surface).

mod items;
mod probe;
mod search;
mod sources;

use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use wireroom_config::{AppConfig, ConfigLoader, load_taxonomy};
use wireroom_storage::taxonomy::sync_taxonomy;
use wireroom_storage::{connect_lazy, migrate, revert_last};

#[derive(Parser)]
#[command(name = "wireroom-admin", version, about = "Wireroom operator CLI")]
struct Cli {
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    /// Configuration commands.
    Config {
        #[command(subcommand)]
        command: ConfigCommand,
    },
    /// Database schema migrations.
    Migrate {
        #[command(subcommand)]
        command: MigrateCommand,
    },
    /// Taxonomy files and tables.
    Taxonomy {
        #[command(subcommand)]
        command: TaxonomyCommand,
    },
    /// Source definitions, health and test fetches.
    Sources {
        #[command(subcommand)]
        command: sources::SourcesCommand,
    },
    /// Stored item maintenance.
    Items {
        #[command(subcommand)]
        command: items::ItemsCommand,
    },
    /// Search index maintenance.
    Search {
        #[command(subcommand)]
        command: search::SearchCommand,
    },
    /// Apply migrations, sync the taxonomy, backfill derived fields, prepare the search index
    /// (container release step).
    Bootstrap,
    /// Exit 0 if `GET <url>` returns 2xx (for container health checks).
    Probe {
        /// `http://host:port/path`
        url: url::Url,
        /// Timeout in seconds.
        #[arg(long, default_value_t = 3)]
        timeout: u64,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Load and validate configuration; print it with secrets redacted.
    Check,
}

#[derive(Subcommand)]
enum MigrateCommand {
    /// Apply all pending migrations.
    Run,
    /// Revert the most recently applied migration.
    Revert,
}

#[derive(Subcommand)]
enum TaxonomyCommand {
    /// Validate the taxonomy files and print counts.
    Validate,
    /// Write the taxonomy files into the database.
    Sync,
}

fn load_config() -> anyhow::Result<AppConfig> {
    let config = ConfigLoader::from_env().load()?;
    wireroom_telemetry::init_tracing(&config.telemetry)?;
    Ok(config)
}

async fn run_migrations(config: &AppConfig) -> anyhow::Result<()> {
    let pool = connect_lazy(&config.database)?;
    migrate(&pool).await.context("migration failed")?;
    pool.close().await;
    Ok(())
}

async fn sync(config: &AppConfig) -> anyhow::Result<()> {
    let taxonomy = load_taxonomy(&config.taxonomy.dir)?;
    let pool = connect_lazy(&config.database)?;
    let counts = sync_taxonomy(&pool, &taxonomy)
        .await
        .context("taxonomy sync failed")?;
    pool.close().await;
    println!("{counts:?}");
    Ok(())
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let cli = Cli::parse();
    match cli.command {
        Command::Probe { url, timeout } => {
            let status = probe::probe(&url, Duration::from_secs(timeout)).await?;
            println!("HTTP {status}");
        }
        Command::Config {
            command: ConfigCommand::Check,
        } => {
            let config = load_config()?;
            println!("{}", serde_json::to_string_pretty(&config)?);
            eprintln!("configuration is valid");
        }
        Command::Migrate {
            command: MigrateCommand::Run,
        } => run_migrations(&load_config()?).await?,
        Command::Migrate {
            command: MigrateCommand::Revert,
        } => {
            let config = load_config()?;
            let pool = connect_lazy(&config.database)?;
            match revert_last(&pool).await? {
                Some(version) => println!("reverted migration {version}"),
                None => println!("no applied migrations"),
            }
            pool.close().await;
        }
        Command::Taxonomy {
            command: TaxonomyCommand::Validate,
        } => {
            let loader = ConfigLoader::from_env();
            let dir = loader
                .load()
                .map_or_else(|_| loader.dir().join("taxonomy"), |c| c.taxonomy.dir);
            let taxonomy = load_taxonomy(&dir).with_context(|| format!("in {}", dir.display()))?;
            let d = taxonomy.data();
            println!(
                "taxonomy OK ({}): {} categories, {} continents, {} subregions, {} countries, {} languages, {} blocs",
                dir.display(),
                d.categories.len(),
                d.continents.len(),
                d.subregions.len(),
                d.countries.len(),
                d.languages.len(),
                d.blocs.len()
            );
        }
        Command::Taxonomy {
            command: TaxonomyCommand::Sync,
        } => sync(&load_config()?).await?,
        Command::Sources { command } => {
            let config = ConfigLoader::from_env().load()?;
            sources::run(&config, command).await?;
        }
        Command::Items { command } => {
            let config = load_config()?;
            items::run(&config, command).await?;
        }
        Command::Search { command } => {
            let config = load_config()?;
            search::run(&config, command).await?;
        }
        Command::Bootstrap => {
            let config = load_config()?;
            run_migrations(&config).await?;
            sync(&config).await?;
            let placed = items::backfill_geo(&config, 500).await?;
            if placed > 0 {
                eprintln!("placed {placed} items at their country centroid");
            }
            search::index_if_empty(&config).await?;
        }
    }
    Ok(())
}
