//! RFC 9457 `application/problem+json` responses.

use axum::http::{HeaderValue, StatusCode, Uri, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;
use tower_http::request_id::RequestId;

/// Base of the stable problem `type` URIs (documented in `docs/api.md`).
pub(crate) const PROBLEM_BASE: &str = "https://wireroom.invalid/problems/";

/// A problem detail.
#[derive(Debug, Serialize)]
pub(crate) struct Problem {
    #[serde(rename = "type")]
    pub(crate) kind: String,
    pub(crate) title: &'static str,
    pub(crate) status: u16,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) detail: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) instance: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub(crate) request_id: Option<String>,
}

impl Problem {
    pub(crate) fn new(status: StatusCode, slug: &str, title: &'static str) -> Self {
        Self {
            kind: format!("{PROBLEM_BASE}{slug}"),
            title,
            status: status.as_u16(),
            detail: None,
            instance: None,
            request_id: None,
        }
    }
}

impl IntoResponse for Problem {
    fn into_response(self) -> Response {
        let status = StatusCode::from_u16(self.status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
        let mut response = (status, axum::Json(self)).into_response();
        response.headers_mut().insert(
            header::CONTENT_TYPE,
            HeaderValue::from_static("application/problem+json"),
        );
        response
    }
}

/// Fallback for unknown routes.
pub(crate) async fn not_found(uri: Uri, request_id: Option<axum::Extension<RequestId>>) -> Problem {
    let mut problem = Problem::new(StatusCode::NOT_FOUND, "not-found", "Not Found");
    problem.detail = Some(format!("no route for `{}`", uri.path()));
    problem.instance = Some(uri.path().to_owned());
    problem.request_id = request_id
        .and_then(|axum::Extension(id)| id.header_value().to_str().ok().map(str::to_owned));
    problem
}
