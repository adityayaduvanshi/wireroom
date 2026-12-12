//! Items: list (`GET /v1/items`), search (`POST /v1/items/search`), one item, facets.

use std::collections::BTreeMap;

use axum::Json;
use axum::extract::rejection::JsonRejection;
use axum::extract::{Path, RawQuery, State};
use axum::http::HeaderMap;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use ulid::Ulid;
use utoipa::ToSchema;
use wireroom_core::Item;
use wireroom_filter::meili::attrs;
use wireroom_filter::{Filter, ValidFilter};
use wireroom_search::{MAX_TOTAL_HITS, SearchRequest, SearchSort};
use wireroom_storage::query::{Keyset, ListSort, items_by_ids, list_items};

use super::{parse_query, validate, with_etag};
use crate::cursor::{Cursor, Position, filter_hash};
use crate::problem::Problem;
use crate::state::{AppState, SharedState};

/// Paging metadata.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct PageMeta {
    /// Pass as `cursor` to get the next page; absent on the last page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) next_cursor: Option<String>,
    /// Items in this page.
    pub(crate) count: usize,
    /// Estimated number of matches (search engine only).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total_estimate: Option<usize>,
    /// Applied sort.
    pub(crate) sort: String,
    /// `postgres` (structured filters) or `search` (full text).
    pub(crate) engine: &'static str,
}

/// A page of items.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct ItemsPage {
    /// Items.
    pub(crate) data: Vec<Item>,
    /// Paging.
    pub(crate) meta: PageMeta,
}

/// Body of `POST /v1/items/search`.
#[derive(Debug, Default, Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
pub(crate) struct SearchBody {
    /// The filter (same fields as the `GET /v1/items` query parameters).
    #[serde(default)]
    pub(crate) filter: Filter,
    /// `-published_at` (default), `-importance`, or `relevance` (requires `q`).
    #[serde(default)]
    pub(crate) sort: Option<String>,
    /// Page size.
    #[serde(default)]
    pub(crate) limit: Option<usize>,
    /// Cursor from the previous page.
    #[serde(default)]
    pub(crate) cursor: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Sort {
    Published,
    Importance,
    Relevance,
}

impl Sort {
    fn parse(value: Option<&str>, has_q: bool) -> Result<Self, Problem> {
        match value.map(str::trim) {
            None | Some("") => Ok(if has_q {
                Self::Relevance
            } else {
                Self::Published
            }),
            Some("-published_at") => Ok(Self::Published),
            Some("-importance") => Ok(Self::Importance),
            Some("relevance") if has_q => Ok(Self::Relevance),
            Some("relevance") => Err(Problem::bad_request("sort=relevance requires q")),
            Some(other) => Err(Problem::bad_request(format!(
                "unknown sort `{other}`; use -published_at, -importance or relevance"
            ))),
        }
    }

    fn as_str(self) -> &'static str {
        match self {
            Self::Published => "-published_at",
            Self::Importance => "-importance",
            Self::Relevance => "relevance",
        }
    }

    fn list_sort(self) -> ListSort {
        if self == Self::Importance {
            ListSort::ImportanceDesc
        } else {
            ListSort::PublishedDesc
        }
    }

    fn search_sort(self) -> SearchSort {
        match self {
            Self::Published => SearchSort::PublishedDesc,
            Self::Importance => SearchSort::ImportanceDesc,
            Self::Relevance => SearchSort::Relevance,
        }
    }
}

fn page_size(state: &AppState, raw: Option<usize>) -> Result<usize, Problem> {
    let size = raw.unwrap_or(state.limits.default_page_size);
    if size == 0 || size > state.limits.max_page_size {
        return Err(Problem::bad_request(format!(
            "limit must be within 1..={}",
            state.limits.max_page_size
        )));
    }
    Ok(size)
}

async fn from_database(
    state: &AppState,
    valid: &ValidFilter,
    sort: Sort,
    hash: &str,
    after: Option<Keyset>,
    limit: usize,
) -> Result<ItemsPage, Problem> {
    let effective = if sort == Sort::Relevance {
        Sort::Published
    } else {
        sort
    };
    let rows = list_items(
        &state.pool,
        valid,
        effective.list_sort(),
        after,
        i64::try_from(limit + 1).unwrap_or(101),
    )
    .await
    .map_err(|e| Problem::internal(&e))?;
    let more = rows.len() > limit;
    let rows: Vec<(Item, Keyset)> = rows.into_iter().take(limit).collect();
    let next_cursor = more.then(|| rows.last()).flatten().map(|(_, k)| {
        state.cursors.encode(&Cursor {
            s: sort.as_str().to_owned(),
            f: hash.to_owned(),
            pos: Position::Keyset {
                p: i64::try_from(k.published_at.unix_timestamp_nanos()).unwrap_or(i64::MAX),
                i: k.importance,
                id: k.id.to_string(),
            },
        })
    });
    let data: Vec<Item> = rows.into_iter().map(|(i, _)| i).collect();
    Ok(ItemsPage {
        meta: PageMeta {
            next_cursor,
            count: data.len(),
            total_estimate: None,
            sort: effective.as_str().into(),
            engine: "postgres",
        },
        data,
    })
}

