//! Internal admin API for the retention page (ADR-0017). Bound to `admin.listen` (loopback),
//! never to the public listener. Only `Host` names in `admin.allowed_hosts` are served (DNS
//! rebinding) and only `admin.allowed_origins` may call it from a browser (CORS); every write
//! needs a JSON body, so cross-site form posts cannot reach it.
//!
//! * `GET  /admin/retention`         settings, measured sizes, presets, recent runs and changes
//! * `PUT  /admin/retention`         replace the settings (validated, logged)
//! * `POST /admin/retention/preview` what given settings would delete and the projected size
//! * `POST /admin/retention/run`     run the job now

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::sync::Arc;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Serialize;
use tower_http::cors::{AllowOrigin, CorsLayer};
use tower_http::limit::RequestBodyLimitLayer;
use wireroom_config::AdminConfig;
use wireroom_core::retention::{TargetBounds, presets};
use wireroom_core::{
    Policies, RetentionIssue, RetentionPreset, RetentionSettings, RetentionTarget, TargetMeasure,
};
use wireroom_storage::StorageError;
use wireroom_storage::retention::{self as store, RunRecord, SettingsChange};

use crate::retention::{RetentionJob, Trigger};

/// Admin API state.
pub struct AdminState {
    job: Arc<RetentionJob>,
    allowed_hosts: Vec<String>,
}

/// Builds the admin router.
pub fn router(job: Arc<RetentionJob>, config: &AdminConfig) -> Router {
    let origins: Vec<HeaderValue> = config
        .allowed_origins
        .iter()
        .filter_map(|o| HeaderValue::from_str(o.trim_end_matches('/')).ok())
        .collect();
    let cors = CorsLayer::new()
        .allow_origin(AllowOrigin::list(origins))
        .allow_methods([Method::GET, Method::PUT, Method::POST])
        .allow_headers([header::CONTENT_TYPE]);
    let state = Arc::new(AdminState {
        job,
        allowed_hosts: config
            .allowed_hosts
            .iter()
            .map(|h| h.to_ascii_lowercase())
            .collect(),
    });
    Router::new()
        .route("/admin/healthz", get(|| async { "ok\n" }))
        .route("/admin/retention", get(view).put(update))
        .route("/admin/retention/preview", post(preview))
        .route("/admin/retention/run", post(run_now))
        .layer(cors)
        .layer(RequestBodyLimitLayer::new(64 * 1024))
        .layer(axum::middleware::from_fn_with_state(
            Arc::clone(&state),
            check_host,
        ))
        .with_state(state)
}

/// Host name of a `Host` header value (port and IPv6 brackets kept as written, lower-cased).
fn host_name(value: &str) -> String {
    let value = value.trim().to_ascii_lowercase();
    if value.starts_with('[') {
        // [::1]:9190 → [::1]
        return value
            .split_once(']')
            .map_or(value.clone(), |(h, _)| format!("{h}]"));
    }
    value
        .rsplit_once(':')
        .map_or(value.clone(), |(h, _)| h.to_owned())
}

async fn check_host(
    State(state): State<Arc<AdminState>>,
    request: Request,
    next: Next,
) -> Response {
    let host = request
        .headers()
        .get(header::HOST)
        .and_then(|h| h.to_str().ok())
        .map(host_name)
        .or_else(|| request.uri().host().map(str::to_ascii_lowercase));
    match host {
        Some(h) if state.allowed_hosts.contains(&h) => next.run(request).await,
        _ => problem(
            StatusCode::MISDIRECTED_REQUEST,
            "Unknown host",
            "the admin API only answers requests for the hosts in admin.allowed_hosts",
            Vec::new(),
        ),
    }
}

fn problem(status: StatusCode, title: &str, detail: &str, errors: Vec<RetentionIssue>) -> Response {
    #[derive(Serialize)]
    struct Body<'a> {
        #[serde(rename = "type")]
        kind: String,
        title: &'a str,
        status: u16,
        detail: &'a str,
        #[serde(skip_serializing_if = "Vec::is_empty")]
        errors: Vec<RetentionIssue>,
    }
    let slug = title.to_ascii_lowercase().replace(' ', "-");
    let mut response = (
        status,
        Json(Body {
            kind: format!("https://wireroom.invalid/problems/admin-{slug}"),
            title,
            status: status.as_u16(),
            detail,
            errors,
        }),
    )
        .into_response();
    response.headers_mut().insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/problem+json"),
    );
    response
}

struct Failure(StorageError);

impl From<StorageError> for Failure {
    fn from(e: StorageError) -> Self {
        Self(e)
    }
}

impl IntoResponse for Failure {
    fn into_response(self) -> Response {
        tracing::warn!(error = %self.0, "admin request failed");
        problem(
            StatusCode::SERVICE_UNAVAILABLE,
            "Storage unavailable",
            &self.0.to_string(),
            Vec::new(),
        )
    }
}

