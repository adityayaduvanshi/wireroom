//! Reference data: taxonomy, languages, sources.

use axum::Json;
use axum::extract::State;
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use time::OffsetDateTime;
use utoipa::ToSchema;
use wireroom_core::{Bloc, Category, Continent, Country, Language, Subregion};
use wireroom_storage::query::sources_overview;

use super::with_etag;
use crate::problem::Problem;
use crate::state::SharedState;

const TAXONOMY_CACHE: &str = "public, max-age=3600";

/// All categories (IPTC Media Topics and custom), flat with `parent` links.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CategoriesResponse {
    /// Categories; top-level ones have no `parent`.
    pub(crate) categories: Vec<Category>,
}

/// Continents, UN M49 subregions and ISO countries.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct RegionsResponse {
    /// Continents.
    pub(crate) continents: Vec<Continent>,
    /// Sub-regions and intermediate regions (`parent` set for the latter).
    pub(crate) subregions: Vec<Subregion>,
    /// Countries.
    pub(crate) countries: Vec<Country>,
}

/// Blocs.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct BlocsResponse {
    /// Blocs and their member countries.
    pub(crate) blocs: Vec<Bloc>,
}

/// Languages.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LanguagesResponse {
    /// ISO 639-1 languages.
    pub(crate) languages: Vec<Language>,
}

fn cached<T: Serialize>(state: &SharedState, headers: &HeaderMap, body: T) -> Response {
    with_etag(
        headers,
        &state.taxonomy_etag,
        TAXONOMY_CACHE,
        Json(body).into_response(),
    )
}

/// Category taxonomy.
#[utoipa::path(get, path = "/v1/taxonomy/categories", tag = "taxonomy",
    responses((status = 200, body = CategoriesResponse), (status = 304, description = "Not modified")))]
pub(crate) async fn categories(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let body = CategoriesResponse {
        categories: state.taxonomy.data().categories.clone(),
    };
    cached(&state, &headers, body)
}

/// Region taxonomy.
#[utoipa::path(get, path = "/v1/taxonomy/regions", tag = "taxonomy",
    responses((status = 200, body = RegionsResponse), (status = 304, description = "Not modified")))]
pub(crate) async fn regions(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let d = state.taxonomy.data();
    let body = RegionsResponse {
        continents: d.continents.clone(),
        subregions: d.subregions.clone(),
        countries: d.countries.clone(),
    };
    cached(&state, &headers, body)
}

/// Blocs.
#[utoipa::path(get, path = "/v1/taxonomy/blocs", tag = "taxonomy",
    responses((status = 200, body = BlocsResponse), (status = 304, description = "Not modified")))]
pub(crate) async fn blocs(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let body = BlocsResponse {
        blocs: state.taxonomy.data().blocs.clone(),
    };
    cached(&state, &headers, body)
}

/// Languages.
#[utoipa::path(get, path = "/v1/languages", tag = "taxonomy",
    responses((status = 200, body = LanguagesResponse), (status = 304, description = "Not modified")))]
pub(crate) async fn languages(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let body = LanguagesResponse {
        languages: state.taxonomy.data().languages.clone(),
    };
    cached(&state, &headers, body)
}

/// Health of one source.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SourceHealthView {
    /// `ok`, `degraded`, `circuit_open`, `pending` or `disabled`.
    pub(crate) status: &'static str,
    /// Next scheduled poll.
    #[serde(with = "time::serde::rfc3339")]
    pub(crate) next_poll_at: OffsetDateTime,
    /// Current polling interval in seconds.
    pub(crate) interval_seconds: u64,
    /// Last successful poll.
    #[serde(
        with = "time::serde::rfc3339::option",
        skip_serializing_if = "Option::is_none"
    )]
    pub(crate) last_success_at: Option<OffsetDateTime>,
    /// Last error message.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_error: Option<String>,
    /// Last error category.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_error_kind: Option<String>,
    /// Failed polls in a row.
    pub(crate) consecutive_failures: i32,
    /// Total polls.
    pub(crate) polls_total: i64,
    /// Total failed polls.
    pub(crate) failures_total: i64,
    /// New items published so far.
    pub(crate) items_total: i64,
    /// Last fetch latency.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) last_latency_ms: Option<i32>,
}

/// A source with metadata and health.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SourceView {
    /// Source id (filter value for `source`).
    pub(crate) id: String,
    /// Adapter type.
    #[serde(rename = "type")]
    pub(crate) kind: String,
    /// Display name.
    pub(crate) name: String,
    /// Feed URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) url: Option<String>,
    /// Publisher domain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) domain: Option<String>,
    /// Reliability tier (1 = best).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) reliability_tier: Option<u64>,
    /// Enrichment defaults (language, category, region, scope).
    pub(crate) defaults: serde_json::Value,
    /// Health.
    pub(crate) health: SourceHealthView,
}

/// Sources.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct SourcesResponse {
    /// All configured sources.
    pub(crate) sources: Vec<SourceView>,
}

/// Configured sources with health.
#[utoipa::path(get, path = "/v1/sources", tag = "sources", responses((status = 200, body = SourcesResponse)))]
pub(crate) async fn sources(
    State(state): State<SharedState>,
) -> Result<Json<SourcesResponse>, Problem> {
    let rows = sources_overview(&state.pool)
        .await
        .map_err(|e| Problem::internal(&e))?;
    let sources = rows
        .into_iter()
        .map(|row| {
            let d = &row.definition;
            let h = row.health;
            let text = |k: &str| d.get(k).and_then(|v| v.as_str()).map(str::to_owned);
            SourceView {
                url: text("url"),
                domain: text("domain"),
                reliability_tier: d
                    .get("reliability_tier")
                    .and_then(serde_json::Value::as_u64),
                defaults: d.get("defaults").cloned().unwrap_or_default(),
                id: h.id,
                kind: h.kind,
                name: h.name,
                health: SourceHealthView {
                    status: h.status.as_str(),
                    next_poll_at: h.next_poll_at,
                    interval_seconds: h.interval.as_secs(),
                    last_success_at: h.last_success_at,
                    last_error: h.last_error,
                    last_error_kind: h.last_error_kind,
                    consecutive_failures: h.consecutive_failures,
                    polls_total: h.polls_total,
                    failures_total: h.failures_total,
                    items_total: h.items_total,
                    last_latency_ms: h.last_latency_ms,
                },
            }
        })
        .collect();
    Ok(Json(SourcesResponse { sources }))
}
