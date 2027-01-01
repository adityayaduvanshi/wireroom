//! OpenAPI 3.1 document (`/openapi.json`) and interactive docs (`/docs`).

use utoipa::{IntoParams, OpenApi};

/// Filter query parameters (documentation of the query-string form of `Filter`).
/// List parameters accept comma-separated values and/or repetition: `country=US,GB` or
/// `country=US&country=GB`. Values in one parameter are OR-ed; parameters are AND-ed.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)] // documentation only; parsing is done by `Filter::from_query`
pub(crate) struct FilterParams {
    /// Item types. Example: `news`
    #[param(example = "news")]
    r#type: Option<String>,
    /// Category ids or aliases (matches category or subcategory). Example: `politics,technology`
    #[param(example = "politics,technology")]
    category: Option<String>,
    /// Subcategory ids. Example: `election`
    #[param(example = "election")]
    subcategory: Option<String>,
    /// Items with any of these tags. Example: `climate change`
    #[param(example = "climate change")]
    tags: Option<String>,
    /// Items with all of these tags.
    tags_all: Option<String>,
    /// Continents. Example: `europe`
    #[param(example = "europe")]
    continent: Option<String>,
    /// UN M49 subregions (a sub-region includes its intermediate regions). Example: `southern-asia`
    #[param(example = "southern-asia")]
    subregion: Option<String>,
    /// ISO 3166-1 alpha-2 countries. Example: `IN,GB`
    #[param(example = "IN,GB")]
    country: Option<String>,
    /// ISO 3166-2 subdivisions. Example: `US-CA`
    #[param(example = "US-CA")]
    state: Option<String>,
    /// Cities (case-insensitive). Example: `London`
    #[param(example = "London")]
    city: Option<String>,
    /// Blocs; items from any member country. Example: `EU`
    #[param(example = "EU")]
    bloc: Option<String>,
    /// `local`, `national`, `international`.
    #[param(example = "international")]
    scope: Option<String>,
    /// ISO 639-1 languages. Example: `en,de`
    #[param(example = "en,de")]
    lang: Option<String>,
    /// Source ids (see `/v1/sources`). Example: `bbc-world`
    #[param(example = "bbc-world")]
    source: Option<String>,
    /// Only sources with reliability tier ≤ n (1 = most reliable). Example: `2`
    #[param(example = 2)]
    source_tier_max: Option<u8>,
    /// Any named entity (person, organization, place, ticker).
    entity: Option<String>,
    /// People.
    person: Option<String>,
    /// Organizations.
    org: Option<String>,
    /// Tickers (mentioned or quoted). Example: `AAPL`
    #[param(example = "AAPL")]
    ticker: Option<String>,
    /// Exchanges of market items.
    exchange: Option<String>,
    /// Full-text query (switches to the search engine; default sort becomes `relevance`). Example: `climate summit`
    #[param(example = "climate summit")]
    q: Option<String>,
    /// Minimum sentiment, -1..=1.
    sentiment_min: Option<f32>,
    /// Maximum sentiment, -1..=1.
    sentiment_max: Option<f32>,
    /// Minimum importance, 0..=1. Example: `0.5`
    #[param(example = 0.5)]
    importance_min: Option<f32>,
    /// Story cluster id (ULID).
    cluster_id: Option<String>,
    /// Published at or after: RFC 3339, or a duration ago (`1h`, `24h`, `7d`). Example: `24h`
    #[param(example = "24h")]
    from: Option<String>,
    /// Published before: RFC 3339, or a duration ago.
    to: Option<String>,
    /// Only items with (true) or without (false) an image.
    has_image: Option<bool>,
    /// Bounding box `min_lon,min_lat,max_lon,max_lat`. Example: `-10,35,30,60`
    #[param(example = "-10,35,30,60")]
    bbox: Option<String>,
    /// Radius search `lat,lon,radius_km`. Example: `51.5,-0.12,50`
    #[param(example = "51.5,-0.12,50")]
    near: Option<String>,
    /// Only items with (true) or without (false) coordinates.
    has_geo: Option<bool>,
    /// `exact`, `city`, `state`, `country`.
    geo_precision: Option<String>,
    /// Event kinds. Example: `earthquake`
    #[param(example = "earthquake")]
    event_kind: Option<String>,
    /// Minimum normalized event severity, 0..=1.
    severity_min: Option<f32>,
    /// Exclude categories.
    exclude_category: Option<String>,
    /// Exclude sources.
    exclude_source: Option<String>,
    /// Exclude countries (items without a country are kept).
    exclude_country: Option<String>,
    /// Exclude event kinds (items that are not events are kept). Example: `flight`
    #[param(example = "flight")]
    exclude_event_kind: Option<String>,
    /// Map layers (`/v1/layers`): items of any of these layers. Example: `earthquakes`
    #[param(example = "earthquakes")]
    layer: Option<String>,
}

