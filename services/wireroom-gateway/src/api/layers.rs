//! `GET /v1/layers` and `GET /v1/layers/{id}`: map layers from `config/layers.yaml`.

use std::path::Path;

use axum::Json;
use axum::extract::{Path as UrlPath, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use serde_json::{Value, json};
use time::OffsetDateTime;
use utoipa::ToSchema;
use wireroom_config::{LayerDefinition, load_layers};
use wireroom_core::Taxonomy;
use wireroom_filter::{Filter, FilterLimits, LayerFilters};
use wireroom_storage::query::{LayerQuery, layer_items};

use super::geo::feature;
use super::{parse_query, with_etag};
use crate::problem::Problem;
use crate::state::SharedState;

/// Loaded layers: definitions for `/v1/layers`, filters for the `layer` filter field.
pub(crate) struct Layers {
    pub(crate) definitions: Vec<LayerDefinition>,
    pub(crate) filters: LayerFilters,
    pub(crate) etag: String,
}

impl Layers {
    /// Loads `path` and checks every layer filter against the taxonomy, so a broken layer stops
    /// startup instead of failing requests.
    pub(crate) fn load(path: &Path, taxonomy: &Taxonomy) -> Result<Self, String> {
        let definitions = load_layers(path).map_err(|e| e.to_string())?;
        let mut filters = Vec::new();
        for def in &definitions {
            let filter: Filter = serde_json::from_value(def.filter.clone())
                .map_err(|e| format!("layer `{}`: invalid filter: {e}", def.id))?;
            filter
                .validate(taxonomy, FilterLimits::default(), OffsetDateTime::now_utc())
                .map_err(|e| format!("layer `{}`: {e}", def.id))?;
            filters.push((def.id.clone(), filter));
        }
        let etag = {
            use sha2::{Digest, Sha256};
            let bytes = serde_json::to_vec(&definitions).unwrap_or_default();
            format!("\"{}\"", hex::encode(&Sha256::digest(bytes)[..12]))
        };
        Ok(Self {
            definitions,
            filters: LayerFilters::new(filters),
            etag,
        })
    }
}

/// Display hints of a layer.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LayerStyleBody {
    /// Icon name (clients map it to their icon set).
    icon: String,
    /// Base colour `#rrggbb`.
    color: String,
    /// Colours from low to high severity; interpolate by the feature's `severity` (0..1).
    severity_colors: Vec<String>,
    /// Marker radius in pixels at severity 0 and 1.
    radius: [f32; 2],
    /// Fill opacity of areas.
    fill_opacity: f32,
}

/// A map layer.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LayerBody {
    /// Stable id; also usable as the `layer` filter value.
    id: String,
    /// Display name.
    name: String,
    /// What the layer shows and where it comes from.
    description: String,
    /// The layer's item filter (same grammar as `/v1/items`).
    #[schema(value_type = Object)]
    filter: Value,
    /// Display hints.
    style: LayerStyleBody,
    /// Shown by default.
    default_on: bool,
    /// Suggested refetch interval in seconds.
    refresh_interval_s: u64,
    /// Default time window in seconds (ignored for `active_only` layers unless `from` is given).
    window_s: u64,
    /// Only events still in effect.
    active_only: bool,
    /// Most features per request.
    max_features: u32,
    /// Data attribution.
    attribution: String,
    /// GeoJSON endpoint.
    href: String,
}

/// Response of `/v1/layers`.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct LayersBody {
    /// All layers, in configuration order.
    layers: Vec<LayerBody>,
}

fn body(def: &LayerDefinition) -> LayerBody {
    LayerBody {
        id: def.id.clone(),
        name: def.name.clone(),
        description: def.description.clone(),
        filter: def.filter.clone(),
        style: LayerStyleBody {
            icon: def.style.icon.clone(),
            color: def.style.color.clone(),
            severity_colors: def.style.severity_colors.clone(),
            radius: def.style.radius,
            fill_opacity: def.style.fill_opacity,
        },
        default_on: def.default_on,
        refresh_interval_s: def.refresh_interval.get().as_secs(),
        window_s: def.window.get().as_secs(),
        active_only: def.active_only,
        max_features: def.max_features,
        attribution: def.attribution.clone(),
        href: format!("/v1/layers/{}", def.id),
    }
}

