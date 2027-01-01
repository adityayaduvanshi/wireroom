//! The Wireroom filter language: one grammar for REST query parameters, JSON bodies, WebSocket
//! subscriptions and SSE.
//!
//! 1. [`Filter`]: the wire format (`Filter::from_query` for URLs, serde for JSON).
//! 2. [`Filter::validate`] → [`ValidFilter`]: strict validation and normalization against the
//!    taxonomy (aliases, blocs, sub-region expansion, relative times), with per-field errors.
//! 3. Compilers with identical semantics:
//!    * [`ValidFilter::matches`]: in-memory matcher (real-time fan-out; the reference semantics),
//!    * [`ValidFilter::push_sql`]: parameterized SQL for Postgres,
//!    * [`ValidFilter::to_meili`]: escaped Meilisearch filter expression.
//!
//! Semantics: values within a list field are OR-ed, fields are AND-ed; `category` matches an
//! item's category or subcategory; exclusions keep items that lack the field; `from` is inclusive
//! and `to` exclusive at millisecond precision; `q` requires every whitespace-separated term to
//! start a word (case-insensitively) in the title or summary — Meilisearch applies its own relevance
//! search for `q`, so `q` is the one field whose results may differ by engine.

pub mod error;
pub mod index;
pub mod matcher;
pub mod meili;
pub mod raw;
pub mod sql;
pub mod valid;

pub use error::{FilterError, FilterIssue};
pub use index::SubscriptionIndex;
pub use matcher::QuoteMatcher;
pub use raw::{Filter, NearSpec, RESERVED_PARAMS};
pub use valid::{BBox, FilterLimits, LayerFilters, Near, ValidFilter};
