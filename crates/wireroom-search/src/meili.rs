//! Meilisearch implementation of [`SearchIndex`], over Meilisearch's REST API.
//!
//! A small purpose-built client (instead of `meilisearch-sdk`): it needs a dozen endpoints, reuses
//! the workspace's `reqwest`, and avoids the SDK's JWT/crypto dependency tree (ADR-0010).

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use async_trait::async_trait;
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use ulid::Ulid;
use wireroom_config::MeilisearchConfig;
use wireroom_core::Item;
use wireroom_filter::ValidFilter;
use wireroom_filter::meili::attrs;
use wireroom_telemetry::ReadinessCheck;

use crate::document::SearchDocument;

/// No request body.
const NONE: Option<&Value> = None;
use crate::{Facets, IndexStats, SearchError, SearchIndex, SearchPage, SearchRequest, SearchSort};

/// How long to wait for an indexing task.
const TASK_TIMEOUT: Duration = Duration::from_secs(120);
/// Upper bound on hits reachable by offset pagination.
pub const MAX_TOTAL_HITS: usize = 10_000;

fn engine(e: impl std::fmt::Display) -> SearchError {
    SearchError::Engine(e.to_string())
}

/// Installs the `ring` rustls provider once (reqwest is built without a default provider).
#[allow(deprecated)] // see ADR-0008
fn install_crypto_provider() {
    let _ = rustls::crypto::ring::default_provider().install_default();
}

#[derive(Deserialize)]
struct Enqueued {
    #[serde(rename = "taskUid")]
    task_uid: u64,
}

#[derive(Deserialize)]
struct TaskStatus {
    status: String,
    #[serde(default)]
    error: Option<Value>,
}

#[derive(Deserialize)]
struct Hit {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct SearchResponse {
    hits: Vec<Hit>,
    #[serde(default)]
    estimated_total_hits: Option<usize>,
    #[serde(default)]
    total_hits: Option<usize>,
    #[serde(default)]
    facet_distribution: Option<BTreeMap<String, BTreeMap<String, usize>>>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct StatsResponse {
    number_of_documents: usize,
    is_indexing: bool,
}

/// Minimal Meilisearch REST client.
#[derive(Clone)]
pub struct MeiliClient {
    http: reqwest::Client,
    base: String,
    key: Option<String>,
}

impl MeiliClient {
    fn new(config: &MeilisearchConfig) -> Result<Self, SearchError> {
        install_crypto_provider();
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(5))
            .timeout(Duration::from_secs(30))
            .build()
            .map_err(engine)?;
        Ok(Self {
            http,
            base: config.url.as_str().trim_end_matches('/').to_owned(),
            key: config.api_key.as_ref().map(|k| k.expose().clone()),
        })
    }

    async fn call<B: serde::Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<(StatusCode, Value), SearchError> {
        let mut request = self.http.request(method, format!("{}{path}", self.base));
        if let Some(key) = &self.key {
            request = request.bearer_auth(key);
        }
        if let Some(body) = body {
            request = request.json(body);
        }
        let response = request.send().await.map_err(engine)?;
        let status = response.status();
        let text = response.text().await.map_err(engine)?;
        let value = if text.is_empty() {
            Value::Null
        } else {
            serde_json::from_str(&text).unwrap_or(Value::String(text))
        };
        Ok((status, value))
    }

    async fn json<T: DeserializeOwned, B: serde::Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<T, SearchError> {
        let (status, value) = self.call(method, path, body).await?;
        if !status.is_success() {
            let message = value
                .get("message")
                .and_then(Value::as_str)
                .map_or_else(|| value.to_string(), str::to_owned);
            return Err(SearchError::Engine(format!("HTTP {status}: {message}")));
        }
        serde_json::from_value(value).map_err(engine)
    }

    /// Enqueues a task and waits until Meilisearch finished it.
    async fn task<B: serde::Serialize + ?Sized>(
        &self,
        method: Method,
        path: &str,
        body: Option<&B>,
    ) -> Result<(), SearchError> {
        let enqueued: Enqueued = self.json(method, path, body).await?;
        let started = Instant::now();
        let mut delay = Duration::from_millis(25);
        loop {
            let task: TaskStatus = self
                .json(Method::GET, &format!("/tasks/{}", enqueued.task_uid), NONE)
                .await?;
            match task.status.as_str() {
                "succeeded" => return Ok(()),
                "failed" | "canceled" => {
                    let reason = task
                        .error
                        .as_ref()
                        .and_then(|e| e.get("message"))
                        .and_then(Value::as_str)
                        .unwrap_or("unknown error")
                        .to_owned();
                    return Err(SearchError::Task(reason));
                }
                _ if started.elapsed() > TASK_TIMEOUT => {
                    return Err(SearchError::Task(format!(
                        "task {} timed out",
                        enqueued.task_uid
                    )));
                }
                _ => {
                    tokio::time::sleep(delay).await;
                    delay = (delay * 2).min(Duration::from_millis(500));
                }
            }
        }
    }

    /// `GET /health`.
    pub async fn health(&self) -> Result<(), SearchError> {
        let (status, body) = self.call(Method::GET, "/health", NONE).await?;
        if status.is_success() {
            Ok(())
        } else {
            Err(SearchError::Engine(format!("HTTP {status}: {body}")))
        }
    }
}

/// Meilisearch-backed index.
#[derive(Clone)]
pub struct MeiliSearch {
    client: MeiliClient,
    index: String,
}

impl MeiliSearch {
    /// Creates a client for the configured index.
    pub fn new(config: &MeilisearchConfig) -> Result<Self, SearchError> {
        Self::with_index(config, &config.index)
    }

