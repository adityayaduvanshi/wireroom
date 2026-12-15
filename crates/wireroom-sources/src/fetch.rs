//! Shared, polite HTTP fetching: one pooled client, allow/deny lists, robots.txt, per-domain
//! rate limits and concurrency caps, conditional requests, retries with backoff and jitter.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

use bytes::{Bytes, BytesMut};
use futures::StreamExt;
use reqwest::StatusCode;
use reqwest::header::{self, HeaderMap, HeaderValue};
use tokio::sync::{Mutex, Semaphore};
use url::Url;
use wireroom_config::FetchConfig;

use crate::error::{ErrorKind, SourceError};
use crate::policy::retry_delay;
use crate::ratelimit::DomainLimiter;
use crate::robots::{Decision, RobotsCache, RobotsFetch};

/// Longest wait for a robots.txt request spacing inside one poll; longer waits defer the poll.
const MAX_SPACING_WAIT: Duration = Duration::from_mins(2);

/// Validators from the previous fetch.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Conditional {
    /// `ETag` to send as `If-None-Match`.
    pub etag: Option<String>,
    /// `Last-Modified` to send as `If-Modified-Since`.
    pub last_modified: Option<String>,
}

/// A fetch result.
#[derive(Debug, Clone)]
pub enum Fetched {
    /// `304 Not Modified`.
    NotModified {
        /// Total time including retries.
        latency: Duration,
    },
    /// A 2xx body.
    Body {
        /// Status code.
        status: u16,
        /// Body bytes (capped by `max_body_bytes`).
        body: Bytes,
        /// New validators.
        validators: Conditional,
        /// Total time including retries.
        latency: Duration,
    },
}

/// Shared fetching context handed to every source.
pub struct FetchContext {
    client: reqwest::Client,
    config: FetchConfig,
    robots: RobotsCache,
    limiter: Arc<dyn DomainLimiter>,
    concurrency: Mutex<HashMap<String, Arc<Semaphore>>>,
    /// Earliest next request per host, when robots.txt asks for spacing.
    next_slot: Mutex<HashMap<String, Instant>>,
    /// Market calendar (quote sources use it for session states and polling pace).
    calendar: Arc<wireroom_core::MarketCalendar>,
}

/// Installs the `ring` rustls provider once per process (reqwest is built without a default).
/// `ring` is used instead of `aws-lc-rs` because it needs no C/CMake/NASM toolchain (ADR-0008).
#[allow(deprecated)] // ring provider lacks post-quantum key exchange; acceptable for feed fetching
fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

fn domain_matches(host: &str, rule: &str) -> bool {
    let rule = rule.trim().trim_start_matches("*.").to_ascii_lowercase();
    host == rule || host.ends_with(&format!(".{rule}"))
}

fn parse_retry_after(headers: &HeaderMap) -> Option<Duration> {
    let value = headers.get(header::RETRY_AFTER)?.to_str().ok()?.trim();
    if let Ok(secs) = value.parse::<u64>() {
        return Some(Duration::from_secs(secs));
    }
    let at =
        time::OffsetDateTime::parse(value, &time::format_description::well_known::Rfc2822).ok()?;
    let delta = at - time::OffsetDateTime::now_utc();
    Some(Duration::try_from(delta).unwrap_or(Duration::ZERO))
}

fn header_string(headers: &HeaderMap, name: header::HeaderName) -> Option<String> {
    headers
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_owned)
}