/// Map layer definitions.
#[utoipa::path(
    get, path = "/v1/layers", tag = "layers",
    responses((status = 200, description = "Layer definitions", body = LayersBody)),
)]
pub(crate) async fn list(State(state): State<SharedState>, headers: HeaderMap) -> Response {
    let layers = &state.layers;
    let response = Json(LayersBody {
        layers: layers.definitions.iter().map(body).collect(),
    })
    .into_response();
    with_etag(&headers, &layers.etag, "public, max-age=300", response)
}

/// One layer as GeoJSON.
#[utoipa::path(
    get, path = "/v1/layers/{id}", tag = "layers",
    params(
        ("id" = String, Path, description = "Layer id"),
        ("bbox" = Option<String>, Query, description = "`minLon,minLat,maxLon,maxLat`: features whose footprint intersects the box"),
        ("from" = Option<String>, Query, description = "Published at or after (RFC 3339 or relative like `24h`); default: the layer window, none for `active_only` layers"),
        ("to" = Option<String>, Query, description = "Published before"),
        ("limit" = Option<u32>, Query, description = "Most features (default and maximum: the layer's `max_features`)"),
    ),
    responses(
        (status = 200, description = "GeoJSON FeatureCollection, highest severity first", body = Object, content_type = "application/geo+json"),
        (status = 400, description = "Invalid parameters", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
        (status = 404, description = "Unknown layer", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn features(
    State(state): State<SharedState>,
    UrlPath(id): UrlPath<String>,
    RawQuery(raw): RawQuery,
) -> Result<([(axum::http::HeaderName, &'static str); 1], Json<Value>), Problem> {
    let Some(def) = state.layers.definitions.iter().find(|l| l.id == id) else {
        return Err(Problem::not_found(format!(
            "no layer `{id}` (see /v1/layers)"
        )));
    };
    let (query, params) = parse_query(&state, raw.as_deref())?;
    let extra = Filter {
        bbox: None,
        from: None,
        to: None,
        ..query.clone()
    };
    if extra != Filter::default() {
        return Err(Problem::bad_request(
            "/v1/layers/{id} accepts only bbox, from, to and limit; use /v1/items?layer= for more",
        ));
    }
    let now = OffsetDateTime::now_utc();
    let window = format!("{}s", def.window.get().as_secs());
    let filter = Filter {
        layer: vec![def.id.clone()],
        from: query
            .from
            .clone()
            .or_else(|| (!def.active_only).then_some(window)),
        to: query.to.clone(),
        ..Filter::default()
    };
    let valid = filter
        .validate_with_layers(
            &state.taxonomy,
            &state.layers.filters,
            state.filter_limits(),
            now,
        )
        .map_err(Problem::invalid_filter)?;
    let area = match query.bbox.as_deref() {
        Some(&[min_lon, min_lat, max_lon, max_lat])
            if (-180.0..=180.0).contains(&min_lon)
                && (-180.0..=180.0).contains(&max_lon)
                && (-90.0..=90.0).contains(&min_lat)
                && (-90.0..=90.0).contains(&max_lat)
                && min_lon < max_lon
                && min_lat < max_lat =>
        {
            Some([min_lon, min_lat, max_lon, max_lat])
        }
        Some(_) => {
            return Err(Problem::bad_request(
                "bbox must be minLon,minLat,maxLon,maxLat within WGS84 ranges",
            ));
        }
        None => None,
    };
    let max = def.max_features;
    let limit = match params.limit.as_deref() {
        None => max,
        Some(l) => l
            .trim()
            .parse::<u32>()
            .ok()
            .filter(|l| (1..=max).contains(l))
            .ok_or_else(|| Problem::bad_request(format!("limit must be within 1..={max}")))?,
    };
    let items = layer_items(
        &state.pool,
        &valid,
        LayerQuery {
            active_only: def.active_only,
            now,
            area,
            limit: i64::from(limit),
        },
    )
    .await
    .map_err(|e| Problem::internal(&e))?;
    let features: Vec<Value> = items
        .iter()
        .filter_map(|item| item.geo.map(|g| feature(item, g)))
        .collect();
    Ok((
        [(axum::http::header::CONTENT_TYPE, "application/geo+json")],
        Json(json!({
            "type": "FeatureCollection",
            "features": features,
            "meta": { "layer": def.id, "count": features.len(), "attribution": def.attribution },
        })),
    ))
}
