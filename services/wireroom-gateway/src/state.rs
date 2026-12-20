//! Shared application state.

use std::sync::Arc;

use sqlx::PgPool;
use wireroom_bus::Bus;
use wireroom_config::ApiLimits;
use wireroom_core::Taxonomy;
use wireroom_filter::FilterLimits;
use wireroom_search::SearchIndex;
use wireroom_telemetry::Readiness;

use crate::cursor::CursorCodec;

/// Everything handlers need. Cheap to clone (`Arc`).
pub(crate) struct AppState {
    pub(crate) pool: PgPool,
    pub(crate) search: Arc<dyn SearchIndex>,
    pub(crate) taxonomy: Arc<Taxonomy>,
    pub(crate) limits: ApiLimits,
    pub(crate) cursors: CursorCodec,
    pub(crate) bus: Option<Bus>,
    pub(crate) readiness: Readiness,
    pub(crate) enricher_consumer: String,
    /// Stream names (RAW, ITEMS, DLQ) for status reporting.
    pub(crate) stream_names: Vec<String>,
    /// Map layers.
    pub(crate) layers: Arc<crate::api::layers::Layers>,
    /// Market calendar.
    pub(crate) calendar: Arc<wireroom_core::MarketCalendar>,
    /// Retention defaults from configuration (stored overrides apply on top).
    pub(crate) retention_defaults: wireroom_core::RetentionSettings,
    /// Strong `ETag` of the taxonomy responses (content is immutable for the process lifetime).
    pub(crate) taxonomy_etag: String,
}

impl AppState {
    pub(crate) fn filter_limits(&self) -> FilterLimits {
        FilterLimits {
            max_values_per_field: self.limits.max_values_per_field,
            max_total_values: self.limits.max_total_values,
            max_query_chars: self.limits.max_query_chars,
        }
    }
}

/// Shared state handle.
pub(crate) type SharedState = Arc<AppState>;
