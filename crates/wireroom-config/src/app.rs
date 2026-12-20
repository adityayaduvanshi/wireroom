//! Typed application configuration shared by every Wireroom binary.

use std::collections::{BTreeMap, HashMap};
use std::net::SocketAddr;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use url::Url;
use wireroom_core::{RetentionSettings, RetentionTarget};

use crate::duration::HumanDuration;
use crate::secret::Secret;

/// Root configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AppConfig {
    /// Environment name (`development`, `production`, ...). Set from `WIREROOM_ENV` by the loader.
    pub environment: String,
    /// Logging and metrics.
    pub telemetry: TelemetryConfig,
    /// PostgreSQL.
    pub database: DatabaseConfig,
    /// NATS JetStream.
    pub nats: NatsConfig,
    /// Meilisearch.
    pub meilisearch: MeilisearchConfig,
    /// Redis.
    pub redis: RedisConfig,
    /// Taxonomy files.
    pub taxonomy: TaxonomyConfig,
    /// Per-service operational listeners.
    pub services: ServicesConfig,
    /// Public API gateway.
    pub gateway: GatewayConfig,
    /// Source definition files.
    pub sources: crate::pipeline::SourcesConfig,
    /// HTTP fetching.
    pub fetch: crate::pipeline::FetchConfig,
    /// Ingest scheduling.
    pub ingest: crate::pipeline::IngestConfig,
    /// Enricher worker.
    pub enricher: crate::pipeline::EnricherConfig,
    /// Market data.
    pub markets: MarketsConfig,
    /// Data retention job (defaults; the admin page overrides them in the database).
    pub retention: RetentionConfig,
    /// Internal admin API and page. Never served on the public listener.
    pub admin: AdminConfig,
}

/// Data retention configuration (ADR-0017).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RetentionConfig {
    /// How often the retention job runs.
    pub interval: HumanDuration,
    /// Rows deleted per statement.
    pub batch_size: u32,
    /// Most rows deleted per target per run (the rest wait for the next run).
    pub max_rows_per_run: u64,
    /// Database storage quota in bytes (`null` = none), e.g. 524288000 for 500 MB.
    pub quota_bytes: Option<u64>,
    /// Share of the quota (percent) above which retention times are halved.
    pub pressure_pct: u8,
    /// Retention per target (`null` = forever) until changed on the admin page.
    pub defaults: BTreeMap<RetentionTarget, Option<HumanDuration>>,
}

impl RetentionConfig {
    /// The configured defaults as settings (not validated; see [`AppConfig::validate`]).
    pub fn default_settings(&self) -> RetentionSettings {
        RetentionSettings {
            policies: self
                .defaults
                .iter()
                .map(|(target, keep)| (*target, keep.map(|d| d.get().as_secs())))
                .collect(),
            paused: false,
            quota_bytes: self.quota_bytes,
            pressure_pct: self.pressure_pct,
        }
    }
}

/// Internal admin API configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct AdminConfig {
    /// Listener of the admin API (served by `wireroom-intel-worker`). Keep it on a loopback
    /// address, or publish it only to the host's loopback (docker compose does).
    pub listen: SocketAddr,
    /// Browser origins allowed to call the admin API (the dashboard's `/admin` page).
    pub allowed_origins: Vec<String>,
    /// Accepted `Host` header names (DNS-rebinding protection).
    pub allowed_hosts: Vec<String>,
}

/// Market data configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MarketsConfig {
    /// Market calendar file (relative to the config directory).
    pub calendar_file: PathBuf,
    /// Quote batches are written at least this often.
    pub write_interval: HumanDuration,
    /// Largest quote batch.
    pub write_batch: usize,
}

/// Log output format.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LogFormat {
    /// One JSON object per line (default; for log shippers).
    Json,
    /// Human-readable, colored output for local development.
    Pretty,
}

/// Logging and metrics configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TelemetryConfig {
    /// Log format.
    pub log_format: LogFormat,
    /// `tracing` env-filter directives, e.g. `info,wireroom_gateway=debug`. `RUST_LOG` overrides it.
    pub log_filter: String,
    /// Per-check timeout for `/readyz`.
    pub readiness_timeout: HumanDuration,
}

/// PostgreSQL configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DatabaseConfig {
    /// Connection URL (`postgres://user:pass@host:5432/db`).
    pub url: Secret<Url>,
    /// Pool upper bound.
    pub max_connections: u32,
    /// Connections kept open when idle.
    pub min_connections: u32,
    /// How long to wait for a pooled connection.
    pub acquire_timeout: HumanDuration,
    /// Apply pending migrations on startup (services that own the schema only).
    pub run_migrations: bool,
}

/// NATS configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NatsConfig {
    /// Server URL (`nats://host:4222`).
    pub url: Url,
    /// JetStream streams.
    pub streams: crate::pipeline::StreamsConfig,
}

