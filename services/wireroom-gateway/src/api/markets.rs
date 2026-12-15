//! `GET /v1/quotes`, `GET /v1/quotes/{symbol}/history`, `GET /v1/markets`.

use axum::Json;
use axum::extract::{Path, Query, State};
use axum::http::header;
use axum::response::{IntoResponse, Response};
use serde::{Deserialize, Serialize};
use time::OffsetDateTime;
use utoipa::{IntoParams, ToSchema};
use wireroom_core::{ItemType, MarketState, Quote, Symbol};
use wireroom_filter::{Filter, FilterLimits};
use wireroom_storage::quotes::{Interval, history, latest_quotes};

use crate::problem::Problem;
use crate::state::SharedState;

const MAX_SYMBOLS: usize = 100;
const DEFAULT_QUOTES: i64 = 200;
const MAX_QUOTES: i64 = 500;
const MAX_CANDLES: i64 = 2000;

/// `/v1/quotes` parameters.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct QuotesParams {
    /// Comma-separated symbols (case-insensitive). Example: `AAPL,BTCUSDT,EURUSD`. Default: all.
    #[param(example = "AAPL,BTCUSDT")]
    symbols: Option<String>,
    /// Comma-separated kinds: `quote`, `crypto`, `forex`, `index`, `commodity`.
    #[serde(rename = "type")]
    #[param(rename = "type")]
    kind: Option<String>,
    /// Most quotes (default 200, max 500).
    limit: Option<i64>,
}

/// Latest quotes.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct QuotesBody {
    /// Latest quote per symbol, ordered by symbol.
    data: Vec<Quote>,
}

fn list(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The latest quote of each symbol.
#[utoipa::path(
    get, path = "/v1/quotes", tag = "markets",
    params(QuotesParams),
    responses(
        (status = 200, description = "Latest quotes", body = QuotesBody),
        (status = 400, description = "Invalid parameters", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn quotes(
    State(state): State<SharedState>,
    Query(params): Query<QuotesParams>,
) -> Result<Response, Problem> {
    let symbols = list(params.symbols.as_deref());
    if symbols.len() > MAX_SYMBOLS {
        return Err(Problem::bad_request(format!(
            "at most {MAX_SYMBOLS} symbols"
        )));
    }
    if let Some(bad) = symbols.iter().find(|s| Symbol::parse(s).is_err()) {
        return Err(Problem::bad_request(format!("invalid symbol `{bad}`")));
    }
    let kinds = list(params.kind.as_deref());
    if let Some(bad) = kinds
        .iter()
        .find(|k| !k.parse::<ItemType>().is_ok_and(ItemType::is_market))
    {
        return Err(Problem::bad_request(format!(
            "type `{bad}` is not one of quote, crypto, forex, index, commodity"
        )));
    }
    let limit = params.limit.unwrap_or(DEFAULT_QUOTES);
    if !(1..=MAX_QUOTES).contains(&limit) {
        return Err(Problem::bad_request(format!(
            "limit must be within 1..={MAX_QUOTES}"
        )));
    }
    let data = latest_quotes(&state.pool, &symbols, &kinds, limit)
        .await
        .map_err(|e| Problem::internal(&e))?;
    let mut response = Json(QuotesBody { data }).into_response();
    response.headers_mut().insert(
        header::CACHE_CONTROL,
        header::HeaderValue::from_static("public, max-age=5"),
    );
    Ok(response)
}

/// `/v1/quotes/{symbol}/history` parameters.
#[derive(Debug, Deserialize, IntoParams)]
#[into_params(parameter_in = Query)]
pub(crate) struct HistoryParams {
    /// Candle width: `1m`, `5m` (default), `1h`, `1d`.
    interval: Option<String>,
    /// Start (RFC 3339 or relative like `24h`). Default by interval: 1m → 6h, 5m → 48h,
    /// 1h → 30d, 1d → 365d.
    from: Option<String>,
    /// End (RFC 3339 or relative). Default: now.
    to: Option<String>,
}

/// One OHLC candle.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct CandleBody {
    /// Bucket start (RFC 3339).
    t: String,
    /// Open.
    o: f64,
    /// High.
    h: f64,
    /// Low.
    l: f64,
    /// Close.
    c: f64,
    /// Last reported volume in the bucket.
    #[serde(skip_serializing_if = "Option::is_none")]
    v: Option<f64>,
    /// Observations in the bucket.
    n: i64,
}

/// Price history.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct HistoryBody {
    /// Symbol.
    symbol: String,
    /// Candle width.
    interval: String,
    /// Candles, oldest first (at most 2000).
    data: Vec<CandleBody>,
}

/// OHLC candles of a symbol, from the stored observations (continuous aggregates).
#[utoipa::path(
    get, path = "/v1/quotes/{symbol}/history", tag = "markets",
    params(("symbol" = String, Path, description = "Symbol, e.g. `BTCUSDT`"), HistoryParams),
    responses(
        (status = 200, description = "Candles", body = HistoryBody),
        (status = 400, description = "Invalid parameters", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
        (status = 404, description = "Unknown symbol", body = crate::problem::ProblemBody, content_type = "application/problem+json"),
    )
)]
pub(crate) async fn quote_history(
    State(state): State<SharedState>,
    Path(symbol): Path<String>,
    Query(params): Query<HistoryParams>,
) -> Result<Json<HistoryBody>, Problem> {
    let symbol = Symbol::parse(&symbol)
        .map_err(|_| Problem::bad_request(format!("invalid symbol `{symbol}`")))?;
    let interval = match params.interval.as_deref() {
        None => Interval::M5,
        Some(i) => Interval::parse(i)
            .ok_or_else(|| Problem::bad_request("interval must be 1m, 5m, 1h or 1d"))?,
    };
    let default_from = match interval {
        Interval::M1 => "6h",
        Interval::M5 => "48h",
        Interval::H1 => "30d",
        Interval::D1 => "365d",
    };
    // Reuse the filter grammar's time parsing (RFC 3339 or relative).
    let now = OffsetDateTime::now_utc();
    let times = Filter {
        from: Some(params.from.unwrap_or_else(|| default_from.to_owned())),
        to: params.to,
        ..Filter::default()
    }
    .validate(&state.taxonomy, FilterLimits::default(), now)
    .map_err(Problem::invalid_filter)?;
    let from = times.from.unwrap_or(now);
    let to = times.to.unwrap_or(now + time::Duration::minutes(1));
    if from >= to {
        return Err(Problem::bad_request("`from` must be before `to`"));
    }
    let known = latest_quotes(&state.pool, &[symbol.to_string()], &[], 1)
        .await
        .map_err(|e| Problem::internal(&e))?;
    if known.is_empty() {
        return Err(Problem::not_found(format!("no quotes for `{symbol}`")));
    }
    let candles = history(
        &state.pool,
        symbol.as_str(),
        interval,
        from,
        to,
        MAX_CANDLES,
    )
    .await
    .map_err(|e| Problem::internal(&e))?;
    let data = candles
        .into_iter()
        .map(|c| CandleBody {
            t: c.t
                .format(&time::format_description::well_known::Rfc3339)
                .unwrap_or_default(),
            o: c.o,
            h: c.h,
            l: c.l,
            c: c.c,
            v: c.v,
            n: c.n,
        })
        .collect();
    Ok(Json(HistoryBody {
        symbol: symbol.to_string(),
        interval: interval.as_str().to_owned(),
        data,
    }))
}

