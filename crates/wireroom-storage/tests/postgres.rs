//! Integration tests against a real TimescaleDB + PostGIS container.
#![allow(clippy::unwrap_used, clippy::expect_used)] // test helpers outside #[test] fns

use std::path::Path;
use std::time::Duration;

use wireroom_config::{DatabaseConfig, HumanDuration, Secret, load_taxonomy};
use wireroom_storage::taxonomy::{sync_taxonomy, taxonomy_counts};
use wireroom_storage::{PostgresReadiness, connect_lazy, migrate, revert_last};
use wireroom_telemetry::ReadinessCheck;
use wireroom_testkit::TestPostgres;

fn db_config(url: &str) -> DatabaseConfig {
    DatabaseConfig {
        url: Secret::new(url.parse().unwrap()),
        max_connections: 4,
        min_connections: 0,
        acquire_timeout: HumanDuration::new(Duration::from_secs(10)),
        run_migrations: true,
    }
}

#[tokio::test]
async fn migrations_taxonomy_sync_and_readiness() {
    let pg = TestPostgres::start().await.unwrap();
    let pool = connect_lazy(&db_config(pg.url())).unwrap();

    assert!(PostgresReadiness::new(pool.clone()).check().await.is_ok());

    migrate(&pool).await.unwrap();
    // Idempotent.
    migrate(&pool).await.unwrap();

    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../config/taxonomy");
    let taxonomy = load_taxonomy(&dir).unwrap();
    let counts = sync_taxonomy(&pool, &taxonomy).await.unwrap();
    let data = taxonomy.data();
    assert_eq!(
        counts.countries,
        i64::try_from(data.countries.len()).unwrap()
    );
    assert_eq!(
        counts.categories,
        i64::try_from(data.categories.len()).unwrap()
    );
    assert_eq!(counts.blocs, i64::try_from(data.blocs.len()).unwrap());
    let members: usize = data.blocs.iter().map(|b| b.members.len()).sum();
    assert_eq!(counts.bloc_members, i64::try_from(members).unwrap());

    // Re-sync is idempotent.
    assert_eq!(sync_taxonomy(&pool, &taxonomy).await.unwrap(), counts);

    // PostGIS centroid stored with the right axis order.
    let (lat, lon): (f64, f64) = sqlx::query_as(
        "SELECT ST_Y(centroid::geometry), ST_X(centroid::geometry) FROM countries WHERE code = 'FR'",
    )
    .fetch_one(&pool)
    .await
    .unwrap();
    assert!(
        (40.0..52.0).contains(&lat) && (-5.0..10.0).contains(&lon),
        "{lat},{lon}"
    );

    // Entries removed from the files disappear from the tables.
    let mut reduced = data.clone();
    reduced.blocs.retain(|b| b.id.as_str() != "FIVEEYES");
    let reduced = wireroom_core::Taxonomy::new(reduced).unwrap();
    let after = sync_taxonomy(&pool, &reduced).await.unwrap();
    assert_eq!(after.blocs, counts.blocs - 1);
    assert_eq!(after.bloc_members, counts.bloc_members - 5);

    // TimescaleDB runs new policies right away; a job finishing while its view is being dropped
    // fails the drop ("tuple concurrently deleted"), so stop the jobs before rolling back.
    sqlx::query("SELECT _timescaledb_functions.stop_background_workers()")
        .execute(&pool)
        .await
        .unwrap();

    // Migrations are reversible: revert all of them, newest first, then re-apply.
    let mut reverted = Vec::new();
    while let Some(version) = revert_last(&pool).await.unwrap() {
        reverted.push(version);
    }
    let expected =
        std::fs::read_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../../migrations"))
            .unwrap()
            .filter(|e| {
                e.as_ref()
                    .unwrap()
                    .file_name()
                    .to_string_lossy()
                    .ends_with(".up.sql")
            })
            .count();
    assert_eq!(reverted.len(), expected);
    assert!(
        reverted.windows(2).all(|w| w[0] > w[1]),
        "newest first: {reverted:?}"
    );
    for table in ["countries", "items", "sources", "outbox"] {
        let exists: bool = sqlx::query_scalar("SELECT to_regclass($1) IS NOT NULL")
            .bind(table)
            .fetch_one(&pool)
            .await
            .unwrap();
        assert!(!exists, "{table} should be dropped");
    }
    migrate(&pool).await.unwrap();
    assert_eq!(taxonomy_counts(&pool).await.unwrap().countries, 0);
}

#[tokio::test]
async fn readiness_fails_when_database_is_unreachable() {
    let pool = connect_lazy(&DatabaseConfig {
        acquire_timeout: HumanDuration::new(Duration::from_millis(500)),
        ..db_config("postgres://wireroom:wireroom@127.0.0.1:1/wireroom")
    })
    .unwrap();
    assert!(PostgresReadiness::new(pool).check().await.is_err());
}
