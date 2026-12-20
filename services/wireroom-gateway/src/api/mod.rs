//! `/v1` REST API.

pub(crate) mod geo;
pub(crate) mod items;
pub(crate) mod layers;
pub(crate) mod markets;
pub(crate) mod meta;
pub(crate) mod status;
pub(crate) mod storage;
pub(crate) mod stories;

use axum::Router;
use axum::http::{HeaderMap, HeaderValue, header};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use time::OffsetDateTime;
use wireroom_filter::{Filter, ValidFilter};

use crate::problem::Problem;
use crate::state::{AppState, SharedState};

/// Non-filter query parameters.
#[derive(Debug, Default)]
pub(crate) struct Params {
    pub(crate) sort: Option<String>,
    pub(crate) limit: Option<String>,
    pub(crate) cursor: Option<String>,
    pub(crate) fields: Option<String>,
    pub(crate) cluster_zoom: Option<String>,
    pub(crate) window: Option<String>,
}

/// Parses `?query` into a filter and endpoint parameters.
pub(crate) fn parse_query(
    state: &AppState,
    raw: Option<&str>,
) -> Result<(Filter, Params), Problem> {
    let raw = raw.unwrap_or_default();
    if raw.len() > state.limits.max_query_string_bytes {
        return Err(Problem::bad_request(format!(
            "query string longer than {} bytes; use POST /v1/items/search",
            state.limits.max_query_string_bytes
        )));
    }
    let (filter, reserved) = Filter::from_query(raw).map_err(Problem::invalid_filter)?;
    let mut params = Params::default();
    for (k, v) in reserved {
        match k.as_str() {
            "sort" => params.sort = Some(v),
            "limit" => params.limit = Some(v),
            "cursor" => params.cursor = Some(v),
            "fields" => params.fields = Some(v),
            "cluster_zoom" => params.cluster_zoom = Some(v),
            "window" => params.window = Some(v),
            _ => {} // client / translate_to: accepted, used by later milestones
        }
    }
    Ok((filter, params))
}

/// Validates a filter against the taxonomy and limits.
pub(crate) fn validate(state: &AppState, filter: &Filter) -> Result<ValidFilter, Problem> {
    filter
        .validate_with_layers(
            &state.taxonomy,
            &state.layers.filters,
            state.filter_limits(),
            OffsetDateTime::now_utc(),
        )
        .map_err(Problem::invalid_filter)
}

/// `200` with an `ETag`, or `304` when `If-None-Match` matches.
pub(crate) fn with_etag(
    headers: &HeaderMap,
    etag: &str,
    cache_control: &'static str,
    body: Response,
) -> Response {
    let matches = headers
        .get(header::IF_NONE_MATCH)
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.split(',').any(|t| t.trim() == etag || t.trim() == "*"));
    let mut response = if matches {
        axum::http::StatusCode::NOT_MODIFIED.into_response()
    } else {
        body
    };
    if let Ok(v) = HeaderValue::from_str(etag) {
        response.headers_mut().insert(header::ETAG, v);
    }
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        HeaderValue::from_static(cache_control),
    );
    response
}

/// The `/v1` routes.
pub(crate) fn router(state: SharedState) -> Router {
    Router::new()
        .route("/v1/items", get(items::list))
        .route("/v1/items/search", post(items::search))
        .route("/v1/items/{id}", get(items::get_one))
        .route("/v1/facets", get(items::facets))
        .route("/v1/geo/items", get(geo::items))
        .route("/v1/taxonomy/categories", get(meta::categories))
        .route("/v1/taxonomy/regions", get(meta::regions))
        .route("/v1/taxonomy/blocs", get(meta::blocs))
        .route("/v1/languages", get(meta::languages))
        .route("/v1/sources", get(meta::sources))
        .route("/v1/system/status", get(status::status))
        .route("/v1/system/storage", get(storage::storage))
        .route("/v1/trending", get(stories::trending))
        .route("/v1/clusters/{id}", get(stories::cluster))
        .route("/v1/layers", get(layers::list))
        .route("/v1/layers/{id}", get(layers::features))
        .route("/v1/quotes", get(markets::quotes))
        .route("/v1/quotes/{symbol}/history", get(markets::quote_history))
        .route("/v1/markets", get(markets::markets))
        .with_state(state)
}
