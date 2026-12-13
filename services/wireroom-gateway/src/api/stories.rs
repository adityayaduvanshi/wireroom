//! Story clusters: `GET /v1/trending` and `GET /v1/clusters/{id}`.

use std::collections::HashMap;

use axum::Json;
use axum::extract::{Path, RawQuery, State};
use serde::Serialize;
use time::format_description::well_known::Rfc3339;
use ulid::Ulid;
use utoipa::ToSchema;
use wireroom_core::Item;
use wireroom_storage::clusters::ClusterRow;

use super::{parse_query, validate};
use crate::problem::Problem;
use crate::state::SharedState;

/// A story: the same news covered by one or more outlets.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct Story {
    /// Cluster id (use as the `cluster_id` filter).
    pub(crate) id: String,
    /// Title of the most important item.
    pub(crate) title: String,
    /// Items in the story (all time).
    pub(crate) item_count: i32,
    /// Distinct sources (all time).
    pub(crate) source_count: i32,
    /// Most common category.
    pub(crate) category: Option<String>,
    /// Most common country.
    pub(crate) country: Option<String>,
    /// Earliest item (RFC 3339).
    pub(crate) first_published_at: String,
    /// Latest item (RFC 3339).
    pub(crate) last_published_at: String,
    /// Highest importance of its items.
    pub(crate) top_importance: f32,
    /// Id of the most important item.
    pub(crate) lead_item_id: String,
}

impl From<ClusterRow> for Story {
    fn from(c: ClusterRow) -> Self {
        Self {
            id: c.id.to_string(),
            title: c.title,
            item_count: c.item_count,
            source_count: c.source_count,
            category: c.category,
            country: c.country,
            first_published_at: c.first_published_at.format(&Rfc3339).unwrap_or_default(),
            last_published_at: c.last_published_at.format(&Rfc3339).unwrap_or_default(),
            top_importance: wireroom_core::Importance::clamped(c.top_importance).into(),
            lead_item_id: c.lead_item_id.to_string(),
        }
    }
}

/// A trending story with its activity in the window.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrendingStory {
    /// The story.
    pub(crate) story: Story,
    /// Matching items in the window.
    pub(crate) items: i64,
    /// Matching items in the recent part of the window.
    pub(crate) recent: i64,
    /// Distinct sources in the window.
    pub(crate) sources: i64,
    /// Ranking score: `ln(1 + sources) × (recent rate + 0.2) / (earlier rate + 0.2)`.
    pub(crate) score: f64,
    /// The story's most important item.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) lead: Option<Item>,
}

/// Trending window.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrendingMeta {
    /// Window length in hours.
    pub(crate) window_hours: i32,
    /// Recent part of the window in hours.
    pub(crate) recent_hours: i32,
}

/// Trending stories.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct TrendingResponse {
    /// Stories, highest score first.
    pub(crate) data: Vec<TrendingStory>,
    /// Window used.
    pub(crate) meta: TrendingMeta,
}

/// One story with its items.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ClusterResponse {
    /// The story.
    pub(crate) cluster: Story,
    /// Its items, most important first (at most 100).
    pub(crate) items: Vec<Item>,
}

fn window_hours(raw: Option<&str>) -> Result<i32, Problem> {
    let Some(raw) = raw else { return Ok(24) };
    let parsed: wireroom_config::HumanDuration = raw
        .trim()
        .parse()
        .map_err(|_| Problem::bad_request("`window` must look like `6h` or `2d`"))?;
    let hours = i32::try_from(parsed.get().as_secs() / 3600).unwrap_or(i32::MAX);
    if !(1..=168).contains(&hours) {
        return Err(Problem::bad_request("`window` must be between 1h and 7d"));
    }
    Ok(hours)
}

/// Stories gaining coverage fastest, for any filter.
#[utoipa::path(
    get, path = "/v1/trending", tag = "stories",
    params(crate::openapi::FilterParams, crate::openapi::TrendingParams),
    responses(
        (status = 200, description = "Trending stories", body = TrendingResponse),
        (status = 400, description = "Invalid filter or parameters", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn trending(
    State(state): State<SharedState>,
    RawQuery(raw): RawQuery,
) -> Result<Json<TrendingResponse>, Problem> {
    let (filter, params) = parse_query(&state, raw.as_deref())?;
    let valid = validate(&state, &filter)?;
    if valid.q.is_some() {
        return Err(Problem::bad_request(
            "`q` is not supported for trending; filter by fields instead",
        ));
    }
    let limit = match params.limit.as_deref() {
        None => 10,
        Some(l) => l
            .trim()
            .parse::<i64>()
            .ok()
            .filter(|l| (1..=50).contains(l))
            .ok_or_else(|| Problem::bad_request("`limit` must be within 1..=50"))?,
    };
    let window = window_hours(params.window.as_deref())?;
    let recent = (window / 8).clamp(1, 6);
    let ranked = wireroom_storage::query::trending(&state.pool, &valid, window, recent, limit)
        .await
        .map_err(|e| Problem::internal(&e))?;
    let lead_ids: Vec<Ulid> = ranked.iter().map(|t| t.cluster.lead_item_id).collect();
    let mut leads: HashMap<Ulid, Item> =
        wireroom_storage::query::items_by_ids(&state.pool, &lead_ids)
            .await
            .map_err(|e| Problem::internal(&e))?
            .into_iter()
            .map(|i| (i.id, i))
            .collect();
    let data = ranked
        .into_iter()
        .map(|t| TrendingStory {
            lead: leads.remove(&t.cluster.lead_item_id),
            items: t.items,
            recent: t.recent,
            sources: t.sources,
            score: (t.score * 1000.0).round() / 1000.0,
            story: t.cluster.into(),
        })
        .collect();
    Ok(Json(TrendingResponse {
        data,
        meta: TrendingMeta {
            window_hours: window,
            recent_hours: recent,
        },
    }))
}

/// One story and its items.
#[utoipa::path(
    get, path = "/v1/clusters/{id}", tag = "stories",
    params(("id" = String, Path, description = "Cluster id (ULID)")),
    responses(
        (status = 200, description = "The story and its items", body = ClusterResponse),
        (status = 404, description = "No such story", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn cluster(
    State(state): State<SharedState>,
    Path(id): Path<String>,
) -> Result<Json<ClusterResponse>, Problem> {
    let id = Ulid::from_string(id.trim())
        .map_err(|_| Problem::bad_request(format!("`{id}` is not a ULID")))?;
    let row = wireroom_storage::clusters::get_cluster(&state.pool, id)
        .await
        .map_err(|e| Problem::internal(&e))?
        .ok_or_else(|| Problem::not_found(format!("no story `{id}`")))?;
    let items = wireroom_storage::clusters::cluster_items(&state.pool, id, 100)
        .await
        .map_err(|e| Problem::internal(&e))?;
    Ok(Json(ClusterResponse {
        cluster: row.into(),
        items,
    }))
}