/// Paging parameters.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub(crate) struct PageParams {
    /// `-published_at` (default), `-importance`, or `relevance` (requires `q`; default with `q`).
    #[param(example = "-published_at")]
    sort: Option<String>,
    /// Page size (default 20, max 100).
    #[param(example = 20)]
    limit: Option<usize>,
    /// `meta.next_cursor` of the previous page (bound to the same filter and sort).
    cursor: Option<String>,
}

/// Trending parameters.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub(crate) struct TrendingParams {
    /// Time window (`1h` … `7d`, default `24h`); the recent part is an eighth of it (1–6 h).
    #[param(example = "24h")]
    window: Option<String>,
    /// Stories to return (default 10, max 50).
    #[param(example = 10)]
    limit: Option<i64>,
}

/// Facet parameters.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub(crate) struct FacetParams {
    /// Facets to count: `type`, `category`, `subcategory`, `tags`, `continent`, `subregion`, `country`, `state`, `scope`, `lang`, `source`, `geo_precision`, `event_kind` (default: `type,category,country,lang,source`).
    #[param(example = "category,country,lang")]
    fields: Option<String>,
}

/// GeoJSON parameters.
#[derive(IntoParams)]
#[into_params(parameter_in = Query)]
#[allow(dead_code)]
pub(crate) struct GeoParams {
    /// Maximum items (default 1000, max 5000).
    limit: Option<usize>,
    /// Cluster points per Web Mercator tile at this zoom (0..=20).
    #[param(example = 4)]
    cluster_zoom: Option<u8>,
}

/// The API description.
#[derive(OpenApi)]
#[openapi(
    info(
        title = "Wireroom API",
        description = "Global news, world events and markets: one filter language for REST, WebSocket and SSE. No authentication; fair use is enforced per client IP with `RateLimit-*` headers. Errors are RFC 9457 `application/problem+json`.",
        license(name = "Apache-2.0")
    ),
    paths(
        crate::api::items::list,
        crate::api::items::search,
        crate::api::items::get_one,
        crate::api::items::facets,
        crate::api::geo::items,
        crate::api::meta::categories,
        crate::api::meta::regions,
        crate::api::meta::blocs,
        crate::api::meta::languages,
        crate::api::meta::sources,
        crate::api::status::status,
        crate::api::storage::storage,
        crate::api::stories::trending,
        crate::api::stories::cluster,
        crate::api::layers::list,
        crate::api::layers::features,
        crate::api::markets::quotes,
        crate::api::markets::quote_history,
        crate::api::markets::markets,
        crate::realtime::ws::handler,
        crate::realtime::sse::handler,
    ),
    components(schemas(wireroom_filter::Filter, wireroom_filter::NearSpec, wireroom_filter::FilterIssue)),
    tags(
        (name = "items", description = "Filter, search and page through items"),
        (name = "geo", description = "Map data"),
        (name = "taxonomy", description = "Categories, regions, blocs, languages"),
        (name = "sources", description = "Configured sources and their health"),
        (name = "system", description = "Pipeline status, database size and data retention"),
        (name = "stories", description = "Story clusters across outlets and what is trending"),
        (name = "markets", description = "Quotes (stocks, ETFs, crypto, forex), price history and market hours"),
        (name = "layers", description = "World-event map layers (earthquakes, storms, fires, warnings, flights)"),
        (name = "realtime", description = "Live delivery: WebSocket and Server-Sent Events"),
    )
)]
pub(crate) struct ApiDoc;