impl FetchContext {
    /// Builds the shared client.
    pub fn new(config: FetchConfig, limiter: Arc<dyn DomainLimiter>) -> Result<Self, SourceError> {
        install_crypto_provider();
        let client = reqwest::Client::builder()
            .user_agent(config.user_agent_header())
            .connect_timeout(config.connect_timeout.get())
            .timeout(config.request_timeout.get())
            .pool_idle_timeout(Duration::from_secs(90))
            .redirect(reqwest::redirect::Policy::limited(5))
            .build()
            .map_err(|e| {
                SourceError::new(
                    ErrorKind::Definition,
                    format!("cannot build HTTP client: {e}"),
                )
            })?;
        let robots = RobotsCache::new(&config.user_agent, config.robots.cache_ttl.get());
        Ok(Self {
            client,
            config,
            robots,
            limiter,
            concurrency: Mutex::new(HashMap::new()),
            next_slot: Mutex::new(HashMap::new()),
            calendar: Arc::new(wireroom_core::MarketCalendar::default()),
        })
    }

    /// Sets the market calendar.
    #[must_use]
    pub fn with_calendar(mut self, calendar: Arc<wireroom_core::MarketCalendar>) -> Self {
        self.calendar = calendar;
        self
    }

    /// The market calendar (empty unless set).
    pub fn calendar(&self) -> &wireroom_core::MarketCalendar {
        &self.calendar
    }

    /// Fetch configuration.
    pub fn config(&self) -> &FetchConfig {
        &self.config
    }

    /// Checks `url` against `fetch.allow_domains` / `fetch.deny_domains`; returns its host.
    pub fn check_domain(&self, url: &Url) -> Result<String, SourceError> {
        let host = url
            .host_str()
            .ok_or_else(|| {
                SourceError::new(ErrorKind::Definition, format!("URL without host: {url}"))
            })?
            .to_ascii_lowercase();
        if self
            .config
            .deny_domains
            .iter()
            .any(|d| domain_matches(&host, d))
        {
            return Err(SourceError::new(
                ErrorKind::DomainNotAllowed,
                format!("{host} is in fetch.deny_domains"),
            ));
        }
        if !self.config.allow_domains.is_empty()
            && !self
                .config
                .allow_domains
                .iter()
                .any(|d| domain_matches(&host, d))
        {
            return Err(SourceError::new(
                ErrorKind::DomainNotAllowed,
                format!("{host} is not in fetch.allow_domains"),
            ));
        }
        Ok(host)
    }

    async fn domain_semaphore(&self, host: &str) -> Arc<Semaphore> {
        let mut map = self.concurrency.lock().await;
        Arc::clone(map.entry(host.to_owned()).or_insert_with(|| {
            let permits = usize::try_from(self.config.per_domain.max_concurrency)
                .unwrap_or(1)
                .max(1);
            Arc::new(Semaphore::new(permits))
        }))
    }

    /// Reserves the next request slot for `host` at least `spacing` after the previous one and
    /// waits for it (robots.txt `Crawl-delay` / `Request-rate`).
    async fn wait_for_slot(&self, host: &str, spacing: Duration) -> Result<(), SourceError> {
        let now = Instant::now();
        let slot = {
            let mut slots = self.next_slot.lock().await;
            let slot = slots.get(host).copied().unwrap_or(now).max(now);
            if slot - now > MAX_SPACING_WAIT {
                return Err(SourceError::new(
                    ErrorKind::RateLimited,
                    format!(
                        "robots.txt of {host} asks for {}s between requests",
                        spacing.as_secs()
                    ),
                )
                .with_retry_after(Some(slot - now)));
            }
            slots.insert(host.to_owned(), slot + spacing);
            slot
        };
        tokio::time::sleep_until(tokio::time::Instant::from_std(slot)).await;
        Ok(())
    }

    async fn fetch_robots(&self, robots_url: Url) -> RobotsFetch {
        let Ok(host) = self.check_domain(&robots_url) else {
            return RobotsFetch::Unreachable;
        };
        if self.limiter.acquire(&host).await.is_err() {
            return RobotsFetch::Unreachable;
        }
        match self.client.get(robots_url).send().await {
            Ok(resp) if resp.status().is_success() => match resp.bytes().await {
                Ok(body) => RobotsFetch::Found(body.to_vec()),
                Err(_) => RobotsFetch::Unreachable,
            },
            Ok(resp) if resp.status().is_client_error() => RobotsFetch::Missing,
            _ => RobotsFetch::Unreachable,
        }
    }

