//! RFC 9457 `application/problem+json` responses.

use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tower_http::request_id::RequestId;
use utoipa::ToSchema;
use wireroom_filter::{FilterError, FilterIssue};

/// Base of the stable problem `type` URIs (documented in `docs/api.md`).
pub(crate) const PROBLEM_BASE: &str = "https://wireroom.invalid/problems/";

/// A problem detail (RFC 9457). Boxed so `Result<_, Problem>` stays small.
#[derive(Debug)]
pub(crate) struct Problem(Box<ProblemBody>);

/// Body of a problem detail.
#[derive(Debug, Serialize, ToSchema)]
#[schema(as = Problem)]
pub(crate) struct ProblemBody {
    /// Stable problem type URI.
    #[serde(rename = "type")]
    pub(crate) kind: String,
    /// Short summary.
    pub(crate) title: String,
    /// HTTP status.
    pub(crate) status: u16,
    /// Human-readable explanation.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
    /// Request path.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) instance: Option<String>,
    /// Request id (also in the `x-request-id` header).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<String>,
    /// Field-level problems (invalid filters).
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub(crate) errors: Vec<FilterIssue>,
    #[serde(skip)]
    retry_after: Option<u64>,
}

impl Problem {
    pub(crate) fn new(status: StatusCode, slug: &str, title: &str) -> Self {
        Self(Box::new(ProblemBody {
            kind: format!("{PROBLEM_BASE}{slug}"),
            title: title.to_owned(),
            status: status.as_u16(),
            detail: None,
            instance: None,
            request_id: None,
            errors: Vec::new(),
            retry_after: None,
        }))
    }

    pub(crate) fn detail(mut self, detail: impl Into<String>) -> Self {
        self.0.detail = Some(detail.into());
        self
    }

    /// The body as JSON (for embedding in WebSocket `error` frames).
    pub(crate) fn body_json(&self) -> serde_json::Value {
        serde_json::to_value(&*self.0).unwrap_or_default()
    }

    pub(crate) fn bad_request(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::BAD_REQUEST, "bad-request", "Bad Request").detail(detail)
    }

    pub(crate) fn invalid_filter(err: FilterError) -> Self {
        let mut p = Self::new(StatusCode::BAD_REQUEST, "invalid-filter", "Invalid filter")
            .detail("one or more filter fields are invalid; see `errors`");
        p.0.errors = err.0;
        p
    }

    pub(crate) fn not_found(detail: impl Into<String>) -> Self {
        Self::new(StatusCode::NOT_FOUND, "not-found", "Not Found").detail(detail)
    }

    pub(crate) fn rate_limited(retry_after: u64) -> Self {
        let mut p = Self::new(
            StatusCode::TOO_MANY_REQUESTS,
            "rate-limited",
            "Too Many Requests",
        )
        .detail(format!("rate limit exceeded; retry in {retry_after}s"));
        p.0.retry_after = Some(retry_after);
        p
    }

    pub(crate) fn unavailable(detail: impl Into<String>) -> Self {
        Self::new(
            StatusCode::SERVICE_UNAVAILABLE,
            "unavailable",
            "Service Unavailable",
        )
        .detail(detail)
    }

    pub(crate) fn internal(error: &dyn std::fmt::Display) -> Self {
        tracing::error!(%error, "request failed");
        Self::new(
            StatusCode::INTERNAL_SERVER_ERROR,
            "internal",
            "Internal Server Error",
        )
        .detail("an internal error occurred; quote the request_id when reporting it")
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let body = *self.0;
        let status = StatusCode::from_u16(body.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let retry_after = body.retry_after;
        let mut response = (status, axum::Json(body)).into_response();
        let headers = response.headers_mut();
        headers.insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        if let Some(secs) = retry_after {
            headers.insert(header::RETRY_AFTER, HeaderValue::from(secs));
        }
        response
    }
}

/// Fills `request_id` and `instance` into problem+json bodies produced anywhere in the stack.
pub(crate) async fn annotate(
    request: axum::extract::Request,
    next: axum::middleware::Next,
) -> Response {
    let request_id = request
        .extensions()
        .get::<RequestId>()
        .and_then(|id| id.header_value().to_str().ok().map(str::to_owned));
    let path = request.uri().path().to_owned();
    let response = next.run(request).await;
    let is_problem = response
        .headers()
        .get(header::CONTENT_TYPE)
        .is_some_and(|v| v.as_bytes().starts_with(b"application/problem+json"));
    if !is_problem {
        return response;
    }
    let (mut parts, body) = response.into_parts();
    let Ok(bytes) = axum::body::to_bytes(body, 64 * 1024).await else {
        return Response::from_parts(parts, axum::body::Body::empty());
    };
    let Ok(mut json) = serde_json::from_slice::<serde_json::Value>(&bytes) else {
        return Response::from_parts(parts, axum::body::Body::from(bytes));
    };
    if let Some(obj) = json.as_object_mut() {
        obj.entry("instance").or_insert_with(|| path.into());
        if let Some(id) = request_id {
            obj.entry("request_id").or_insert_with(|| id.into());
        }
    }
    let body = serde_json::to_vec(&json).unwrap_or_else(|_| bytes.to_vec());
    parts.headers.remove(header::CONTENT_LENGTH);
    Response::from_parts(parts, axum::body::Body::from(body))
}

/// Fallback for unknown routes.
pub(crate) async fn not_found(uri: Uri) -> Problem {
    Problem::not_found(format!("no route for `{}`", uri.path()))
}
