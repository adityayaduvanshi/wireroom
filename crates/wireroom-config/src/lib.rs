//! Wireroom configuration.
//!
//! * [`ConfigLoader`] merges `config/default.yaml`, `config/<WIREROOM_ENV>.yaml` and `WIREROOM__*`
//!   environment overrides (`WIREROOM__DATABASE__URL=...`), then validates the result.
//! * [`load_taxonomy`] reads `config/taxonomy/*.yaml` into a validated [`wireroom_core::Taxonomy`].
//!
//! YAML is parsed with `serde-saphyr` (see ADR-0001).

pub mod app;
pub mod duration;
pub mod layers;
pub mod load;
pub mod markets;
pub mod pipeline;
pub mod secret;
pub mod taxonomy;

pub use app::{
    AdminConfig, ApiLimits, ApiRateLimit, AppConfig, ConfigIssue, DatabaseConfig, GatewayConfig,
    LogFormat, MarketsConfig, MeilisearchConfig, NatsConfig, OpsConfig, OverflowPolicy,
    RealtimeConfig, RedisConfig, RetentionConfig, ServicesConfig, TaxonomyConfig, TelemetryConfig,
};
pub use duration::HumanDuration;
pub use layers::{LayerDefinition, LayerLoadError, LayerStyle, load_layers};
pub use load::{ConfigError, ConfigLoader};
pub use markets::{MarketsLoadError, load_markets};
pub use pipeline::{
    CircuitBreakerConfig, ClusteringConfig, DomainLimits, EnricherConfig, FetchConfig,
    ImportanceConfig, IngestConfig, LanguageDetectionConfig, PollDefaults, RateLimitBackend,
    RobotsConfig, SourcesConfig, StreamConfig, StreamsConfig,
};
pub use secret::Secret;
pub use taxonomy::{TaxonomyLoadError, load_taxonomy, load_taxonomy_data};
