//! Configuration of the ingestion pipeline: sources, fetching, ingest scheduling, bus streams and
//! enrichment.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::app::ConfigIssue;
use crate::duration::HumanDuration;

/// Where source definitions live.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SourcesConfig {
    /// Directory of source YAML files (searched recursively); relative to the config dir.
    pub dir: PathBuf,
    /// Reload sources when files change (no restart needed).
    pub watch: bool,
}

/// Default polling bounds for sources that do not set their own.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PollDefaults {
    /// Shortest interval (used while a feed keeps producing new items).
    pub min_interval: HumanDuration,
    /// Longest interval (reached while a feed is quiet).
    pub max_interval: HumanDuration,
}

/// robots.txt handling.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RobotsConfig {
    /// Respect robots.txt (should only be disabled for sources you operate).
    pub enabled: bool,
    /// How long a fetched robots.txt is cached per host.
    pub cache_ttl: HumanDuration,
}

/// Where per-domain rate-limit counters live.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum RateLimitBackend {
    /// Process-local (correct for a single ingest replica).
    Memory,
    /// Redis (shared by all replicas).
    Redis,
}

/// Per-domain politeness limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DomainLimits {
    /// Requests per minute to one domain, across all replicas when the backend is Redis.
    pub requests_per_minute: u32,
    /// Concurrent requests to one domain per replica.
    pub max_concurrency: u32,
    /// Counter backend.
    pub backend: RateLimitBackend,
    /// Per-domain budgets that differ from `requests_per_minute` (domain → requests per minute;
    /// also applies to subdomains), e.g. an API whose plan allows more.
    #[serde(default)]
    pub overrides: std::collections::BTreeMap<String, u32>,
}

/// Circuit breaker per source.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CircuitBreakerConfig {
    /// Consecutive failed polls that open the circuit.
    pub failure_threshold: u32,
    /// How long an open circuit stays open before the next attempt.
    pub cooldown: HumanDuration,
}

/// HTTP fetching.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct FetchConfig {
    /// Product token of the User-Agent, e.g. `WireroomBot/0.1`.
    pub user_agent: String,
    /// Contact URL appended to the User-Agent so site owners can reach the operator.
    pub contact_url: String,
    /// TCP/TLS connect timeout.
    pub connect_timeout: HumanDuration,
    /// Whole-request timeout.
    pub request_timeout: HumanDuration,
    /// Responses larger than this are rejected.
    pub max_body_bytes: usize,
    /// Retries for retryable failures (timeouts, 429, 5xx) within one poll.
    pub max_retries: u32,
    /// First retry delay; doubles each attempt, with jitter.
    pub retry_base: HumanDuration,
    /// Upper bound for a retry delay (also caps `Retry-After`).
    pub retry_max: HumanDuration,
    /// robots.txt handling.
    pub robots: RobotsConfig,
    /// Per-domain limits.
    pub per_domain: DomainLimits,
    /// Circuit breaker.
    pub circuit_breaker: CircuitBreakerConfig,
    /// Default polling bounds.
    pub poll: PollDefaults,
    /// If non-empty, only these domains (and their subdomains) may be fetched.
    #[serde(default)]
    pub allow_domains: Vec<String>,
    /// Domains (and subdomains) that must never be fetched.
    #[serde(default)]
    pub deny_domains: Vec<String>,
}

impl FetchConfig {
    /// The full User-Agent header value.
    pub fn user_agent_header(&self) -> String {
        format!("{} (+{})", self.user_agent, self.contact_url)
    }
}

/// Ingest scheduling.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct IngestConfig {
    /// Concurrent polls per replica.
    pub concurrency: u32,
    /// How often the scheduler looks for due sources.
    pub tick: HumanDuration,
    /// How long a replica owns a claimed source before another may take it.
    pub lease: HumanDuration,
    /// Recently seen GUIDs remembered per source (avoids republishing unchanged entries).
    pub seen_guid_capacity: u32,
}

/// One JetStream stream.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamConfig {
    /// Stream name.
    pub name: String,
    /// Message retention.
    pub max_age: HumanDuration,
    /// De-duplication window for `Nats-Msg-Id`.
    pub duplicate_window: HumanDuration,
    /// Size cap in bytes (oldest messages are discarded first).
    pub max_bytes: i64,
}

/// JetStream streams.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct StreamsConfig {
    /// Raw items from ingest (`raw.>`).
    pub raw: StreamConfig,
    /// Enriched items (`items.>`).
    pub items: StreamConfig,
    /// Dead letters (`dlq.>`).
    pub dlq: StreamConfig,
}