/// Meilisearch configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct MeilisearchConfig {
    /// Base URL (`http://host:7700`).
    pub url: Url,
    /// API key (master or scoped key).
    #[serde(default)]
    pub api_key: Option<Secret<String>>,
    /// Name (uid) of the items index.
    pub index: String,
}

/// Redis configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RedisConfig {
    /// URL (`redis://host:6379/0`).
    pub url: Secret<Url>,
}

/// Taxonomy configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct TaxonomyConfig {
    /// Directory with taxonomy YAML files; relative paths are resolved against the config dir.
    pub dir: PathBuf,
}

/// Operational listener of one service (`/healthz`, `/readyz`, `/metrics`).
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct OpsConfig {
    /// Bind address.
    pub ops_listen: SocketAddr,
}

/// Operational listeners per service.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ServicesConfig {
    /// `wireroom-ingest`.
    pub ingest: OpsConfig,
    /// `wireroom-enricher`.
    pub enricher: OpsConfig,
    /// `wireroom-gateway`.
    pub gateway: OpsConfig,
    /// `wireroom-intel-worker`.
    pub intel_worker: OpsConfig,
}

/// Public API gateway configuration.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GatewayConfig {
    /// Public bind address.
    pub listen: SocketAddr,
    /// Per-request timeout.
    pub request_timeout: HumanDuration,
    /// Maximum request body size in bytes.
    pub body_limit_bytes: usize,
    /// Allowed CORS origins; `["*"]` allows any origin.
    pub cors_allowed_origins: Vec<String>,
    /// How long to wait for in-flight requests on shutdown.
    pub shutdown_grace: HumanDuration,
    /// HMAC key that signs pagination cursors (at least 16 characters).
    pub cursor_secret: Secret<String>,
    /// Per-client rate limiting.
    pub rate_limit: ApiRateLimit,
    /// Request and filter limits.
    pub limits: ApiLimits,
    /// WebSocket / SSE delivery.
    pub realtime: RealtimeConfig,
    /// Map layer definitions (relative to the config directory).
    pub layers_file: PathBuf,
}

/// What to do when a client cannot keep up.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum OverflowPolicy {
    /// Drop the oldest queued messages and tell the client how many were dropped.
    DropOldest,
    /// Close the connection (the client reconnects and catches up with `since`).
    Disconnect,
}

/// Real-time delivery settings and per-client limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct RealtimeConfig {
    /// Concurrent WebSocket/SSE connections per client IP (per gateway replica).
    pub max_connections_per_ip: u32,
    /// Subscriptions per connection.
    pub max_subscriptions_per_connection: u32,
    /// Largest accepted client message in bytes.
    pub max_message_bytes: usize,
    /// Client messages per second per connection (burst = this value).
    pub client_messages_per_second: u32,
    /// Outgoing messages queued per connection before the overflow policy applies.
    pub send_queue: usize,
    /// Overflow policy.
    pub overflow: OverflowPolicy,
    /// Server ping interval.
    pub ping_interval: HumanDuration,
    /// Close connections silent for this long.
    pub idle_timeout: HumanDuration,
    /// Maximum items replayed by `since` / `Last-Event-ID`.
    pub catchup_limit: u32,
    /// Oldest point a `since` catch-up may reach back to.
    pub catchup_max_age: HumanDuration,
    /// SSE keep-alive comment interval.
    pub sse_keepalive: HumanDuration,
    /// Interval of `system` channel updates.
    pub system_interval: HumanDuration,
    /// At most one quote update per symbol per connection in this interval (latest wins).
    pub quote_coalesce: HumanDuration,
}

impl Default for RealtimeConfig {
    /// The values of `config/default.yaml`.
    fn default() -> Self {
        use std::time::Duration;
        Self {
            max_connections_per_ip: 50,
            max_subscriptions_per_connection: 20,
            max_message_bytes: 65_536,
            client_messages_per_second: 20,
            send_queue: 1024,
            overflow: OverflowPolicy::DropOldest,
            ping_interval: HumanDuration::new(Duration::from_secs(20)),
            idle_timeout: HumanDuration::new(Duration::from_secs(60)),
            catchup_limit: 1000,
            catchup_max_age: HumanDuration::new(Duration::from_hours(24)),
            sse_keepalive: HumanDuration::new(Duration::from_secs(15)),
            system_interval: HumanDuration::new(Duration::from_secs(10)),
            quote_coalesce: HumanDuration::new(Duration::from_millis(250)),
        }
    }
}

