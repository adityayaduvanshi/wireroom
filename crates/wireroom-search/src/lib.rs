//! Search index for Wireroom.
//!
//! [`SearchIndex`] is the abstraction the gateway and enricher use; [`MeiliSearch`] implements
//! it on Meilisearch. The index holds a flattened, filter-oriented copy of each item
//! ([`SearchDocument`]); Postgres stays the source of truth, so search returns ids and callers
//! load full items from the database.

mod document;
mod meili;

use async_trait::async_trait;
use ulid::Ulid;
use wireroom_core::Item;
use wireroom_filter::ValidFilter;

pub use document::SearchDocument;
pub use meili::{MAX_TOTAL_HITS, MeiliClient, MeiliReadiness, MeiliSearch};

/// Search failed.
#[derive(Debug, thiserror::Error)]
pub enum SearchError {
    /// The engine returned an error or could not be reached.
    #[error("search engine error: {0}")]
    Engine(String),
    /// An indexing task did not succeed.
    #[error("indexing task failed: {0}")]
    Task(String),
}

/// Result ordering.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SearchSort {
    /// Engine relevance (only meaningful with `q`).
    Relevance,
    /// Newest first.
    PublishedDesc,
    /// Most important first, then newest.
    ImportanceDesc,
}

/// A search request.
#[derive(Debug, Clone)]
pub struct SearchRequest<'a> {
    /// Validated filter (its `q` is the full-text query).
    pub filter: &'a ValidFilter,
    /// Ordering.
    pub sort: SearchSort,
    /// Hits to skip.
    pub offset: usize,
    /// Hits to return.
    pub limit: usize,
}

/// One page of hits.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchPage {
    /// Item ids in result order.
    pub ids: Vec<Ulid>,
    /// Engine estimate of all matching items.
    pub estimated_total: Option<usize>,
}

/// Facet counts: facet name → value → count.
pub type Facets = std::collections::BTreeMap<String, std::collections::BTreeMap<String, usize>>;

/// Index statistics.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct IndexStats {
    /// Indexed documents.
    pub documents: usize,
    /// Whether the engine is processing updates.
    pub is_indexing: bool,
}

/// A full-text + faceted search index over items.
#[async_trait]
pub trait SearchIndex: Send + Sync {
    /// Creates the index if needed and applies settings (idempotent).
    async fn ensure_ready(&self) -> Result<(), SearchError>;
    /// Adds or replaces items; returns after the engine has applied them.
    async fn upsert(&self, items: &[Item]) -> Result<(), SearchError>;
    /// Removes items.
    async fn delete(&self, ids: &[Ulid]) -> Result<(), SearchError>;
    /// Runs a search.
    async fn search(&self, request: &SearchRequest<'_>) -> Result<SearchPage, SearchError>;
    /// Counts values of `fields` (attribute names) among items matching `filter`.
    async fn facets(
        &self,
        filter: &ValidFilter,
        fields: &[&str],
    ) -> Result<(Facets, Option<usize>), SearchError>;
    /// Index statistics.
    async fn stats(&self) -> Result<IndexStats, SearchError>;
}
