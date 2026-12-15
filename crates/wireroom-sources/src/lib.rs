//! Wireroom source adapters.
//!
//! * [`Source`]: the adapter trait (poll or stream).
//! * [`SourceRegistry`]: builds adapters from YAML definitions by `type`.
//! * [`FetchContext`]: the shared, polite HTTP client (robots.txt, per-domain rate limits and
//!   concurrency, conditional requests, retries with backoff and jitter).
//! * [`policy`]: adaptive polling intervals and the circuit breaker.
//! * Adapters: [`rss`], [`gdelt`] and the world-event adapters in [`events`].

pub mod definition;
pub mod error;
pub mod events;
pub mod fetch;
pub mod gdelt;
pub mod markets;
pub mod policy;
pub mod ratelimit;
pub mod registry;
pub mod robots;
pub mod rss;
pub mod source;

pub use definition::{DefinitionError, PollOverride, SourceDefinition, load_definitions};
pub use error::{ErrorKind, SourceError};
pub use fetch::{Conditional, FetchContext, Fetched};
pub use ratelimit::{DomainLimiter, MemoryLimiter, RedisLimiter, RedisReadiness};
pub use registry::{
    AdapterFactory, Registered, RegistryError, SkippedSource, SourceRegistry, builtin_factories,
};
pub use source::{RawItemSink, SeenSet, SharedSource, Source, SourceKind, SourceState};
