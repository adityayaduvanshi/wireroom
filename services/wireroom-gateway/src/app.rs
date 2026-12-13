//! Public router and middleware stack.

use std::time::Duration;

use axum::Router;
use axum::http::{HeaderName, HeaderValue, Method, Request, StatusCode, header};
use tower::ServiceBuilder;
use tower_http::catch_panic::CatchPanicLayer;
use tower_http::compression::CompressionLayer;
use tower_http::cors::{AllowOrigin, Any, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use tower_http::request_id::{
    MakeRequestId, PropagateRequestIdLayer, RequestId, SetRequestIdLayer,
};
use tower_http::sensitive_headers::SetSensitiveRequestHeadersLayer;
use tower_http::timeout::TimeoutLayer;
use tower_http::trace::{DefaultOnResponse, TraceLayer};
use wireroom_config::GatewayConfig;
use wireroom_telemetry::{Readiness, health_router};

use std::sync::Arc;

use axum::Json;
use axum::routing::get;
use utoipa::OpenApi;
use utoipa_scalar::{Scalar, Servable};

use crate::identity::TrustedProxies;
use crate::openapi::ApiDoc;
use crate::problem;
use crate::ratelimit::{self, RateLimiter};
use crate::state::SharedState;

/// Header carrying the request id (generated as a ULID unless the client sent one).
pub(crate) const REQUEST_ID_HEADER: HeaderName = HeaderName::from_static("x-request-id");

/// SSE resume header (`Last-Event-ID`), allowed cross-origin for `/v1/stream`.
const LAST_EVENT_ID: HeaderName = HeaderName::from_static("last-event-id");

/// Generates ULID request ids.
#[derive(Clone, Copy, Default)]
pub(crate) struct MakeRequestUlid;

impl MakeRequestId for MakeRequestUlid {
    fn make_request_id<B>(&mut self, _request: &Request<B>) -> Option<RequestId> {
        HeaderValue::from_str(&ulid::Ulid::generate().to_string())
            .ok()
            .map(RequestId::new)
    }
}

/// Per-request span carrying the request id, so every log line of a request can be correlated.
fn request_span(request: &Request<axum::body::Body>) -> tracing::Span {
    let request_id = request
        .headers()
        .get(REQUEST_ID_HEADER)
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    tracing::info_span!(
        "http_request",
        method = %request.method(),
        path = %request.uri().path(),
        request_id,
    )
}

fn cors(config: &GatewayConfig) -> CorsLayer {
    let layer = CorsLayer::new()
        .allow_methods([Method::GET, Method::POST, Method::OPTIONS])
        .allow_headers([header::CONTENT_TYPE, header::IF_NONE_MATCH, LAST_EVENT_ID])
        .expose_headers([
            REQUEST_ID_HEADER,
            header::ETAG,
            header::RETRY_AFTER,
            HeaderName::from_static("ratelimit-limit"),
            HeaderName::from_static("ratelimit-remaining"),
            HeaderName::from_static("ratelimit-reset"),
        ])
        .max_age(Duration::from_secs(600));
    if config.cors_allowed_origins.iter().any(|o| o == "*") {
        layer.allow_origin(Any)
    } else {
        let origins: Vec<HeaderValue> = config
            .cors_allowed_origins
            .iter()
            .filter_map(|o| HeaderValue::from_str(o.trim_end_matches('/')).ok())
            .collect();
        layer.allow_origin(AllowOrigin::list(origins))
    }
}

/// What the `/v1` API needs (absent in health-only unit tests).
pub(crate) struct Api {
    pub(crate) state: SharedState,
    pub(crate) limiter: Arc<RateLimiter>,
    pub(crate) trusted: TrustedProxies,
    /// Additional `/v1` routes with their own state (WebSocket, SSE).
    pub(crate) extra: Router,
}

/// Serves the OpenAPI document.
async fn openapi_json() -> Json<utoipa::openapi::OpenApi> {
    Json(ApiDoc::openapi())
}

/// Builds the public router: health endpoints, `/v1` (rate limited), `/openapi.json`, `/docs`.
pub(crate) fn router(config: &GatewayConfig, readiness: Readiness, api: Option<Api>) -> Router {
    let middleware = ServiceBuilder::new()
        .layer(SetSensitiveRequestHeadersLayer::new([
            header::AUTHORIZATION,
            header::COOKIE,
        ]))
        .layer(SetRequestIdLayer::new(REQUEST_ID_HEADER, MakeRequestUlid))
        .layer(
            TraceLayer::new_for_http()
                .make_span_with(request_span)
                .on_response(DefaultOnResponse::new().level(tracing::Level::INFO)),
        )
        .layer(PropagateRequestIdLayer::new(REQUEST_ID_HEADER))
        .layer(axum::middleware::from_fn(problem::annotate))
        .layer(CatchPanicLayer::new())
        .layer(TimeoutLayer::with_status_code(
            StatusCode::SERVICE_UNAVAILABLE,
            config.request_timeout.get(),
        ))
        .layer(RequestBodyLimitLayer::new(config.body_limit_bytes))
        .layer(CompressionLayer::new())
        .layer(cors(config));

    let mut app = health_router(readiness);
    if let Some(api) = api {
        let v1 = crate::api::router(api.state)
            .merge(api.extra)
            .layer(axum::middleware::from_fn_with_state(
                api.limiter,
                ratelimit::limit,
            ))
            .layer(axum::Extension(api.trusted));
        app = app
            .merge(v1)
            .route("/openapi.json", get(openapi_json))
            .merge(Scalar::with_url("/docs", ApiDoc::openapi()));
    }
    app.fallback(problem::not_found).layer(middleware)
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use http_body_util::BodyExt;
    use tower::ServiceExt;
    use wireroom_config::HumanDuration;

    fn config(origins: &[&str]) -> GatewayConfig {
        GatewayConfig {
            listen: "127.0.0.1:0".parse().unwrap(),
            request_timeout: HumanDuration::new(Duration::from_secs(5)),
            body_limit_bytes: 1024,
            cors_allowed_origins: origins.iter().map(ToString::to_string).collect(),
            shutdown_grace: HumanDuration::new(Duration::from_secs(1)),
            cursor_secret: wireroom_config::Secret::new("0123456789abcdef".into()),
            rate_limit: wireroom_config::ApiRateLimit {
                requests_per_minute: 60,
                backend: wireroom_config::RateLimitBackend::Memory,
                trusted_proxies: vec![],
            },
            limits: wireroom_config::ApiLimits {
                default_page_size: 20,
                max_page_size: 100,
                max_values_per_field: 50,
                max_total_values: 200,
                max_query_chars: 256,
                max_query_string_bytes: 8192,
            },
            realtime: wireroom_config::RealtimeConfig::default(),
            layers_file: "layers.yaml".into(),
        }
    }

    fn app(origins: &[&str]) -> Router {
        router(
            &config(origins),
            Readiness::new(Duration::from_secs(1)),
            None,
        )
    }

    #[tokio::test]
    async fn health_has_request_id() {
        let response = app(&["*"])
            .oneshot(Request::get("/healthz").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::OK);
        let id = response
            .headers()
            .get(REQUEST_ID_HEADER)
            .unwrap()
            .to_str()
            .unwrap();
        assert!(ulid::Ulid::from_string(id).is_ok(), "{id}");
    }

    #[tokio::test]
    async fn client_request_id_is_propagated() {
        let response = app(&["*"])
            .oneshot(
                Request::get("/healthz")
                    .header(REQUEST_ID_HEADER, "client-123")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(
            response.headers().get(REQUEST_ID_HEADER).unwrap(),
            "client-123"
        );
    }

    #[tokio::test]
    async fn unknown_route_is_problem_json() {
        let response = app(&["*"])
            .oneshot(Request::get("/v1/nope").body(Body::empty()).unwrap())
            .await
            .unwrap();
        assert_eq!(response.status(), StatusCode::NOT_FOUND);
        assert_eq!(
            response.headers()[header::CONTENT_TYPE],
            "application/problem+json"
        );
        let request_id = response.headers()[REQUEST_ID_HEADER]
            .to_str()
            .unwrap()
            .to_owned();
        let body = response.into_body().collect().await.unwrap().to_bytes();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert_eq!(json["status"], 404);
        assert_eq!(json["instance"], "/v1/nope");
        assert_eq!(json["request_id"], request_id);
        assert!(json["type"].as_str().unwrap().ends_with("/not-found"));
    }

    #[tokio::test]
    async fn cors_allow_list() {
        let request = |origin: &str| {
            Request::get("/healthz")
                .header(header::ORIGIN, origin)
                .body(Body::empty())
                .unwrap()
        };
        let allowed = app(&["https://dash.example.com"])
            .oneshot(request("https://dash.example.com"))
            .await
            .unwrap();
        assert_eq!(
            allowed.headers()[header::ACCESS_CONTROL_ALLOW_ORIGIN],
            "https://dash.example.com"
        );
        let denied = app(&["https://dash.example.com"])
            .oneshot(request("https://evil.example"))
            .await
            .unwrap();
        assert!(
            denied
                .headers()
                .get(header::ACCESS_CONTROL_ALLOW_ORIGIN)
                .is_none()
        );
    }
}