/// One target as shown on the page.
#[derive(Debug, Serialize)]
struct TargetView {
    target: RetentionTarget,
    label: &'static str,
    description: &'static str,
    bounds: TargetBounds,
    rows: u64,
    bytes: u64,
    rows_per_day: u64,
    growth_bytes_per_day: u64,
}

#[derive(Debug, Serialize)]
struct StorageView {
    db_bytes: u64,
    quota_bytes: Option<u64>,
    used_pct: Option<f64>,
    tables: Vec<TableSize>,
}

#[derive(Debug, Serialize)]
struct TableSize {
    name: String,
    bytes: u64,
}

#[derive(Debug, Serialize)]
struct AdminView {
    settings: RetentionSettings,
    defaults: RetentionSettings,
    effective: Policies,
    pressure: bool,
    targets: Vec<TargetView>,
    presets: Vec<RetentionPreset>,
    storage: StorageView,
    runs: Vec<RunRecord>,
    changes: Vec<SettingsChange>,
}

#[allow(clippy::cast_precision_loss)] // percentages of byte counts
fn pct(part: u64, of: u64) -> f64 {
    if of == 0 {
        0.0
    } else {
        (part as f64 / of as f64 * 1000.0).round() / 10.0
    }
}

async fn build_view(job: &RetentionJob) -> Result<AdminView, StorageError> {
    let pool = job.pool();
    let settings = store::load_settings(pool, job.defaults()).await?;
    let db_bytes = store::database_bytes(pool).await?;
    let pressure = settings.under_pressure(db_bytes);
    let measures = store::measure(pool).await?;
    let tables = store::table_sizes(pool)
        .await?
        .into_iter()
        .take(15)
        .map(|(name, bytes)| TableSize { name, bytes })
        .collect();
    Ok(AdminView {
        effective: settings.effective(pressure),
        pressure,
        targets: measures.iter().map(target_view).collect(),
        presets: presets(),
        storage: StorageView {
            db_bytes,
            quota_bytes: settings.quota_bytes,
            used_pct: settings.quota_bytes.map(|q| pct(db_bytes, q)),
            tables,
        },
        runs: store::recent_runs(pool, 10).await?,
        changes: store::recent_changes(pool, 20).await?,
        defaults: job.defaults().clone(),
        settings,
    })
}

fn target_view(m: &TargetMeasure) -> TargetView {
    TargetView {
        target: m.target,
        label: m.target.label(),
        description: m.target.description(),
        bounds: m.target.bounds(),
        rows: m.rows,
        bytes: m.bytes,
        rows_per_day: m.rows_per_day,
        growth_bytes_per_day: m.growth_bytes_per_day(),
    }
}

async fn view(State(state): State<Arc<AdminState>>) -> Result<Json<AdminView>, Failure> {
    Ok(Json(build_view(&state.job).await?))
}

fn invalid(issues: Vec<RetentionIssue>) -> Response {
    problem(
        StatusCode::BAD_REQUEST,
        "Invalid settings",
        "one or more fields are out of range",
        issues,
    )
}

async fn update(
    State(state): State<Arc<AdminState>>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    Json(new): Json<RetentionSettings>,
) -> Result<Response, Failure> {
    let issues = new.validate();
    if !issues.is_empty() {
        return Ok(invalid(issues));
    }
    let pool = state.job.pool();
    let current = store::load_settings(pool, state.job.defaults()).await?;
    let changed = store::save_settings(pool, &current, &new, Some(&peer.ip().to_string())).await?;
    if changed > 0 {
        tracing::info!(changed, client = %peer.ip(), "retention settings changed");
    }
    Ok(Json(build_view(&state.job).await?).into_response())
}

/// What one target would lose and settle at.
#[derive(Debug, Serialize)]
struct TargetPreview {
    target: RetentionTarget,
    keep_secs: Option<u64>,
    expired_rows: u64,
    expired_bytes: u64,
    /// Size once the retention has been in force for a while (`null` = grows without bound).
    steady_state_bytes: Option<u64>,
}

#[derive(Debug, Serialize)]
struct Preview {
    pressure: bool,
    paused: bool,
    db_bytes: u64,
    quota_bytes: Option<u64>,
    /// Database size not attributed to any target (schema, taxonomy, sources, indexes).
    other_bytes: u64,
    /// Estimated database size once the retention times are in force; targets kept forever
    /// are counted with a year's growth.
    projected_bytes: u64,
    /// Targets kept forever (they grow without bound).
    unbounded: Vec<RetentionTarget>,
    targets: Vec<TargetPreview>,
}