/// The next session change of a market.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct NextChange {
    /// State after the change.
    state: MarketState,
    /// When (RFC 3339, UTC).
    at: String,
}

/// One exchange or market.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct MarketBody {
    /// Id (ISO 10383 MIC, or `CRYPTO` / `FX`).
    id: String,
    /// Name.
    name: String,
    /// Country (ISO 3166-1).
    #[serde(skip_serializing_if = "Option::is_none")]
    country: Option<String>,
    /// IANA time zone.
    timezone: String,
    /// Current session state.
    state: MarketState,
    /// Local time at the exchange.
    local_time: String,
    /// Next state change within about ten days.
    #[serde(skip_serializing_if = "Option::is_none")]
    next_change: Option<NextChange>,
    /// Whether holidays are configured (otherwise only weekdays and hours are known).
    holidays_configured: bool,
    /// Sessions, weekly window or `always_open`, as configured.
    #[schema(value_type = Object)]
    schedule: serde_json::Value,
}

/// Exchanges and markets.
#[derive(Debug, Serialize, ToSchema)]
pub(crate) struct MarketsBody {
    /// Configured exchanges, in configuration order.
    markets: Vec<MarketBody>,
}

/// Exchanges, trading hours and their current state (from `config/markets.yaml`).
#[utoipa::path(
    get, path = "/v1/markets", tag = "markets",
    responses((status = 200, description = "Markets", body = MarketsBody)),
)]
pub(crate) async fn markets(State(state): State<SharedState>) -> Json<MarketsBody> {
    let now = OffsetDateTime::now_utc();
    let markets = state
        .calendar
        .exchanges()
        .iter()
        .map(|x| {
            let spec = x.spec();
            let schedule = if spec.always_open {
                serde_json::json!({ "always_open": true })
            } else if let Some(week) = &spec.week {
                serde_json::json!({ "week": week })
            } else {
                serde_json::json!({ "sessions": spec.sessions })
            };
            MarketBody {
                id: spec.id.clone(),
                name: spec.name.clone(),
                country: spec.country.as_ref().map(ToString::to_string),
                timezone: spec.timezone.clone(),
                state: x.state_at(now),
                local_time: x.local_time(now),
                next_change: x.next_change(now).map(|(state, at)| NextChange {
                    state,
                    at: at
                        .format(&time::format_description::well_known::Rfc3339)
                        .unwrap_or_default(),
                }),
                holidays_configured: x.has_holidays(),
                schedule,
            }
        })
        .collect();
    Json(MarketsBody { markets })
}