/// Language detection.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct LanguageDetectionConfig {
    /// Minimum confidence for a detected language to override the source default.
    pub min_confidence: f64,
    /// Prior weight for the source's expected language (and the feed-declared language).
    /// Detector scores for those languages are multiplied by this before picking the winner,
    /// so short, name-heavy headlines are not misread as another language while clearly
    /// different text still wins. `1.0` disables the prior.
    pub expected_language_weight: f64,
}

/// Enricher worker.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct EnricherConfig {
    /// Durable consumer name on the RAW stream (shared by all replicas).
    pub consumer: String,
    /// Raw items processed concurrently per replica.
    pub concurrency: u32,
    /// Deliveries before a message goes to the dead-letter stream.
    pub max_deliver: i64,
    /// How long a delivery may stay unacknowledged.
    pub ack_wait: HumanDuration,
    /// Delay before a failed message is redelivered.
    pub retry_delay: HumanDuration,
    /// Outbox rows relayed per batch.
    pub outbox_batch: u32,
    /// Pause between outbox polls when idle.
    pub outbox_interval: HumanDuration,
    /// Summary length cap in characters.
    pub summary_max_chars: usize,
    /// Language detection.
    pub language: LanguageDetectionConfig,
    /// Directory with category rules, entity dictionaries, sentiment lexicon and stopwords;
    /// relative paths are resolved against the config dir.
    #[serde(default = "default_rules_dir")]
    pub rules_dir: std::path::PathBuf,
    /// Importance score formula.
    #[serde(default)]
    pub importance: ImportanceConfig,
    /// Near-duplicate story clustering.
    #[serde(default)]
    pub clustering: ClusteringConfig,
}

fn default_rules_dir() -> std::path::PathBuf {
    "rules".into()
}

/// Importance = Σ weight × factor, each factor in 0..=1 (documented in `docs/enrichment.md`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ImportanceConfig {
    /// Weight of the source reliability tier.
    pub tier_weight: f32,
    /// Weight of the category.
    pub category_weight: f32,
    /// Weight of known entities (people, organisations, companies; 3+ = full).
    pub entity_weight: f32,
    /// Weight of a place named in the text (title = full, summary = 0.6).
    pub place_weight: f32,
    /// Factor per reliability tier, best (1) first.
    pub tiers: Vec<f32>,
    /// Factor per top-level category id; others use `default_category`.
    pub categories: std::collections::BTreeMap<String, f32>,
    /// Factor for items without a listed category.
    pub default_category: f32,
    /// Added when a story is covered by several sources: `cluster_boost × min(n − 1, 5) / 5`.
    pub cluster_boost: f32,
}

impl Default for ImportanceConfig {
    fn default() -> Self {
        let categories = [
            ("conflict", 1.0),
            ("disaster", 1.0),
            ("politics", 0.8),
            ("economy-business", 0.7),
            ("health", 0.7),
            ("crime-law", 0.6),
            ("science-technology", 0.6),
            ("environment", 0.6),
            ("labour", 0.5),
            ("society", 0.5),
            ("weather", 0.5),
            ("education", 0.4),
            ("religion", 0.4),
            ("sport", 0.3),
            ("arts-culture", 0.3),
            ("lifestyle", 0.2),
            ("human-interest", 0.2),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_owned(), v))
        .collect();
        Self {
            tier_weight: 0.4,
            category_weight: 0.25,
            entity_weight: 0.15,
            place_weight: 0.2,
            tiers: vec![1.0, 0.8, 0.6, 0.45, 0.3],
            categories,
            default_category: 0.4,
            cluster_boost: 0.25,
        }
    }
}

/// Near-duplicate clustering of stories across outlets (key-term overlap).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct ClusteringConfig {
    /// Look for related items published within this distance of each other.
    pub window: HumanDuration,
    /// Key terms extracted per item.
    pub max_terms: usize,
    /// Minimum shared key terms.
    pub min_shared_terms: u32,
    /// Minimum Jaccard similarity of the key-term sets.
    pub min_similarity: f32,
}

impl Default for ClusteringConfig {
    fn default() -> Self {
        Self {
            window: HumanDuration::new(std::time::Duration::from_hours(36)),
            max_terms: 14,
            min_shared_terms: 3,
            min_similarity: 0.34,
        }
    }
}

fn positive(issues: &mut Vec<ConfigIssue>, field: &str, ok: bool) {
    if !ok {
        issues.push(ConfigIssue {
            field: field.into(),
            problem: "must be greater than zero".into(),
        });
    }
}