/// Per-client (IP) rate limiting of the public API.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiRateLimit {
    /// Requests per client per minute (fixed window).
    pub requests_per_minute: u32,
    /// Counter backend (`redis` is correct across replicas).
    pub backend: crate::pipeline::RateLimitBackend,
    /// Proxies whose `X-Forwarded-For` is trusted (CIDRs, e.g. `10.0.0.0/8`).
    #[serde(default)]
    pub trusted_proxies: Vec<String>,
}

/// Request and filter limits.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ApiLimits {
    /// Page size when `limit` is omitted.
    pub default_page_size: usize,
    /// Largest allowed `limit`.
    pub max_page_size: usize,
    /// Values allowed in one filter list field.
    pub max_values_per_field: usize,
    /// Values allowed across all filter fields.
    pub max_total_values: usize,
    /// Maximum `q` length in characters.
    pub max_query_chars: usize,
    /// Maximum raw query-string length in bytes.
    pub max_query_string_bytes: usize,
}

/// A configuration problem.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("{field}: {problem}")]
pub struct ConfigIssue {
    /// Dotted path of the offending field.
    pub field: String,
    /// What is wrong.
    pub problem: String,
}

fn check_scheme(issues: &mut Vec<ConfigIssue>, field: &str, url: &Url, allowed: &[&str]) {
    if !allowed.contains(&url.scheme()) {
        issues.push(ConfigIssue {
            field: field.into(),
            problem: format!("scheme must be one of {allowed:?}, got `{}`", url.scheme()),
        });
    }
    if url.host_str().is_none_or(str::is_empty) {
        issues.push(ConfigIssue {
            field: field.into(),
            problem: "URL has no host".into(),
        });
    }
}

impl AppConfig {
    fn validate_api(&self, issues: &mut Vec<ConfigIssue>) {
        let g = &self.gateway;
        let mut push = |field: &str, problem: &str| {
            issues.push(ConfigIssue {
                field: field.into(),
                problem: problem.into(),
            });
        };
        if g.cursor_secret.expose().chars().count() < 16 {
            push("gateway.cursor_secret", "must be at least 16 characters");
        }
        if g.rate_limit.requests_per_minute == 0 {
            push(
                "gateway.rate_limit.requests_per_minute",
                "must be at least 1",
            );
        }
        for (i, cidr) in g.rate_limit.trusted_proxies.iter().enumerate() {
            if cidr.parse::<ipnet::IpNet>().is_err() && cidr.parse::<std::net::IpAddr>().is_err() {
                issues.push(ConfigIssue {
                    field: format!("gateway.rate_limit.trusted_proxies[{i}]"),
                    problem: format!("`{cidr}` is not an IP address or CIDR"),
                });
            }
        }
        let l = &g.limits;
        let mut push = |field: &str, problem: &str| {
            issues.push(ConfigIssue {
                field: field.into(),
                problem: problem.into(),
            });
        };
        if l.default_page_size == 0 || l.default_page_size > l.max_page_size {
            push(
                "gateway.limits.default_page_size",
                "must be within 1..=max_page_size",
            );
        }
        if l.max_page_size == 0 || l.max_page_size > 1000 {
            push("gateway.limits.max_page_size", "must be within 1..=1000");
        }
        if l.max_values_per_field == 0 || l.max_total_values < l.max_values_per_field {
            push(
                "gateway.limits.max_total_values",
                "must be >= max_values_per_field > 0",
            );
        }
        let r = &g.realtime;
        if r.max_connections_per_ip == 0
            || r.max_subscriptions_per_connection == 0
            || r.send_queue == 0
        {
            push(
                "gateway.realtime",
                "connection, subscription and queue limits must be > 0",
            );
        }
        if r.max_message_bytes < 256 || r.client_messages_per_second == 0 {
            push(
                "gateway.realtime",
                "max_message_bytes must be >= 256 and client_messages_per_second > 0",
            );
        }
        if r.ping_interval.get().is_zero() || r.idle_timeout <= r.ping_interval {
            push(
                "gateway.realtime.idle_timeout",
                "must be longer than ping_interval (> 0)",
            );
        }
        if l.max_query_chars == 0 || l.max_query_string_bytes < 64 {
            push(
                "gateway.limits",
                "max_query_chars must be > 0 and max_query_string_bytes >= 64",
            );
        }
    }

    fn validate_cors(&self, issues: &mut Vec<ConfigIssue>) {
        for (i, origin) in self.gateway.cors_allowed_origins.iter().enumerate() {
            let valid = origin == "*"
                || Url::parse(origin).is_ok_and(|u| {
                    matches!(u.scheme(), "http" | "https") && u.path() == "/" && u.query().is_none()
                });
            if !valid {
                issues.push(ConfigIssue {
                    field: format!("gateway.cors_allowed_origins[{i}]"),
                    problem: format!(
                        "`{origin}` is not `*` or an http(s) origin like https://example.com"
                    ),
                });
            }
        }
    }