fn build_preview(
    settings: &RetentionSettings,
    db_bytes: u64,
    measures: &[TargetMeasure],
    expired: &BTreeMap<RetentionTarget, u64>,
) -> Preview {
    let pressure = settings.under_pressure(db_bytes);
    let effective = settings.effective(pressure);
    let attributed: u64 = measures.iter().map(|m| m.bytes).sum();
    let other_bytes = db_bytes.saturating_sub(attributed);
    let mut unbounded = Vec::new();
    let mut projected = other_bytes;
    let targets = measures
        .iter()
        .map(|m| {
            let keep = effective.get(&m.target).copied().flatten();
            let rows = if settings.paused {
                0
            } else {
                expired.get(&m.target).copied().unwrap_or(0)
            };
            let steady = m.steady_state_bytes(keep);
            if let Some(b) = steady {
                projected += b;
            } else {
                unbounded.push(m.target);
                projected += m.bytes + m.growth_bytes_per_day() * 365;
            }
            TargetPreview {
                target: m.target,
                keep_secs: keep,
                expired_rows: rows,
                expired_bytes: estimate(m, rows),
                steady_state_bytes: steady,
            }
        })
        .collect();
    Preview {
        pressure,
        paused: settings.paused,
        db_bytes,
        quota_bytes: settings.quota_bytes,
        other_bytes,
        projected_bytes: projected,
        unbounded,
        targets,
    }
}

#[allow(
    clippy::cast_possible_truncation,
    clippy::cast_sign_loss,
    clippy::cast_precision_loss
)]
fn estimate(m: &TargetMeasure, rows: u64) -> u64 {
    (m.bytes_per_row() * rows as f64).round().max(0.0) as u64
}

async fn preview(
    State(state): State<Arc<AdminState>>,
    Json(candidate): Json<RetentionSettings>,
) -> Result<Response, Failure> {
    let issues = candidate.validate();
    if !issues.is_empty() {
        return Ok(invalid(issues));
    }
    let pool = state.job.pool();
    let db_bytes = store::database_bytes(pool).await?;
    let measures = store::measure(pool).await?;
    let effective = candidate.effective(candidate.under_pressure(db_bytes));
    let expired = store::count_expired(pool, &effective).await?;
    Ok(Json(build_preview(&candidate, db_bytes, &measures, &expired)).into_response())
}

async fn run_now(State(state): State<Arc<AdminState>>) -> Result<Response, Failure> {
    match state.job.run_once(Trigger::Manual).await? {
        Some(run) => Ok(Json(run).into_response()),
        None => Ok(problem(
            StatusCode::CONFLICT,
            "Run in progress",
            "a retention run is already in progress; try again shortly",
            Vec::new(),
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn host_names_drop_ports_and_keep_ipv6_brackets() {
        assert_eq!(host_name("localhost:9190"), "localhost");
        assert_eq!(host_name("LocalHost"), "localhost");
        assert_eq!(host_name("127.0.0.1:9190"), "127.0.0.1");
        assert_eq!(host_name("[::1]:9190"), "[::1]");
        assert_eq!(host_name("[::1]"), "[::1]");
        assert_eq!(host_name("evil.example:9190"), "evil.example");
    }

    fn measure(target: RetentionTarget, rows: u64, bytes: u64, per_day: u64) -> TargetMeasure {
        TargetMeasure {
            target,
            rows,
            bytes,
            rows_per_day: per_day,
        }
    }

    #[test]
    fn preview_projects_the_steady_state_and_flags_unbounded_targets() {
        let mut settings = RetentionSettings {
            policies: presets()[0].policies.clone(),
            paused: false,
            quota_bytes: Some(500_000_000),
            pressure_pct: 85,
        };
        let measures = vec![
            measure(RetentionTarget::News, 1_000, 1_000_000, 500),
            measure(RetentionTarget::Outbox, 100, 10_000, 1_000),
        ];
        let expired = BTreeMap::from([(RetentionTarget::News, 200)]);
        let p = build_preview(&settings, 3_000_000, &measures, &expired);
        assert!(!p.pressure);
        assert_eq!(p.other_bytes, 3_000_000 - 1_010_000);
        // News: 500 rows/day × 1000 B × 2 days; outbox: 1000 × 100 B × 1h.
        let news = &p.targets[0];
        assert_eq!(news.expired_rows, 200);
        assert_eq!(news.expired_bytes, 200_000);
        assert_eq!(news.steady_state_bytes, Some(1_000_000));
        assert_eq!(p.targets[1].steady_state_bytes, Some(4_166));
        assert_eq!(p.projected_bytes, 1_990_000 + 1_000_000 + 4_166);
        assert_eq!(p.unbounded, Vec::<RetentionTarget>::new());

        settings.policies.insert(RetentionTarget::News, None);
        settings.paused = true;
        let p = build_preview(&settings, 3_000_000, &measures, &expired);
        // Kept forever: current size plus a year of growth (500 rows/day × 1000 B).
        assert_eq!(
            p.projected_bytes,
            1_990_000 + 1_000_000 + 182_500_000 + 4_166
        );
        assert_eq!(p.unbounded, vec![RetentionTarget::News]);
        assert_eq!(p.targets[0].expired_rows, 0, "paused deletes nothing");
    }
}