/// Validates the pipeline sections.
pub(crate) fn validate(
    fetch: &FetchConfig,
    ingest: &IngestConfig,
    streams: &StreamsConfig,
    enricher: &EnricherConfig,
    issues: &mut Vec<ConfigIssue>,
) {
    if fetch.user_agent.trim().is_empty() || fetch.user_agent.contains(['\r', '\n']) {
        issues.push(ConfigIssue {
            field: "fetch.user_agent".into(),
            problem: "must be a non-empty single line".into(),
        });
    }
    if url::Url::parse(&fetch.contact_url).is_err() {
        issues.push(ConfigIssue {
            field: "fetch.contact_url".into(),
            problem: "must be an absolute URL so site owners can contact the operator".into(),
        });
    }
    positive(
        issues,
        "fetch.request_timeout",
        !fetch.request_timeout.get().is_zero(),
    );
    positive(issues, "fetch.max_body_bytes", fetch.max_body_bytes > 0);
    positive(
        issues,
        "fetch.per_domain.requests_per_minute",
        fetch.per_domain.requests_per_minute > 0,
    );
    positive(
        issues,
        "fetch.per_domain.max_concurrency",
        fetch.per_domain.max_concurrency > 0,
    );
    positive(
        issues,
        "fetch.circuit_breaker.failure_threshold",
        fetch.circuit_breaker.failure_threshold > 0,
    );
    positive(
        issues,
        "fetch.poll.min_interval",
        !fetch.poll.min_interval.get().is_zero(),
    );
    if fetch.poll.min_interval > fetch.poll.max_interval {
        issues.push(ConfigIssue {
            field: "fetch.poll.min_interval".into(),
            problem: "must not exceed fetch.poll.max_interval".into(),
        });
    }
    if fetch.retry_base > fetch.retry_max {
        issues.push(ConfigIssue {
            field: "fetch.retry_base".into(),
            problem: "must not exceed fetch.retry_max".into(),
        });
    }
    positive(issues, "ingest.concurrency", ingest.concurrency > 0);
    positive(issues, "ingest.tick", !ingest.tick.get().is_zero());
    if ingest.lease <= fetch.request_timeout {
        issues.push(ConfigIssue {
            field: "ingest.lease".into(),
            problem: "must be longer than fetch.request_timeout".into(),
        });
    }
    for (field, stream) in [
        ("raw", &streams.raw),
        ("items", &streams.items),
        ("dlq", &streams.dlq),
    ] {
        let valid_name = !stream.name.is_empty()
            && stream
                .name
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-');
        if !valid_name {
            issues.push(ConfigIssue {
                field: format!("nats.streams.{field}.name"),
                problem: "must be non-empty and contain only A-Z, a-z, 0-9, '_' or '-'".into(),
            });
        }
        if stream.duplicate_window > stream.max_age {
            issues.push(ConfigIssue {
                field: format!("nats.streams.{field}.duplicate_window"),
                problem: "must not exceed max_age".into(),
            });
        }
    }
    validate_enricher(enricher, issues);
}

fn validate_enricher(enricher: &EnricherConfig, issues: &mut Vec<ConfigIssue>) {
    positive(issues, "enricher.concurrency", enricher.concurrency > 0);
    positive(issues, "enricher.max_deliver", enricher.max_deliver > 0);
    positive(issues, "enricher.outbox_batch", enricher.outbox_batch > 0);
    positive(
        issues,
        "enricher.summary_max_chars",
        enricher.summary_max_chars > 0,
    );
    let imp = &enricher.importance;
    let weights = [
        imp.tier_weight,
        imp.category_weight,
        imp.entity_weight,
        imp.place_weight,
    ];
    if weights.iter().any(|w| !(0.0..=1.0).contains(w)) || imp.tiers.is_empty() {
        issues.push(ConfigIssue {
            field: "enricher.importance".into(),
            problem: "weights must be within 0..=1 and `tiers` must not be empty".into(),
        });
    }
    let c = &enricher.clustering;
    if c.max_terms < 3 || c.min_shared_terms == 0 || !(0.0..=1.0).contains(&c.min_similarity) {
        issues.push(ConfigIssue {
            field: "enricher.clustering".into(),
            problem: "max_terms >= 3, min_shared_terms >= 1 and min_similarity within 0..=1".into(),
        });
    }
    let weight = enricher.language.expected_language_weight;
    if weight.is_nan() || weight < 1.0 {
        issues.push(ConfigIssue {
            field: "enricher.language.expected_language_weight".into(),
            problem: "must be at least 1.0".into(),
        });
    }
    if !(0.0..=1.0).contains(&enricher.language.min_confidence) {
        issues.push(ConfigIssue {
            field: "enricher.language.min_confidence".into(),
            problem: "must be within 0..=1".into(),
        });
    }
}