async fn from_search(
    state: &AppState,
    valid: &ValidFilter,
    sort: Sort,
    hash: &str,
    offset: usize,
    limit: usize,
) -> Result<ItemsPage, wireroom_search::SearchError> {
    let limit = limit.min(MAX_TOTAL_HITS.saturating_sub(offset));
    let page = state
        .search
        .search(&SearchRequest {
            filter: valid,
            sort: sort.search_sort(),
            offset,
            limit,
        })
        .await?;
    let data = items_by_ids(&state.pool, &page.ids)
        .await
        .map_err(|e| wireroom_search::SearchError::Engine(format!("loading hits: {e}")))?;
    let reached = offset + page.ids.len();
    let more = page.ids.len() == limit
        && limit > 0
        && page.estimated_total.is_none_or(|t| t > reached)
        && reached < MAX_TOTAL_HITS;
    let next_cursor = more.then(|| {
        state.cursors.encode(&Cursor {
            s: sort.as_str().to_owned(),
            f: hash.to_owned(),
            pos: Position::Offset { o: reached },
        })
    });
    Ok(ItemsPage {
        meta: PageMeta {
            next_cursor,
            count: data.len(),
            total_estimate: page.estimated_total,
            sort: sort.as_str().into(),
            engine: "search",
        },
        data,
    })
}

/// Shared listing logic for GET and POST.
async fn run(
    state: &AppState,
    filter: &Filter,
    sort: Option<&str>,
    limit: Option<usize>,
    cursor: Option<&str>,
) -> Result<ItemsPage, Problem> {
    let valid = validate(state, filter)?;
    let sort = Sort::parse(sort, valid.q.is_some())?;
    let limit = page_size(state, limit)?;
    let hash = filter_hash(
        &serde_json::to_string(filter).unwrap_or_default(),
        sort.as_str(),
    );
    let cursor = match cursor.map(str::trim).filter(|c| !c.is_empty()) {
        Some(token) => Some(
            state
                .cursors
                .decode(token, sort.as_str(), &hash)
                .map_err(|e| Problem::bad_request(e.to_string()))?,
        ),
        None => None,
    };
    match cursor.map(|c| c.pos) {
        Some(Position::Keyset { p, i, id }) => {
            let published_at = time::OffsetDateTime::from_unix_timestamp_nanos(i128::from(p))
                .map_err(|_| Problem::bad_request("malformed cursor"))?;
            let id =
                Ulid::from_string(&id).map_err(|_| Problem::bad_request("malformed cursor"))?;
            from_database(
                state,
                &valid,
                sort,
                &hash,
                Some(Keyset {
                    published_at,
                    importance: i,
                    id,
                }),
                limit,
            )
            .await
        }
        Some(Position::Offset { o }) => from_search(state, &valid, sort, &hash, o, limit)
            .await
            .map_err(|e| Problem::unavailable(format!("search is unavailable: {e}"))),
        None if valid.q.is_some() => {
            match from_search(state, &valid, sort, &hash, 0, limit).await {
                Ok(page) => Ok(page),
                Err(e) => {
                    tracing::warn!(error = %e, "search unavailable; falling back to database substring search");
                    metrics::counter!("wireroom_gateway_search_fallbacks_total").increment(1);
                    from_database(state, &valid, sort, &hash, None, limit).await
                }
            }
        }
        None => from_database(state, &valid, sort, &hash, None, limit).await,
    }
}

fn parse_limit(raw: Option<&str>) -> Result<Option<usize>, Problem> {
    raw.map(|l| {
        l.trim()
            .parse::<usize>()
            .map_err(|_| Problem::bad_request("limit must be a positive integer"))
    })
    .transpose()
}