    /// Creates a client for a named index (e.g. a reindex target).
    pub fn with_index(config: &MeilisearchConfig, index: &str) -> Result<Self, SearchError> {
        Ok(Self {
            client: MeiliClient::new(config)?,
            index: index.to_owned(),
        })
    }

    /// Index name.
    pub fn index_name(&self) -> &str {
        &self.index
    }

    fn path(&self, suffix: &str) -> String {
        format!("/indexes/{}{suffix}", self.index)
    }

    fn settings() -> Value {
        json!({
            "filterableAttributes": attrs::FILTERABLE,
            "sortableAttributes": attrs::SORTABLE,
            "searchableAttributes": attrs::SEARCHABLE,
            "pagination": { "maxTotalHits": MAX_TOTAL_HITS },
            "faceting": { "maxValuesPerFacet": 500 },
        })
    }

    /// Atomically swaps this index with `other` (zero-downtime reindex), then deletes this one
    /// (which then holds the old content).
    pub async fn swap_into(&self, other: &str) -> Result<(), SearchError> {
        let body = json!([{ "indexes": [self.index, other] }]);
        self.client
            .task(Method::POST, "/swap-indexes", Some(&body))
            .await?;
        self.delete_index().await
    }

    /// Deletes this index.
    pub async fn delete_index(&self) -> Result<(), SearchError> {
        self.client.task(Method::DELETE, &self.path(""), NONE).await
    }

    /// The REST client (for readiness checks).
    pub fn client(&self) -> MeiliClient {
        self.client.clone()
    }

    async fn query(&self, body: &Value) -> Result<SearchResponse, SearchError> {
        self.client
            .json(Method::POST, &self.path("/search"), Some(body))
            .await
    }
}

#[async_trait]
impl SearchIndex for MeiliSearch {
    async fn ensure_ready(&self) -> Result<(), SearchError> {
        let (status, _) = self.client.call(Method::GET, &self.path(""), NONE).await?;
        if status == StatusCode::NOT_FOUND {
            let body = json!({ "uid": self.index, "primaryKey": attrs::ID });
            // Another replica may create it concurrently ("index_already_exists"); that is fine.
            if let Err(e) = self
                .client
                .task(Method::POST, "/indexes", Some(&body))
                .await
            {
                tracing::debug!(error = %e, "index creation did not succeed; checking it exists");
            }
        }
        self.client
            .task(
                Method::PATCH,
                &self.path("/settings"),
                Some(&Self::settings()),
            )
            .await
    }

    async fn upsert(&self, items: &[Item]) -> Result<(), SearchError> {
        if items.is_empty() {
            return Ok(());
        }
        let docs: Vec<SearchDocument> = items.iter().map(SearchDocument::from).collect();
        // Serialize the documents directly: going through `serde_json::Value` would widen `f32`
        // values (0.7 → 0.699999988...) and break equality with filter bounds.
        self.client
            .task(
                Method::POST,
                &self.path("/documents?primaryKey=id"),
                Some(docs.as_slice()),
            )
            .await
    }

    async fn delete(&self, ids: &[Ulid]) -> Result<(), SearchError> {
        if ids.is_empty() {
            return Ok(());
        }
        let body = json!(ids.iter().map(ToString::to_string).collect::<Vec<_>>());
        self.client
            .task(
                Method::POST,
                &self.path("/documents/delete-batch"),
                Some(&body),
            )
            .await
    }

    async fn search(&self, request: &SearchRequest<'_>) -> Result<SearchPage, SearchError> {
        let sort: &[&str] = match request.sort {
            SearchSort::Relevance => &[],
            SearchSort::PublishedDesc => &["published_at_ms:desc"],
            SearchSort::ImportanceDesc => &["importance:desc", "published_at_ms:desc"],
        };
        let mut body = json!({
            "offset": request.offset,
            "limit": request.limit,
            "attributesToRetrieve": [attrs::ID],
        });
        if let Some(q) = request.filter.q.as_deref() {
            body["q"] = json!(q);
        }
        if let Some(f) = request.filter.to_meili() {
            body["filter"] = json!(f);
        }
        if !sort.is_empty() {
            body["sort"] = json!(sort);
        }
        let res = self.query(&body).await?;
        let ids = res
            .hits
            .iter()
            .filter_map(|h| Ulid::from_string(&h.id).ok())
            .collect();
        Ok(SearchPage {
            ids,
            estimated_total: res.estimated_total_hits.or(res.total_hits),
        })
    }

    async fn facets(
        &self,
        filter: &ValidFilter,
        fields: &[&str],
    ) -> Result<(Facets, Option<usize>), SearchError> {
        let mut body = json!({ "limit": 0, "facets": fields });
        if let Some(q) = filter.q.as_deref() {
            body["q"] = json!(q);
        }
        if let Some(f) = filter.to_meili() {
            body["filter"] = json!(f);
        }
        let res = self.query(&body).await?;
        Ok((
            res.facet_distribution.unwrap_or_default(),
            res.estimated_total_hits.or(res.total_hits),
        ))
    }

    async fn stats(&self) -> Result<IndexStats, SearchError> {
        let s: StatsResponse = self
            .client
            .json(Method::GET, &self.path("/stats"), NONE)
            .await?;
        Ok(IndexStats {
            documents: s.number_of_documents,
            is_indexing: s.is_indexing,
        })
    }
}

/// `/readyz` check: Meilisearch reports healthy.
pub struct MeiliReadiness {
    client: MeiliClient,
}

impl MeiliReadiness {
    /// Wraps a client.
    pub fn new(client: MeiliClient) -> Self {
        Self { client }
    }
}

#[async_trait]
impl ReadinessCheck for MeiliReadiness {
    fn name(&self) -> &'static str {
        "meilisearch"
    }

    async fn check(&self) -> Result<(), String> {
        self.client.health().await.map_err(|e| e.to_string())
    }
}