    async fn read_capped(&self, resp: reqwest::Response) -> Result<Bytes, SourceError> {
        let max = self.config.max_body_bytes;
        if resp.content_length().is_some_and(|len| len > max as u64) {
            return Err(SourceError::new(
                ErrorKind::BodyTooLarge,
                format!("Content-Length exceeds {max} bytes"),
            ));
        }
        let mut body = BytesMut::new();
        let mut stream = resp.bytes_stream();
        while let Some(chunk) = stream.next().await {
            let chunk = chunk?;
            if body.len() + chunk.len() > max {
                return Err(SourceError::new(
                    ErrorKind::BodyTooLarge,
                    format!("body exceeds {max} bytes"),
                ));
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body.freeze())
    }

    async fn attempt(
        &self,
        url: &Url,
        conditional: &Conditional,
        extra: &HeaderMap,
    ) -> Result<Fetched, SourceError> {
        let started = Instant::now();
        let mut request = self.client.get(url.clone()).headers(extra.clone()).header(
            header::ACCEPT,
            "application/rss+xml, application/atom+xml, application/feed+json, application/xml;q=0.9, text/xml;q=0.9, */*;q=0.5",
        );
        if let Some(etag) = conditional
            .etag
            .as_deref()
            .and_then(|v| HeaderValue::from_str(v).ok())
        {
            request = request.header(header::IF_NONE_MATCH, etag);
        }
        if let Some(lm) = conditional
            .last_modified
            .as_deref()
            .and_then(|v| HeaderValue::from_str(v).ok())
        {
            request = request.header(header::IF_MODIFIED_SINCE, lm);
        }
        let resp = request.send().await?;
        let status = resp.status();
        if status == StatusCode::NOT_MODIFIED {
            return Ok(Fetched::NotModified {
                latency: started.elapsed(),
            });
        }
        if !status.is_success() {
            let kind = match status {
                StatusCode::TOO_MANY_REQUESTS => ErrorKind::RateLimited,
                s if s.is_server_error() => ErrorKind::Server,
                _ => ErrorKind::Client,
            };
            return Err(SourceError::new(kind, format!("HTTP {status}"))
                .with_status(status.as_u16())
                .with_retry_after(parse_retry_after(resp.headers())));
        }
        let validators = Conditional {
            etag: header_string(resp.headers(), header::ETAG),
            last_modified: header_string(resp.headers(), header::LAST_MODIFIED),
        };
        let body = self
            .read_capped(resp)
            .await
            .map_err(|e| e.with_status(status.as_u16()))?;
        Ok(Fetched::Body {
            status: status.as_u16(),
            body,
            validators,
            latency: started.elapsed(),
        })
    }

    /// GETs `url` politely: allow/deny lists, robots.txt, per-domain rate limit and concurrency,
    /// conditional headers, and up to `max_retries` retries for retryable failures.
    pub async fn get(&self, url: &Url, conditional: &Conditional) -> Result<Fetched, SourceError> {
        self.get_with_headers(url, conditional, &HeaderMap::new())
            .await
    }

    /// [`FetchContext::get`] with extra request headers (e.g. an API key header).
    pub async fn get_with_headers(
        &self,
        url: &Url,
        conditional: &Conditional,
        extra: &HeaderMap,
    ) -> Result<Fetched, SourceError> {
        let host = self.check_domain(url)?;
        let mut spacing = None;
        if self.config.robots.enabled {
            match self
                .robots
                .decision(url, time::OffsetDateTime::now_utc(), |r| {
                    self.fetch_robots(r)
                })
                .await
            {
                Decision::Allowed { spacing: s } => spacing = s,
                Decision::Disallowed => {
                    return Err(SourceError::new(
                        ErrorKind::RobotsDisallowed,
                        format!("robots.txt disallows {url}"),
                    ));
                }
                Decision::NotNow(wait) => {
                    return Err(SourceError::new(
                        ErrorKind::OutsideVisitTime,
                        format!("robots.txt of {host} allows visits only in its visit window"),
                    )
                    .with_retry_after(Some(wait)));
                }
            }
        }
        let semaphore = self.domain_semaphore(&host).await;
        let _permit = semaphore
            .acquire()
            .await
            .map_err(|_| SourceError::new(ErrorKind::Other, "domain semaphore closed"))?;
        let started = Instant::now();
        let mut attempt = 0;
        loop {
            attempt += 1;
            if let Some(spacing) = spacing {
                self.wait_for_slot(&host, spacing).await?;
            }
            self.limiter.acquire(&host).await?;
            match self.attempt(url, conditional, extra).await {
                Ok(Fetched::NotModified { .. }) => {
                    return Ok(Fetched::NotModified {
                        latency: started.elapsed(),
                    });
                }
                Ok(Fetched::Body {
                    status,
                    body,
                    validators,
                    ..
                }) => {
                    return Ok(Fetched::Body {
                        status,
                        body,
                        validators,
                        latency: started.elapsed(),
                    });
                }
                Err(e) if e.kind.is_retryable() && attempt <= self.config.max_retries => {
                    let delay = retry_delay(
                        attempt,
                        self.config.retry_base.get(),
                        self.config.retry_max.get(),
                        e.retry_after,
                        rand::random::<f64>(),
                    );
                    tracing::debug!(%url, attempt, error = %e, delay_ms = delay.as_millis(), "retrying fetch");
                    tokio::time::sleep(delay).await;
                }
                Err(e) => return Err(e),
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::ratelimit::MemoryLimiter;
    use std::num::NonZeroU32;
    use wiremock::matchers::{header as hdr, method, path};
    use wiremock::{Mock, MockServer, ResponseTemplate};
    use wireroom_config::{
        CircuitBreakerConfig, DomainLimits, HumanDuration, PollDefaults, RateLimitBackend,
        RobotsConfig,
    };

    pub(crate) fn test_config() -> FetchConfig {
        let d = |ms| HumanDuration::new(Duration::from_millis(ms));
        FetchConfig {
            user_agent: "WireroomBot/0.1".into(),
            contact_url: "https://wireroom.invalid/bot".into(),
            connect_timeout: d(2_000),
            request_timeout: d(5_000),
            max_body_bytes: 64 * 1024,
            max_retries: 2,
            retry_base: d(10),
            retry_max: d(50),
            robots: RobotsConfig {
                enabled: true,
                cache_ttl: d(60_000),
            },
            per_domain: DomainLimits {
                requests_per_minute: 6000,
                max_concurrency: 2,
                backend: RateLimitBackend::Memory,
                overrides: std::collections::BTreeMap::new(),
            },
            circuit_breaker: CircuitBreakerConfig {
                failure_threshold: 3,
                cooldown: d(60_000),
            },
            poll: PollDefaults {
                min_interval: d(1_000),
                max_interval: d(10_000),
            },
            allow_domains: vec![],
            deny_domains: vec![],
        }
    }

    pub(crate) fn ctx(config: FetchConfig) -> FetchContext {
        FetchContext::new(
            config,
            Arc::new(MemoryLimiter::new(NonZeroU32::new(6000).unwrap())),
        )
        .unwrap()
    }

    async fn server_with_robots(robots: &str) -> MockServer {
        let server = MockServer::start().await;
        Mock::given(method("GET"))
            .and(path("/robots.txt"))
            .respond_with(ResponseTemplate::new(200).set_body_string(robots))
            .mount(&server)
            .await;
        server
    }

    #[tokio::test]
    async fn conditional_get_user_agent_and_validators() {
        let server = server_with_robots("User-agent: *\nAllow: /\n").await;
        Mock::given(method("GET"))
            .and(path("/feed"))
            .and(hdr("if-none-match", "\"v1\""))
            .respond_with(ResponseTemplate::new(304))
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/feed"))
            .and(hdr(
                "user-agent",
                "WireroomBot/0.1 (+https://wireroom.invalid/bot)",
            ))
            .respond_with(
                ResponseTemplate::new(200)
                    .insert_header("etag", "\"v1\"")
                    .set_body_string("<rss/>"),
            )
            .mount(&server)
            .await;
        let c = ctx(test_config());
        let url = Url::parse(&format!("{}/feed", server.uri())).unwrap();
        let Fetched::Body {
            body, validators, ..
        } = c.get(&url, &Conditional::default()).await.unwrap()
        else {
            panic!("expected body")
        };
        assert_eq!(&body[..], b"<rss/>");
        assert_eq!(validators.etag.as_deref(), Some("\"v1\""));
        assert!(matches!(
            c.get(&url, &validators).await.unwrap(),
            Fetched::NotModified { .. }
        ));
    }

    #[tokio::test]
    async fn robots_disallow_is_enforced() {
        let server = server_with_robots("User-agent: WireroomBot\nDisallow: /\n").await;
        let c = ctx(test_config());
        let url = Url::parse(&format!("{}/feed", server.uri())).unwrap();
        let err = c.get(&url, &Conditional::default()).await.unwrap_err();
        assert_eq!(err.kind, ErrorKind::RobotsDisallowed);
    }

    #[tokio::test]
    async fn retries_server_errors_then_succeeds() {
        let server = server_with_robots("").await;
        Mock::given(method("GET"))
            .and(path("/flaky"))
            .respond_with(ResponseTemplate::new(503))
            .up_to_n_times(2)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/flaky"))
            .respond_with(ResponseTemplate::new(200).set_body_string("ok"))
            .mount(&server)
            .await;
        let c = ctx(test_config());
        let url = Url::parse(&format!("{}/flaky", server.uri())).unwrap();
        assert!(matches!(
            c.get(&url, &Conditional::default()).await.unwrap(),
            Fetched::Body { .. }
        ));
    }

    #[tokio::test]
    async fn client_errors_are_not_retried_and_limits_apply() {
        let server = server_with_robots("").await;
        Mock::given(method("GET"))
            .and(path("/gone"))
            .respond_with(ResponseTemplate::new(404))
            .expect(1)
            .mount(&server)
            .await;
        Mock::given(method("GET"))
            .and(path("/big"))
            .respond_with(ResponseTemplate::new(200).set_body_string("x".repeat(70 * 1024)))
            .mount(&server)
            .await;
        let c = ctx(test_config());
        let gone = Url::parse(&format!("{}/gone", server.uri())).unwrap();
        let err = c.get(&gone, &Conditional::default()).await.unwrap_err();
        assert_eq!((err.kind, err.status), (ErrorKind::Client, Some(404)));
        let big = Url::parse(&format!("{}/big", server.uri())).unwrap();
        assert_eq!(
            c.get(&big, &Conditional::default()).await.unwrap_err().kind,
            ErrorKind::BodyTooLarge
        );

        let mut cfg = test_config();
        cfg.deny_domains = vec!["127.0.0.1".into()];
        assert_eq!(
            ctx(cfg)
                .get(&gone, &Conditional::default())
                .await
                .unwrap_err()
                .kind,
            ErrorKind::DomainNotAllowed
        );
    }

    #[test]
    fn domain_rules_and_retry_after() {
        assert!(domain_matches("feeds.bbci.co.uk", "bbci.co.uk"));
        assert!(domain_matches("bbci.co.uk", "*.bbci.co.uk"));
        assert!(!domain_matches("notbbci.co.uk", "bbci.co.uk"));
        let mut h = HeaderMap::new();
        h.insert(header::RETRY_AFTER, HeaderValue::from_static("120"));
        assert_eq!(parse_retry_after(&h), Some(Duration::from_secs(120)));
    }
}
