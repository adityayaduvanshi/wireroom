//! Quote storage: the `quotes` time series, the latest quote per symbol, and OHLC candles from the
//! continuous aggregates (migration 0008, ADR-0016).

use sqlx::{PgPool, QueryBuilder, Row};
use time::OffsetDateTime;
use wireroom_core::Quote;

use crate::StorageError;

fn enum_str<T: serde::Serialize>(value: Option<&T>) -> Option<String> {
    value
        .and_then(|v| serde_json::to_value(v).ok())
        .and_then(|v| v.as_str().map(str::to_owned))
}

/// Writes a batch of observations and advances the latest quote of each symbol, in one
/// transaction. Re-delivered observations (same symbol and time) are ignored. Returns how many
/// rows were new.
pub async fn insert_quotes(pool: &PgPool, quotes: &[Quote]) -> Result<u64, StorageError> {
    if quotes.is_empty() {
        return Ok(0);
    }
    let mut tx = pool.begin().await?;
    let mut qb = QueryBuilder::new(
        "INSERT INTO quotes (symbol, ts, kind, exchange, price, change, change_pct, volume,
             currency, market_state, source_id, provider) ",
    );
    qb.push_values(quotes, |mut b, q| {
        let m = &q.market;
        b.push_bind(m.symbol.as_str().to_owned())
            .push_bind(q.ts)
            .push_bind(q.kind.as_str())
            .push_bind(m.exchange.clone())
            .push_bind(m.price)
            .push_bind(m.change)
            .push_bind(m.change_pct)
            .push_bind(m.volume)
            .push_bind(m.currency.as_ref().map(|c| c.as_str().to_owned()))
            .push_bind(enum_str(m.market_state.as_ref()))
            .push_bind(q.source.as_str().to_owned())
            .push_bind(q.provider.clone());
    });
    qb.push(" ON CONFLICT (symbol, ts) DO NOTHING");
    let inserted = qb.build().execute(&mut *tx).await?.rows_affected();

    // Latest per symbol within the batch, then upsert only if newer than what is stored.
    let mut latest: Vec<&Quote> = Vec::new();
    for q in quotes {
        match latest
            .iter_mut()
            .find(|l| l.market.symbol == q.market.symbol)
        {
            Some(l) if l.ts < q.ts => *l = q,
            Some(_) => {}
            None => latest.push(q),
        }
    }
    let mut qb = QueryBuilder::new("INSERT INTO quote_latest (symbol, kind, ts, doc) ");
    let docs: Vec<(String, &'static str, OffsetDateTime, serde_json::Value)> = latest
        .iter()
        .map(|q| {
            Ok((
                q.market.symbol.as_str().to_owned(),
                q.kind.as_str(),
                q.ts,
                serde_json::to_value(q)?,
            ))
        })
        .collect::<Result<_, serde_json::Error>>()?;
    qb.push_values(docs, |mut b, (symbol, kind, ts, doc)| {
        b.push_bind(symbol)
            .push_bind(kind)
            .push_bind(ts)
            .push_bind(doc);
    });
    qb.push(
        " ON CONFLICT (symbol) DO UPDATE SET kind = EXCLUDED.kind, ts = EXCLUDED.ts,
              doc = EXCLUDED.doc, updated_at = now()
          WHERE quote_latest.ts <= EXCLUDED.ts",
    );
    qb.build().execute(&mut *tx).await?;
    tx.commit().await?;
    Ok(inserted)
}

/// Latest quotes: of `symbols` (case-insensitive) when given, else of every symbol, optionally
/// only of some kinds; ordered by symbol.
pub async fn latest_quotes(
    pool: &PgPool,
    symbols: &[String],
    kinds: &[String],
    limit: i64,
) -> Result<Vec<Quote>, StorageError> {
    let upper: Vec<String> = symbols.iter().map(|s| s.to_uppercase()).collect();
    let rows = sqlx::query_scalar!(
        "SELECT doc FROM quote_latest
         WHERE (cardinality($1::text[]) = 0 OR symbol = ANY($1))
           AND (cardinality($2::text[]) = 0 OR kind = ANY($2))
         ORDER BY symbol LIMIT $3",
        &upper,
        kinds,
        limit
    )
    .fetch_all(pool)
    .await?;
    rows.into_iter()
        .map(|doc| Ok(serde_json::from_value(doc)?))
        .collect()
}

/// Candle width, backed by one continuous aggregate.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Interval {
    /// 1 minute (`quotes_1m`).
    M1,
    /// 5 minutes (`quotes_5m`).
    M5,
    /// 1 hour (`quotes_1h`).
    H1,
    /// 1 day (`quotes_1d`).
    D1,
}

impl Interval {
    /// Parses `1m`, `5m`, `1h`, `1d`.
    pub fn parse(s: &str) -> Option<Self> {
        match s {
            "1m" => Some(Self::M1),
            "5m" => Some(Self::M5),
            "1h" => Some(Self::H1),
            "1d" => Some(Self::D1),
            _ => None,
        }
    }

    /// Stable string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::M1 => "1m",
            Self::M5 => "5m",
            Self::H1 => "1h",
            Self::D1 => "1d",
        }
    }

    /// Bucket width.
    pub fn duration(self) -> time::Duration {
        match self {
            Self::M1 => time::Duration::minutes(1),
            Self::M5 => time::Duration::minutes(5),
            Self::H1 => time::Duration::hours(1),
            Self::D1 => time::Duration::days(1),
        }
    }
}

/// One OHLC candle.
#[derive(Debug, Clone, PartialEq, serde::Serialize)]
pub struct Candle {
    /// Bucket start.
    #[serde(with = "time::serde::rfc3339")]
    pub t: OffsetDateTime,
    /// First price.
    pub o: f64,
    /// Highest price.
    pub h: f64,
    /// Lowest price.
    pub l: f64,
    /// Last price.
    pub c: f64,
    /// Last reported volume in the bucket (sources report cumulative or 24h volume).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub v: Option<f64>,
    /// Observations in the bucket.
    pub n: i64,
}

/// Candles of `symbol` in `[from, to)`, oldest first, at most `limit`.
pub async fn history(
    pool: &PgPool,
    symbol: &str,
    interval: Interval,
    from: OffsetDateTime,
    to: OffsetDateTime,
    limit: i64,
) -> Result<Vec<Candle>, StorageError> {
    macro_rules! select {
        ($view:literal) => {
            concat!(
                "SELECT bucket, open, high, low, close, volume, ticks FROM ",
                $view,
                " WHERE symbol = $1 AND bucket >= $2 AND bucket < $3 ORDER BY bucket LIMIT $4"
            )
        };
    }
    let sql: &'static str = match interval {
        Interval::M1 => select!("quotes_1m"),
        Interval::M5 => select!("quotes_5m"),
        Interval::H1 => select!("quotes_1h"),
        Interval::D1 => select!("quotes_1d"),
    };
    let rows = sqlx::query(sql)
        .bind(symbol.to_uppercase())
        .bind(from)
        .bind(to)
        .bind(limit)
        .fetch_all(pool)
        .await?;
    rows.into_iter()
        .map(|r| {
            Ok(Candle {
                t: r.try_get("bucket")?,
                o: r.try_get("open")?,
                h: r.try_get("high")?,
                l: r.try_get("low")?,
                c: r.try_get("close")?,
                v: r.try_get("volume")?,
                n: r.try_get("ticks")?,
            })
        })
        .collect()
}