/// List items matching a filter.
#[utoipa::path(
    get, path = "/v1/items", tag = "items",
    params(crate::openapi::FilterParams, crate::openapi::PageParams),
    responses(
        (status = 200, description = "A page of items, newest first unless `sort` says otherwise", body = ItemsPage),
        (status = 400, description = "Invalid filter or parameters", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
        (status = 429, description = "Rate limited", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn list(
    State(state): State<SharedState>,
    RawQuery(raw): RawQuery,
) -> Result<Json<ItemsPage>, Problem> {
    let (filter, params) = parse_query(&state, raw.as_deref())?;
    let limit = parse_limit(params.limit.as_deref())?;
    run(
        &state,
        &filter,
        params.sort.as_deref(),
        limit,
        params.cursor.as_deref(),
    )
    .await
    .map(Json)
}

/// Search items with a JSON filter body (same semantics as `GET /v1/items`).
#[utoipa::path(
    post, path = "/v1/items/search", tag = "items",
    request_body = SearchBody,
    responses(
        (status = 200, description = "A page of items", body = ItemsPage),
        (status = 400, description = "Invalid body or filter", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn search(
    State(state): State<SharedState>,
    body: Result<Json<SearchBody>, JsonRejection>,
) -> Result<Json<ItemsPage>, Problem> {
    let Json(body) = body.map_err(|e| Problem::bad_request(e.body_text()))?;
    run(
        &state,
        &body.filter,
        body.sort.as_deref(),
        body.limit,
        body.cursor.as_deref(),
    )
    .await
    .map(Json)
}

/// One item by id.
#[utoipa::path(
    get, path = "/v1/items/{id}", tag = "items",
    params(("id" = String, Path, description = "Item id (ULID)")),
    responses(
        (status = 200, description = "The item (supports `If-None-Match`)", body = Item),
        (status = 304, description = "Not modified"),
        (status = 404, description = "No such item", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn get_one(
    State(state): State<SharedState>,
    Path(id): Path<String>,
    headers: HeaderMap,
) -> Result<Response, Problem> {
    let ulid = Ulid::from_string(id.trim())
        .map_err(|_| Problem::bad_request(format!("`{id}` is not a ULID")))?;
    let item = wireroom_storage::items::get_item(&state.pool, ulid)
        .await
        .map_err(|e| Problem::internal(&e))?
        .ok_or_else(|| Problem::not_found(format!("no item `{ulid}`")))?;
    let etag = format!(
        "\"{}-{}\"",
        item.id,
        item.updated_at.unix_timestamp_nanos() / 1_000_000
    );
    Ok(with_etag(
        &headers,
        &etag,
        "no-cache",
        Json(item).into_response(),
    ))
}

/// One facet value and its count.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FacetValue {
    /// Value.
    pub(crate) value: String,
    /// Matching items.
    pub(crate) count: usize,
}

/// Facet counts.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct FacetsResponse {
    /// Estimated number of matching items.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) total_estimate: Option<usize>,
    /// Facet name → values, most frequent first.
    pub(crate) facets: BTreeMap<String, Vec<FacetValue>>,
}

const DEFAULT_FACETS: &[&str] = &["type", "category", "country", "lang", "source"];

/// Counts per field value for the items matching a filter.
#[utoipa::path(
    get, path = "/v1/facets", tag = "items",
    params(crate::openapi::FilterParams, crate::openapi::FacetParams),
    responses(
        (status = 200, description = "Facet counts", body = FacetsResponse),
        (status = 400, description = "Invalid filter or facet name", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
        (status = 503, description = "Search engine unavailable", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn facets(
    State(state): State<SharedState>,
    RawQuery(raw): RawQuery,
) -> Result<Json<FacetsResponse>, Problem> {
    let (filter, params) = parse_query(&state, raw.as_deref())?;
    let valid = validate(&state, &filter)?;
    let requested: Vec<String> = params.fields.as_deref().map_or_else(
        || DEFAULT_FACETS.iter().map(|s| (*s).to_owned()).collect(),
        |f| {
            f.split(',')
                .map(|s| s.trim().to_owned())
                .filter(|s| !s.is_empty())
                .collect()
        },
    );
    let mut fields = Vec::with_capacity(requested.len());
    for name in &requested {
        let attr = attrs::FACETS
            .iter()
            .find(|(api, _)| api == name)
            .map(|(_, a)| *a)
            .ok_or_else(|| {
                let known: Vec<&str> = attrs::FACETS.iter().map(|(api, _)| *api).collect();
                Problem::bad_request(format!(
                    "unknown facet `{name}`; available: {}",
                    known.join(", ")
                ))
            })?;
        fields.push((name.clone(), attr));
    }
    let attr_names: Vec<&str> = fields.iter().map(|(_, a)| *a).collect();
    let (counts, total) = state
        .search
        .facets(&valid, &attr_names)
        .await
        .map_err(|e| Problem::unavailable(format!("search is unavailable: {e}")))?;
    let mut facets = BTreeMap::new();
    for (name, attr) in fields {
        let mut values: Vec<FacetValue> = counts.get(attr).map_or_else(Vec::new, |m| {
            m.iter()
                .map(|(v, c)| FacetValue {
                    value: v.clone(),
                    count: *c,
                })
                .collect()
        });
        values.sort_by(|a, b| b.count.cmp(&a.count).then_with(|| a.value.cmp(&b.value)));
        facets.insert(name, values);
    }
    Ok(Json(FacetsResponse {
        total_estimate: total,
        facets,
    }))
}