    fn validate_listeners(&self, issues: &mut Vec<ConfigIssue>) {
        let listeners = [
            ("gateway.listen", self.gateway.listen),
            (
                "services.ingest.ops_listen",
                self.services.ingest.ops_listen,
            ),
            (
                "services.enricher.ops_listen",
                self.services.enricher.ops_listen,
            ),
            (
                "services.gateway.ops_listen",
                self.services.gateway.ops_listen,
            ),
            (
                "services.intel_worker.ops_listen",
                self.services.intel_worker.ops_listen,
            ),
            ("admin.listen", self.admin.listen),
        ];
        let mut binds: HashMap<SocketAddr, &str> = HashMap::new();
        for (field, addr) in listeners {
            if let Some(other) = binds.insert(addr, field) {
                issues.push(ConfigIssue {
                    field: field.into(),
                    problem: format!("address {addr} is already used by {other}"),
                });
            }
        }
    }

    fn validate_retention(&self, issues: &mut Vec<ConfigIssue>) {
        let r = &self.retention;
        if r.interval.get().as_secs() < 60 {
            issues.push(ConfigIssue {
                field: "retention.interval".into(),
                problem: "must be at least 1m".into(),
            });
        }
        if r.batch_size == 0 || r.max_rows_per_run < u64::from(r.batch_size) {
            issues.push(ConfigIssue {
                field: "retention.batch_size".into(),
                problem: "must be > 0 and not exceed max_rows_per_run".into(),
            });
        }
        for issue in r.default_settings().validate() {
            issues.push(ConfigIssue {
                field: format!(
                    "retention.{}",
                    issue.field.replace("policies.", "defaults.")
                ),
                problem: issue.problem,
            });
        }
        for (i, origin) in self.admin.allowed_origins.iter().enumerate() {
            let valid = Url::parse(origin).is_ok_and(|u| {
                matches!(u.scheme(), "http" | "https") && u.path() == "/" && u.query().is_none()
            });
            if !valid {
                issues.push(ConfigIssue {
                    field: format!("admin.allowed_origins[{i}]"),
                    problem: format!("`{origin}` is not an http(s) origin (`*` is not allowed)"),
                });
            }
        }
        if self.admin.allowed_hosts.is_empty() {
            issues.push(ConfigIssue {
                field: "admin.allowed_hosts".into(),
                problem: "must list at least one host name".into(),
            });
        }
    }

    /// Validates value ranges and cross-field rules. Returns every problem found.
    pub fn validate(&self) -> Result<(), Vec<ConfigIssue>> {
        let mut issues = Vec::new();
        let mut issue = |field: &str, problem: String| {
            issues.push(ConfigIssue {
                field: field.into(),
                problem,
            });
        };
        if self.environment.trim().is_empty() {
            issue("environment", "must not be empty".into());
        }
        if self.telemetry.log_filter.trim().is_empty() {
            issue("telemetry.log_filter", "must not be empty".into());
        }
        if self.telemetry.readiness_timeout.get().is_zero() {
            issue(
                "telemetry.readiness_timeout",
                "must be greater than zero".into(),
            );
        }
        let db = &self.database;
        if db.max_connections == 0 {
            issue("database.max_connections", "must be at least 1".into());
        }
        if db.min_connections > db.max_connections {
            issue(
                "database.min_connections",
                "must not exceed max_connections".into(),
            );
        }
        if db.acquire_timeout.get().is_zero() {
            issue(
                "database.acquire_timeout",
                "must be greater than zero".into(),
            );
        }
        if self.gateway.request_timeout.get().is_zero() {
            issue(
                "gateway.request_timeout",
                "must be greater than zero".into(),
            );
        }
        if self.gateway.body_limit_bytes == 0 {
            issue(
                "gateway.body_limit_bytes",
                "must be greater than zero".into(),
            );
        }
        self.validate_api(&mut issues);
        self.validate_cors(&mut issues);
        self.validate_listeners(&mut issues);
        self.validate_retention(&mut issues);
        crate::pipeline::validate(
            &self.fetch,
            &self.ingest,
            &self.nats.streams,
            &self.enricher,
            &mut issues,
        );

        check_scheme(
            &mut issues,
            "database.url",
            db.url.expose(),
            &["postgres", "postgresql"],
        );
        check_scheme(
            &mut issues,
            "nats.url",
            &self.nats.url,
            &["nats", "tls", "ws", "wss"],
        );
        check_scheme(
            &mut issues,
            "meilisearch.url",
            &self.meilisearch.url,
            &["http", "https"],
        );
        check_scheme(
            &mut issues,
            "redis.url",
            self.redis.url.expose(),
            &["redis", "rediss"],
        );

        if issues.is_empty() {
            Ok(())
        } else {
            Err(issues)
        }
    }
}
