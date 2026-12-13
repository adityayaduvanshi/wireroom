//! Source and fetch errors, classified for retries, the circuit breaker and metrics.

use std::time::Duration;

/// Error category; stable strings used in metrics and `source_state.last_error_kind`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ErrorKind {
    /// Request timed out.
    Timeout,
    /// DNS / TCP / TLS failure.
    Connect,
    /// HTTP 429.
    RateLimited,
    /// Other 4xx.
    Client,
    /// 5xx.
    Server,
    /// robots.txt forbids the URL.
    RobotsDisallowed,
    /// Domain is not allowed by `fetch.allow_domains` / `fetch.deny_domains`.
    DomainNotAllowed,
    /// Response exceeded `fetch.max_body_bytes`.
    BodyTooLarge,
    /// Content could not be parsed.
    Parse,
    /// Publishing to the bus failed.
    Bus,
    /// The source definition is unusable.
    Definition,
    /// Operation not supported by this adapter.
    Unsupported,
    /// The adapter needs a credential (e.g. a free API key) that is not configured.
    MissingCredentials,
    /// robots.txt allows visits only in a time window, and this is outside it.
    OutsideVisitTime,
    /// Anything else.
    Other,
}

impl ErrorKind {
    /// Stable string form.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Timeout => "timeout",
            Self::Connect => "connect",
            Self::RateLimited => "http_429",
            Self::Client => "http_4xx",
            Self::Server => "http_5xx",
            Self::RobotsDisallowed => "robots_disallowed",
            Self::DomainNotAllowed => "domain_not_allowed",
            Self::BodyTooLarge => "body_too_large",
            Self::Parse => "parse",
            Self::Bus => "bus",
            Self::Definition => "definition",
            Self::Unsupported => "unsupported",
            Self::MissingCredentials => "missing_credentials",
            Self::OutsideVisitTime => "robots_visit_time",
            Self::Other => "other",
        }
    }

    /// Whether retrying the same request soon may succeed.
    pub fn is_retryable(self) -> bool {
        matches!(
            self,
            Self::Timeout | Self::Connect | Self::RateLimited | Self::Server
        )
    }
}

/// A source operation failed.
#[derive(Debug, Clone, thiserror::Error)]
#[error("{kind}: {message}", kind = .kind.as_str())]
pub struct SourceError {
    /// Category.
    pub kind: ErrorKind,
    /// Description.
    pub message: String,
    /// HTTP status, if a response was received.
    pub status: Option<u16>,
    /// Server-requested delay (`Retry-After`).
    pub retry_after: Option<Duration>,
}

impl SourceError {
    /// Creates an error.
    pub fn new(kind: ErrorKind, message: impl Into<String>) -> Self {
        Self {
            kind,
            message: message.into(),
            status: None,
            retry_after: None,
        }
    }

    /// Adds an HTTP status.
    #[must_use]
    pub fn with_status(mut self, status: u16) -> Self {
        self.status = Some(status);
        self
    }

    /// Adds a `Retry-After` delay.
    #[must_use]
    pub fn with_retry_after(mut self, delay: Option<Duration>) -> Self {
        self.retry_after = delay;
        self
    }
}

impl From<reqwest::Error> for SourceError {
    fn from(e: reqwest::Error) -> Self {
        let kind = if e.is_timeout() {
            ErrorKind::Timeout
        } else if e.is_connect() || e.is_request() {
            ErrorKind::Connect
        } else if e.is_decode() || e.is_body() {
            ErrorKind::Parse
        } else {
            ErrorKind::Other
        };
        let mut err = Self::new(kind, e.to_string());
        err.status = e.status().map(|s| s.as_u16());
        err
    }
}
