//! `GET /v1/system/status`: pipeline health for dashboards.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::State;
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use wireroom_storage::query::{pipeline_counts, sources_overview};

use crate::problem::Problem;
use crate::state::SharedState;

/// One dependency check.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct DependencyStatus {
    /// Check name.
    pub(crate) name: String,
    /// Whether it passed.
    pub(crate) ok: bool,
    /// Latency.
    pub(crate) latency_ms: u64,
    /// Failure reason.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) error: Option<String>,
}

/// Ingestion and storage counters.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PipelineStatus {
    /// Items stored.
    pub(crate) items_total: i64,
    /// Items ingested in the last hour.
    pub(crate) items_last_hour: i64,
    /// Most recent ingestion.
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) last_ingested_at: Option<OffsetDateTime>,
    /// Outbox rows waiting to be published to the bus.
    pub(crate) outbox_unpublished: i64,
    /// Outbox rows waiting to be indexed.
    pub(crate) outbox_unindexed: i64,
}

/// Message bus state.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BusStatus {
    /// Messages per stream (RAW, ITEMS, DLQ).
    pub(crate) streams: BTreeMap<String, u64>,
    /// Raw items not yet delivered to the enricher (consumer lag).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) enricher_pending: Option<u64>,
    /// Raw items delivered but not yet acknowledged.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) enricher_in_flight: Option<usize>,
}

/// Search index state.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SearchStatus {
    /// Indexed documents.
    pub(crate) documents: usize,
    /// Whether updates are being applied.
    pub(crate) is_indexing: bool,
}

/// Source health summary.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SourcesSummary {
    /// Active sources.
    pub(crate) total: usize,
    /// Count per health status.
    pub(crate) by_status: BTreeMap<String, usize>,
    /// Sources that are not `ok` (worst first).
    pub(crate) problems: Vec<SourceProblem>,
}

/// A source that needs attention.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SourceProblem {
    /// Source id.
    pub(crate) id: String,
    /// Status.
    pub(crate) status: &'static str,
    /// Failures in a row.
    pub(crate) consecutive_failures: i32,
    /// Last error.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
}

/// Overall system status.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SystemStatus {
    /// `ok` when every dependency is healthy, else `degraded`.
    pub(crate) status: &'static str,
    /// Service version.
    pub(crate) version: &'static str,
    /// Dependency checks.
    pub(crate) dependencies: Vec<DependencyStatus>,
    /// Pipeline counters.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) pipeline: Option<PipelineStatus>,
    /// Bus state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) bus: Option<BusStatus>,
    /// Search state.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) search: Option<SearchStatus>,
    /// Sources.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) sources: Option<SourcesSummary>,
}

async fn bus_status(state: &SharedState) -> Option<BusStatus> {
    let bus = state.bus.as_ref()?;
    let js = async_nats::jetstream::new(bus.client().clone());
    let mut streams = BTreeMap::new();
    for name in &state.stream_names {
        if let Ok(mut stream) = js.get_stream(name).await
            && let Ok(info) = stream.info().await
        {
            streams.insert(name.clone(), info.state.messages);
        }
    }
    let (mut pending, mut in_flight) = (None, None);
    if let Some(raw) = state.stream_names.first()
        && let Ok(stream) = js.get_stream(raw).await
        && let Ok(mut consumer) = stream
            .get_consumer::<async_nats::jetstream::consumer::pull::Config>(&state.enricher_consumer)
            .await
        && let Ok(info) = consumer.info().await
    {
        pending = Some(info.num_pending);
        in_flight = Some(info.num_ack_pending);
    }
    Some(BusStatus {
        streams,
        enricher_pending: pending,
        enricher_in_flight: in_flight,
    })
}

/// Health of dependencies, pipeline, bus, search and sources.
#[utoipa::path(get, path = "/v1/system/status", tag = "system", responses((status = 200, body = SystemStatus)))]
pub(crate) async fn status(
    State(state): State<SharedState>,
) -> Result<Json<SystemStatus>, Problem> {
    let report = state.readiness.evaluate().await;
    let dependencies: Vec<DependencyStatus> = report
        .checks
        .iter()
        .map(|c| DependencyStatus {
            name: c.name.to_owned(),
            ok: c.ok,
            latency_ms: c.latency_ms,
            error: c.error.clone(),
        })
        .collect();
    let pipeline = pipeline_counts(&state.pool)
        .await
        .ok()
        .map(|(c, last)| PipelineStatus {
            items_total: c.items_total,
            items_last_hour: c.items_last_hour,
            last_ingested_at: last,
            outbox_unpublished: c.outbox_unpublished,
            outbox_unindexed: c.outbox_unindexed,
        });
    let search = state.search.stats().await.ok().map(|s| SearchStatus {
        documents: s.documents,
        is_indexing: s.is_indexing,
    });
    let sources = sources_overview(&state.pool).await.ok().map(|rows| {
        let mut by_status = BTreeMap::new();
        let mut problems = Vec::new();
        for r in &rows {
            *by_status
                .entry(r.health.status.as_str().to_owned())
                .or_insert(0) += 1;
            if r.health.status.as_str() != "ok" && r.health.status.as_str() != "pending" {
                problems.push(SourceProblem {
                    id: r.health.id.clone(),
                    status: r.health.status.as_str(),
                    consecutive_failures: r.health.consecutive_failures,
                    last_error: r.health.last_error.clone(),
                });
            }
        }
        problems.sort_by_key(|p| std::cmp::Reverse(p.consecutive_failures));
        SourcesSummary {
            total: rows.len(),
            by_status,
            problems,
        }
    });
    let healthy = dependencies.iter().all(|d| d.ok);
    Ok(Json(SystemStatus {
        status: if healthy { "ok" } else { "degraded" },
        version: env!("CARGO_PKG_VERSION"),
        dependencies,
        pipeline,
        bus: bus_status(&state).await,
        search,
        sources,
    }))
}
