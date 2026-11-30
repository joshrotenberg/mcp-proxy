//! Admin HTTP API for proxy introspection and management.
//!
//! The admin API runs on the same HTTP server as the MCP endpoint and is
//! mounted under the `/admin` path prefix. It provides read-only
//! introspection endpoints and management operations for backends, sessions,
//! caching, and configuration.
//!
//! # Endpoint reference
//!
//! | Method | Path | Description |
//! |--------|------|-------------|
//! | `GET` | `/admin/health` | Aggregated health status of all backends |
//! | `GET` | `/admin/backends` | List all backends with metadata |
//! | `GET` | `/admin/backends/{name}/health` | Health status for a single backend |
//! | `GET` | `/admin/backends/{name}/health/history` | Health state transition history for a backend |
//! | `POST` | `/admin/backends/add` | Add a new backend at runtime |
//! | `PUT` | `/admin/backends/{name}` | Update an existing backend's configuration |
//! | `DELETE` | `/admin/backends/{name}` | Remove a backend at runtime |
//! | `GET` | `/admin/sessions` | List active MCP sessions (summary) |
//! | `GET` | `/admin/sessions/detail` | List active MCP sessions (full detail) |
//! | `DELETE` | `/admin/sessions/{id}` | Terminate a session by ID |
//! | `GET` | `/admin/stats` | Aggregated proxy statistics |
//! | `GET` | `/admin/circuit-breakers` | Local circuit-breaker state |
//! | `GET` | `/admin/cache/stats` | Cache hit/miss statistics |
//! | `POST` | `/admin/cache/clear` | Flush the response cache |
//! | `GET` | `/admin/config` | Redacted startup configuration (TOML) |
//! | `PUT` | `/admin/config` | Save admitted config; asynchronous reload or restart required |
//! | `POST` | `/admin/config/validate` | Validate config and live admission without applying it |
//! | `GET` | `/admin/config/status` | Last reload attempt, config file digests and restart reasons |
//! | `GET` | `/admin/config/effective` | Live policy and backend set, with each backend's source and pending update |
//! | `GET` | `/admin/metrics` | Prometheus metrics scrape endpoint (feature `metrics`) |
//! | `GET` | `/admin/openapi.json` | OpenAPI spec (feature `openapi`) |
//!
//! # OpenAPI contracts and versioning
//!
//! With `openapi` enabled (default), `GET /admin/openapi.json` returns an OpenAPI
//! 3.1 document describing every explicit admin operation, parameters, request
//! bodies, response schemas/media types, and dedicated bearer authentication.
//! Fetch it with `Authorization: Bearer <security.admin_token>`; ordinary proxy
//! tokens cannot read it. Without the feature the endpoint is absent, and without
//! a management token every admin request is denied. The document contains static
//! contracts, never configured credentials or live backend/session data.
//!
//! `info.version` intentionally follows the mcp-proxy package version, independently
//! of the configurable `proxy.version` identity. Pin the document/package version
//! for generated clients and review changes when upgrading. JSON Schema nullable
//! types follow OpenAPI 3.1. Axum also supplies HEAD for GET routes; those implicit
//! empty-body operations are not separately listed. The route registry feeds
//! runtime registration and generated paths; tests check inventory, local schema
//! references and actual configured HTTP response shapes. Lower-level embedding
//! callers remain responsible for mounting this router at `/admin`.
//!
//! Metrics is always registered and returns text (empty without a recorder or the
//! `metrics` feature). Config endpoints consume/return text: validation parses TOML;
//! saving follows the config file extension, with YAML requiring its feature.
//! GET config is the redacted startup snapshot. PUT success means saved, not
//! applied; inspect `/admin/config/status` for pending/restart-required state.
//! JSON extractor errors use text responses (400/413/415/422), unlike structured
//! handler errors. Missing cached health returns an empty 404. Authentication
//! failures use a JSON-RPC-shaped HTTP 401 with null ID; a stopped configured
//! proxy returns an empty HTTP 503 before auth. Backend replacement initializes
//! the new connection before it takes over and keeps the existing backend on
//! failure. While hot reload is active, backends declared in the watched config
//! file are changed only through the file (409 otherwise).
//!
//! # Health checking
//!
//! Backend health is monitored by a background task ([`spawn_health_checker`])
//! that periodically sends `ping` requests to each backend and records
//! pass/fail status. The cached results are stored in [`AdminState`] and
//! served by the `/admin/health` endpoint without per-request latency.
//!
//! Health state transitions (healthy -> unhealthy or vice versa) are recorded
//! in a ring buffer of [`HealthEvent`] entries (capped at 100 events). The
//! per-backend history is available at `/admin/backends/{name}/health/history`.
//!
//! # Session management
//!
//! The proxy tracks active MCP sessions (SSE and Streamable HTTP transports).
//! The `/admin/sessions` endpoint lists session IDs and metadata, while
//! `/admin/sessions/{id}` (DELETE) terminates a session by closing its
//! transport.
//!
//! # Cache management
//!
//! When response caching is enabled, `/admin/cache/stats` reports hit/miss
//! counts and `/admin/cache/clear` flushes all cached entries.
//!
//! # Authentication
//!
//! All admin endpoints require the dedicated `security.admin_token`. Ordinary
//! and scoped proxy credentials never grant management rights. Without a
//! management credential all admin requests are denied, including local/dev
//! deployments. JWT/OAuth configuration continues to require an admin token.
//!
//! The token supports `${ENV_VAR}` syntax for environment variable expansion.

use std::collections::HashMap;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::extract::{Extension, Path};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json};
#[cfg(feature = "openapi")]
use axum::routing::get;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use tokio::sync::RwLock;
use tower_mcp::SessionHandle;
use tower_mcp::proxy::McpProxy;

/// Cached health status, updated periodically by a background task.
#[derive(Clone)]
pub struct AdminState {
    health: Arc<RwLock<Vec<BackendStatus>>>,
    health_history: Arc<RwLock<Vec<HealthEvent>>>,
    proxy_name: String,
    proxy_version: String,
    backend_count: usize,
}

/// A health state transition event.
#[derive(Debug, Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct HealthEvent {
    /// Backend namespace.
    pub namespace: String,
    /// New health state.
    pub healthy: bool,
    /// When the transition occurred.
    pub timestamp: DateTime<Utc>,
}

/// Maximum health history events to retain.
const MAX_HEALTH_HISTORY: usize = 100;

impl AdminState {
    /// Get a snapshot of backend health status.
    pub async fn health(&self) -> Vec<BackendStatus> {
        let now = Utc::now();
        let mut health = self.health.read().await.clone();
        for status in &mut health {
            status.age_seconds = status
                .last_checked_at
                .map(|checked| (now - checked).num_seconds().max(0) as u64);
        }
        health
    }

    /// Proxy name from config.
    pub fn proxy_name(&self) -> &str {
        &self.proxy_name
    }

    /// Proxy version from config.
    pub fn proxy_version(&self) -> &str {
        &self.proxy_version
    }

    /// Number of configured backends.
    pub fn backend_count(&self) -> usize {
        self.backend_count
    }
}

/// Health status of a single backend, updated by the background health checker.
#[derive(Serialize, Clone)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub struct BackendStatus {
    /// Backend namespace (e.g. "db/").
    pub namespace: String,
    /// Whether the backend responded to the last health check.
    pub healthy: bool,
    /// Timestamp of the last health check.
    pub last_checked_at: Option<DateTime<Utc>>,
    /// Number of consecutive failed health checks.
    pub consecutive_failures: u32,
    /// Last error message from a failed health check.
    pub error: Option<String>,
    /// Transport type (e.g. "stdio", "http").
    pub transport: Option<String>,
    /// Seconds since `last_checked_at`, computed when the status is read.
    pub age_seconds: Option<u64>,
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct AdminBackendsResponse {
    proxy: ProxyInfo,
    backends: Vec<BackendStatus>,
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct ProxyInfo {
    name: String,
    version: String,
    backend_count: usize,
    active_sessions: usize,
}

/// Per-backend metadata passed in from config at startup.
#[derive(Clone)]
pub struct BackendMeta {
    /// Transport type string (e.g. "stdio", "http").
    pub transport: String,
}

/// Owns a health worker and its runtime. Drop cancels without blocking.
/// Retain this handle while health checking is needed; use [`Self::shutdown`]
/// to cancel and join the worker explicitly.
#[must_use = "dropping this handle cancels health checking"]
pub struct HealthChecker {
    stop: tokio::sync::watch::Sender<bool>,
    thread: Option<std::thread::JoinHandle<()>>,
}
impl HealthChecker {
    pub(crate) fn cancel(&self) {
        self.stop.send_replace(true);
    }
    /// Cancel and join the health worker without blocking the Tokio runtime.
    pub async fn shutdown(mut self) -> anyhow::Result<()> {
        self.cancel();
        if let Some(thread) = self.thread.take() {
            tokio::task::spawn_blocking(move || thread.join())
                .await
                .map_err(|_| anyhow::anyhow!("joining health checker task failed"))?
                .map_err(|_| anyhow::anyhow!("health checker thread panicked"))?;
        }
        Ok(())
    }
}
impl Drop for HealthChecker {
    fn drop(&mut self) {
        self.cancel();
    }
}

/// Spawn an owned worker that periodically health-checks backends.
///
/// Returns cached state and a lifetime handle. Low-level callers must retain
/// the handle (a change from the previous detached-worker API). [`crate::Proxy`]
/// owns it for configured applications. Cancellation interrupts even a pending
/// health check; ordinary health checks keep their existing timeout policy.
pub fn spawn_health_checker(
    proxy: McpProxy,
    proxy_name: String,
    proxy_version: String,
    backend_count: usize,
    backend_meta: HashMap<String, BackendMeta>,
) -> (AdminState, HealthChecker) {
    let health: Arc<RwLock<Vec<BackendStatus>>> = Arc::new(RwLock::new(Vec::new()));
    let health_writer = Arc::clone(&health);
    let health_history: Arc<RwLock<Vec<HealthEvent>>> = Arc::new(RwLock::new(Vec::new()));
    let history_writer = Arc::clone(&health_history);

    let (stop, mut stopped) = tokio::sync::watch::channel(false);
    let dispatch = tracing::dispatcher::get_default(Clone::clone);
    let thread = std::thread::spawn(move || {
        let _guard = tracing::dispatcher::set_default(&dispatch);
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .expect("admin health check runtime");

        let mut failure_counts: HashMap<String, u32> = HashMap::new();
        // Track previous health state for transition detection
        let mut prev_healthy: HashMap<String, bool> = HashMap::new();

        rt.block_on(async move {
            tokio::select! {
                biased;
                _ = stopped.wait_for(|stopped| *stopped) => {},
                _ = async move { loop {
                let results = proxy.health_check().await;
                let now = Utc::now();
                let mut transitions = Vec::new();

                let statuses: Vec<BackendStatus> = results
                    .into_iter()
                    .map(|h| {
                        let count = failure_counts.entry(h.namespace.clone()).or_insert(0);
                        if h.healthy {
                            *count = 0;
                        } else {
                            *count += 1;
                        }

                        // Detect health state transitions
                        let prev = prev_healthy.get(&h.namespace).copied();
                        if prev != Some(h.healthy) {
                            transitions.push(HealthEvent {
                                namespace: h.namespace.clone(),
                                healthy: h.healthy,
                                timestamp: now,
                            });
                            prev_healthy.insert(h.namespace.clone(), h.healthy);
                        }

                        let meta = backend_meta.get(&h.namespace);
                        BackendStatus {
                            namespace: h.namespace,
                            healthy: h.healthy,
                            last_checked_at: Some(now),
                            consecutive_failures: *count,
                            error: if h.healthy {
                                None
                            } else {
                                Some("ping failed".to_string())
                            },
                            transport: meta.map(|m| m.transport.clone()),
                            age_seconds: None,
                        }
                    })
                    .collect();

                *health_writer.write().await = statuses;

                // Record transitions to history
                if !transitions.is_empty() {
                    let mut history = history_writer.write().await;
                    history.extend(transitions);
                    // Trim to max size
                    if history.len() > MAX_HEALTH_HISTORY {
                        let excess = history.len() - MAX_HEALTH_HISTORY;
                        history.drain(..excess);
                    }
                }

                tokio::time::sleep(Duration::from_secs(10)).await;
            }} => {},
            }
        });
        drop(rt);
        tracing::info!("Health checker stopped");
    });

    (
        AdminState {
            health,
            health_history,
            proxy_name,
            proxy_version,
            backend_count,
        },
        HealthChecker {
            stop,
            thread: Some(thread),
        },
    )
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/backends",
    description = "List backend metadata and startup proxy identity.",
    operation_id = "backends",
    responses((status = 200, description = "Backend metadata", body = AdminBackendsResponse, content_type = "application/json"))
))]
async fn handle_backends(
    Extension(state): Extension<AdminState>,
    Extension(session_handle): Extension<SessionHandle>,
) -> Json<AdminBackendsResponse> {
    let backends = state.health.read().await.clone();
    let active_sessions = session_handle.session_count().await;

    Json(AdminBackendsResponse {
        proxy: ProxyInfo {
            name: state.proxy_name,
            version: state.proxy_version,
            backend_count: state.backend_count,
            active_sessions,
        },
        backends,
    })
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/health",
    description = "Read cached aggregate health; degraded health still returns HTTP 200.",
    operation_id = "health",
    responses((status = 200, description = "Cached aggregate health", body = HealthResponse, content_type = "application/json"))
))]
async fn handle_health(Extension(state): Extension<AdminState>) -> Json<HealthResponse> {
    let backends = state.health.read().await;
    let all_healthy = backends.iter().all(|b| b.healthy);
    let unhealthy: Vec<String> = backends
        .iter()
        .filter(|b| !b.healthy)
        .map(|b| b.namespace.clone())
        .collect();
    Json(HealthResponse {
        status: if all_healthy { "healthy" } else { "degraded" }.to_string(),
        unhealthy_backends: unhealthy,
    })
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct HealthResponse {
    status: String,
    unhealthy_backends: Vec<String>,
}

#[cfg(feature = "metrics")]
#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/metrics",
    description = "Scrape Prometheus text; an absent recorder or disabled metrics feature returns an empty string.",
    operation_id = "metrics",
    responses((status = 200, description = "Prometheus text (possibly empty)", body = String, content_type = "text/plain"))
))]
async fn handle_metrics(
    Extension(handle): Extension<Option<metrics_exporter_prometheus::PrometheusHandle>>,
    Extension(recorder): Extension<Option<crate::metrics::MetricsRecorder>>,
    Extension(state): Extension<AdminState>,
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
) -> impl IntoResponse {
    if let Some(recorder) = recorder {
        state_gauges(&recorder, &state, &policy).await;
    }
    match handle {
        Some(h) => {
            h.run_upkeep();
            h.render()
        }
        None => String::new(),
    }
}

/// Set gauges and counters that describe state rather than requests, just
/// before a scrape: backend health and check time for startup backends
/// (runtime-added ones are omitted to keep the label set fixed), and watcher
/// reload results.
#[cfg(feature = "metrics")]
async fn state_gauges(
    recorder: &crate::metrics::MetricsRecorder,
    state: &AdminState,
    policy: &crate::reload_policy::ReloadPolicy,
) {
    let (names, separator) = policy.startup_backends();
    let health = state.health().await;
    let reloads = policy.reload_counts();
    let failed = policy.status().failed_backends.len();
    recorder.emit(|| {
        for status in &health {
            let Some(name) = names.iter().find(|name| {
                status
                    .namespace
                    .strip_prefix(name.as_str())
                    .is_some_and(|rest| rest.is_empty() || rest == separator)
            }) else {
                continue;
            };
            metrics::gauge!("mcp_proxy_backend_healthy", "backend" => name.clone())
                .set(if status.healthy { 1.0 } else { 0.0 });
            if let Some(checked) = status.last_checked_at {
                metrics::gauge!(
                    "mcp_proxy_backend_health_checked_timestamp_seconds",
                    "backend" => name.clone()
                )
                .set(checked.timestamp_millis() as f64 / 1000.0);
            }
        }
        for (result, count) in reloads {
            metrics::counter!("mcp_proxy_config_reloads_total", "result" => result).absolute(count);
        }
        metrics::gauge!("mcp_proxy_config_failed_backends").set(failed as f64);
    });
}

#[cfg(not(feature = "metrics"))]
#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/metrics",
    description = "Scrape Prometheus text; an absent recorder or disabled metrics feature returns an empty string.",
    operation_id = "metrics",
    responses((status = 200, description = "Prometheus text (possibly empty)", body = String, content_type = "text/plain"))
))]
async fn handle_metrics() -> impl IntoResponse {
    String::new()
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/cache/stats",
    description = "Read cache statistics; no cache returns an empty array.",
    operation_id = "cache_stats",
    responses((status = 200, description = "Cache statistics", body = [crate::cache::CacheStatsSnapshot], content_type = "application/json"))
))]
async fn handle_cache_stats(
    Extension(cache_handle): Extension<Option<crate::cache::CacheHandle>>,
) -> Json<Vec<crate::cache::CacheStatsSnapshot>> {
    match cache_handle {
        Some(h) => Json(h.stats().await),
        None => Json(vec![]),
    }
}

#[cfg_attr(feature = "openapi", utoipa::path(
    post,
    path = "/admin/cache/clear",
    description = "Clear configured caches; this does not terminate MCP sessions.",
    operation_id = "cache_clear",
    responses((status = 200, description = "caches cleared or no caches configured", body = String, content_type = "text/plain"))
))]
async fn handle_cache_clear(
    Extension(cache_handle): Extension<Option<crate::cache::CacheHandle>>,
) -> &'static str {
    if let Some(h) = cache_handle {
        h.clear().await;
        "caches cleared"
    } else {
        "no caches configured"
    }
}

/// Create an `AdminState` directly for testing.
#[cfg(test)]
pub(crate) fn test_admin_state(
    proxy_name: &str,
    proxy_version: &str,
    backend_count: usize,
    statuses: Vec<BackendStatus>,
) -> AdminState {
    AdminState {
        health: Arc::new(RwLock::new(statuses)),
        health_history: Arc::new(RwLock::new(Vec::new())),
        proxy_name: proxy_name.to_string(),
        proxy_version: proxy_version.to_string(),
        backend_count,
    }
}

/// Metrics handle type -- wraps the Prometheus handle when the feature is enabled.
#[cfg(feature = "metrics")]
pub type MetricsHandle = Option<metrics_exporter_prometheus::PrometheusHandle>;
/// Metrics handle type -- no-op when the metrics feature is disabled.
#[cfg(not(feature = "metrics"))]
pub type MetricsHandle = Option<()>;

// ---------------------------------------------------------------------------
// Management API handlers
// ---------------------------------------------------------------------------

/// Request body for adding an HTTP backend via REST.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct AddBackendRequest {
    /// Backend name (becomes the namespace prefix).
    name: String,
    /// Backend URL.
    url: String,
    /// Optional bearer token for the backend.
    bearer_token: Option<String>,
}

/// Response body for backend operations.
#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct BackendOpResponse {
    ok: bool,
    message: String,
}

#[cfg_attr(feature = "openapi", utoipa::path(
    post,
    path = "/admin/backends/add",
    description = "Connect and initialize a new plain HTTP backend; admission failures retain existing backends. While hot reload is active, names declared in the watched config file are rejected.",
    operation_id = "add_backend",
    request_body(content = AddBackendRequest, content_type = "application/json"),
    responses((status = 201, description = "Backend initialized", body = BackendOpResponse, content_type = "application/json"),
        (status = 400, description = "Invalid backend configuration or malformed JSON", content((BackendOpResponse = "application/json"), (String = "text/plain"))),
        (status = 409, description = "Duplicate name, name owned by the watched config file, restart-required policy or connection/initialization failure", body = BackendOpResponse, content_type = "application/json"),
        (status = 413, description = "Body exceeds the configured HTTP body limit", body = String, content_type = "text/plain"),
        (status = 415, description = "Content-Type must be application/json", body = String, content_type = "text/plain"),
        (status = 422, description = "JSON does not match the request schema", body = String, content_type = "text/plain"))
))]
async fn handle_add_backend(
    Extension(proxy): Extension<McpProxy>,
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
    Json(req): Json<AddBackendRequest>,
) -> (StatusCode, Json<BackendOpResponse>) {
    let backend =
        match policy.prepare_http_backend(&req.name, &req.url, req.bearer_token.as_deref()) {
            Ok(backend) => backend,
            Err(error) => {
                return (
                    StatusCode::BAD_REQUEST,
                    Json(BackendOpResponse {
                        ok: false,
                        message: error.to_string(),
                    }),
                );
            }
        };
    if let Err(error) = policy.check_backend_change(&req.name) {
        return (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: error.to_string(),
            }),
        );
    }

    let _mutation = policy.lock_mutations().await;
    if let Err(error) = policy.check_management_owner(&req.name) {
        return (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: error.to_string(),
            }),
        );
    }

    let mut transport = tower_mcp::client::HttpClientTransport::new(&req.url);
    if let Some(token) = &backend.bearer_token {
        transport = transport.bearer_token(token);
    }

    match proxy
        .add_backend_with_layer(
            &req.name,
            policy.connections().wrap(transport),
            crate::diagnostics::DynamicAttempts::new(&req.name),
        )
        .await
    {
        Ok(()) => {
            policy.backend_active(&backend, crate::reload_policy::BackendSource::Admin);
            (
                StatusCode::CREATED,
                Json(BackendOpResponse {
                    ok: true,
                    message: format!("Backend '{}' added", req.name),
                }),
            )
        }
        Err(_) => (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: "Failed to add backend; check backend reachability and configuration"
                    .into(),
            }),
        ),
    }
}

#[cfg_attr(feature = "openapi", utoipa::path(
    delete,
    path = "/admin/backends/{name}",
    description = "Remove an unreferenced plain backend; policy-bearing backends require restart. While hot reload is active, backends declared in the watched config file are removed only through the file.",
    operation_id = "remove_backend",
    params(("name" = String, Path, description = "Backend name")),
    responses((status = 200, description = "Backend removed", body = BackendOpResponse, content_type = "application/json"),
        (status = 404, description = "Backend not found", body = BackendOpResponse, content_type = "application/json"),
        (status = 409, description = "Restart required, or the backend is owned by the watched config file; active backend retained", body = BackendOpResponse, content_type = "application/json"),
        (status = 400, description = "Invalid path encoding", body = String, content_type = "text/plain"))
))]
async fn handle_remove_backend(
    Extension(proxy): Extension<McpProxy>,
    Path(name): Path<String>,
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
) -> (StatusCode, Json<BackendOpResponse>) {
    if let Err(error) = policy.check_backend_change(&name) {
        return (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: error.to_string(),
            }),
        );
    }

    let _mutation = policy.lock_mutations().await;
    if let Err(error) = policy.check_management_owner(&name) {
        return (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: error.to_string(),
            }),
        );
    }

    if proxy.remove_backend(&name).await {
        policy.backend_removed(&name);
        (
            StatusCode::OK,
            Json(BackendOpResponse {
                ok: true,
                message: format!("Backend '{}' removed", name),
            }),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(BackendOpResponse {
                ok: false,
                message: format!("Backend '{}' not found", name),
            }),
        )
    }
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/config",
    description = "Read the redacted startup TOML snapshot, not a live or round-trippable desired configuration.",
    operation_id = "get_config",
    responses((status = 200, description = "Redacted startup TOML", body = String, content_type = "text/plain"))
))]
async fn handle_get_config(
    Extension(config_toml): Extension<std::sync::Arc<String>>,
) -> impl IntoResponse {
    config_toml.as_str().to_string()
}

fn resolve_config(
    mut config: crate::config::ProxyConfig,
) -> anyhow::Result<crate::config::ProxyConfig> {
    config.prepare()?;
    Ok(config)
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct ConfigChangeResponse {
    ok: bool,
    message: String,
    applied: bool,
    restart_required: bool,
    /// SHA-256 of the submitted body; the same value `sha256sum` prints for
    /// a file with that content.
    digest: String,
    /// What the submitted revision would change in the live backend set;
    /// null when the body is not a valid configuration.
    changes: Option<crate::reload_policy::BackendChanges>,
    /// Why the submitted revision requires a restart, as codes and
    /// configuration paths; never values.
    restart_reasons: Vec<crate::reload_policy::RestartReason>,
}
fn config_response(
    status: StatusCode,
    ok: bool,
    message: impl Into<String>,
    restart_required: bool,
    body: &str,
) -> (StatusCode, Json<ConfigChangeResponse>) {
    (
        status,
        Json(ConfigChangeResponse {
            ok,
            message: message.into(),
            applied: false,
            restart_required,
            digest: crate::reload_policy::digest(body.as_bytes()),
            changes: None,
            restart_reasons: Vec::new(),
        }),
    )
}
/// Fill in what an admitted or rejected `config` would change.
fn with_changes(
    mut response: (StatusCode, Json<ConfigChangeResponse>),
    policy: &crate::reload_policy::ReloadPolicy,
    config: &crate::config::ProxyConfig,
    reasons: Vec<crate::reload_policy::RestartReason>,
) -> (StatusCode, Json<ConfigChangeResponse>) {
    response.1.changes = Some(policy.changes(config));
    response.1.restart_reasons = reasons;
    response
}
#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/config/status",
    description = "Read last reload-attempt and watcher status without exposing configuration.",
    operation_id = "config_status",
    responses((status = 200, description = "Last attempt (not proof that every backend is healthy)", body = crate::reload_policy::ReloadStatus, content_type = "application/json"))
))]
async fn handle_config_status(
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
) -> Json<crate::reload_policy::ReloadStatus> {
    Json(policy.status())
}
#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/config/effective",
    description = "Read the live configuration: the redacted startup policy, which cannot change without a restart, and the live backend set with each backend's source and pending update. Never includes URLs, commands, headers, tokens or error messages.",
    operation_id = "effective_config",
    responses((status = 200, description = "Live configuration", body = crate::reload_policy::EffectiveConfig, content_type = "application/json"))
))]
async fn handle_effective_config(
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
) -> Json<crate::reload_policy::EffectiveConfig> {
    Json(policy.effective())
}
#[cfg_attr(feature = "openapi", utoipa::path(
    post,
    path = "/admin/config/validate",
    description = "Validate TOML, required environment references and live admission without applying changes.",
    operation_id = "validate_config",
    request_body(content = String, content_type = "text/plain", description = "Raw configuration text; content type does not select the parser"),
    responses((status = 200, description = "Valid and admitted; applied is false", body = ConfigChangeResponse, content_type = "application/json"),
        (status = 400, description = "Invalid configuration or invalid UTF-8", content((ConfigChangeResponse = "application/json"), (String = "text/plain"))),
        (status = 409, description = "Restart required", body = ConfigChangeResponse, content_type = "application/json"),
        (status = 413, description = "Body exceeds the configured HTTP body limit", body = String, content_type = "text/plain"))
))]
async fn handle_validate_config(
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
    body: String,
) -> (StatusCode, Json<ConfigChangeResponse>) {
    match crate::config::ProxyConfig::parse(&body).and_then(resolve_config) {
        Ok(config) => {
            if let Err(error) = policy.check(&config) {
                let reasons = crate::reload_policy::restart_reasons(&error);
                let response =
                    config_response(StatusCode::CONFLICT, false, error.to_string(), true, &body);
                return with_changes(response, &policy, &config, reasons);
            }
            let response = config_response(
                StatusCode::OK,
                true,
                "Valid config; supported live changes only. Validation does not apply changes",
                !policy.status().watcher_active,
                &body,
            );
            with_changes(response, &policy, &config, Vec::new())
        }
        Err(error) => config_response(
            StatusCode::BAD_REQUEST,
            false,
            format!("Invalid config: {error}"),
            false,
            &body,
        ),
    }
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/sessions",
    description = "Count sessions owned by this process.",
    operation_id = "list_sessions",
    responses((status = 200, description = "Session count", body = SessionsResponse, content_type = "application/json"))
))]
async fn handle_list_sessions(
    Extension(session_handle): Extension<SessionHandle>,
) -> Json<SessionsResponse> {
    Json(SessionsResponse {
        active_sessions: session_handle.session_count().await,
    })
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct SessionsResponse {
    active_sessions: usize,
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/backends/{name}/health/history",
    description = "Read cached transition history; an unknown backend has an empty history.",
    operation_id = "backend_health_history",
    params(("name" = String, Path, description = "Backend name")),
    responses((status = 200, description = "Health transitions", body = [HealthEvent], content_type = "application/json"),
        (status = 400, description = "Invalid path encoding", body = String, content_type = "text/plain"))
))]
async fn handle_backend_health_history(
    Extension(state): Extension<AdminState>,
    Path(name): Path<String>,
) -> Json<Vec<HealthEvent>> {
    let history = state.health_history.read().await;
    let filtered: Vec<HealthEvent> = history
        .iter()
        .filter(|e| {
            e.namespace == name
                || e.namespace == format!("{name}/")
                || e.namespace.trim_end_matches('/') == name
        })
        .cloned()
        .collect();
    Json(filtered)
}

#[cfg_attr(feature = "openapi", utoipa::path(
    put,
    path = "/admin/backends/{name}",
    description = "Replace a plain HTTP backend. The replacement is connected and initialized before it takes over, so a failure keeps the existing backend serving. While hot reload is active, backends declared in the watched config file are changed only through the file.",
    operation_id = "update_backend",
    params(("name" = String, Path, description = "Backend name")),
    request_body(content = UpdateBackendRequest, content_type = "application/json"),
    responses((status = 200, description = "Backend replaced", body = BackendOpResponse, content_type = "application/json"),
        (status = 400, description = "Invalid backend configuration or malformed JSON", content((BackendOpResponse = "application/json"), (String = "text/plain"))),
        (status = 404, description = "Backend not found", body = BackendOpResponse, content_type = "application/json"),
        (status = 409, description = "Restart required, or the backend is owned by the watched config file; active backend retained", body = BackendOpResponse, content_type = "application/json"),
        (status = 500, description = "Replacement failed to connect or initialize; existing backend retained", body = BackendOpResponse, content_type = "application/json"),
        (status = 413, description = "Body exceeds the configured HTTP body limit", body = String, content_type = "text/plain"),
        (status = 415, description = "Content-Type must be application/json", body = String, content_type = "text/plain"),
        (status = 422, description = "JSON does not match the request schema", body = String, content_type = "text/plain"))
))]
async fn handle_update_backend(
    Extension(proxy): Extension<McpProxy>,
    Path(name): Path<String>,
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
    Json(req): Json<UpdateBackendRequest>,
) -> (StatusCode, Json<BackendOpResponse>) {
    let backend = match policy.prepare_http_backend(&name, &req.url, req.bearer_token.as_deref()) {
        Ok(backend) => backend,
        Err(error) => {
            return (
                StatusCode::BAD_REQUEST,
                Json(BackendOpResponse {
                    ok: false,
                    message: error.to_string(),
                }),
            );
        }
    };
    if let Err(error) = policy.check_backend_change(&name) {
        return (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: error.to_string(),
            }),
        );
    }

    let _mutation = policy.lock_mutations().await;
    if let Err(error) = policy.check_management_owner(&name) {
        return (
            StatusCode::CONFLICT,
            Json(BackendOpResponse {
                ok: false,
                message: error.to_string(),
            }),
        );
    }
    if !proxy.backend_namespaces().contains(&name) {
        return (
            StatusCode::NOT_FOUND,
            Json(BackendOpResponse {
                ok: false,
                message: format!("Backend '{name}' not found"),
            }),
        );
    }

    // The replacement is initialized before it takes over; the existing
    // backend keeps serving until then and stays in place on failure.
    let mut transport = tower_mcp::client::HttpClientTransport::new(&req.url);
    if let Some(token) = &backend.bearer_token {
        transport = transport.bearer_token(token);
    }

    match proxy
        .replace_backend_with_layer(
            &name,
            policy.connections().wrap(transport),
            crate::diagnostics::DynamicAttempts::new(&name),
        )
        .await
    {
        Ok(()) => {
            policy.backend_active(&backend, crate::reload_policy::BackendSource::Admin);
            (
                StatusCode::OK,
                Json(BackendOpResponse {
                    ok: true,
                    message: format!("Backend '{name}' updated"),
                }),
            )
        }
        Err(_) => (
            StatusCode::INTERNAL_SERVER_ERROR,
            Json(BackendOpResponse {
                ok: false,
                message: "Failed to connect the replacement; the existing backend was kept. Check backend reachability and configuration".into(),
            }),
        ),
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct UpdateBackendRequest {
    /// New backend URL.
    url: String,
    /// Optional bearer token for the backend.
    bearer_token: Option<String>,
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/backends/{name}/health",
    description = "Read cached backend health; an unknown or not-yet-cached backend returns an empty 404.",
    operation_id = "single_backend_health",
    params(("name" = String, Path, description = "Backend name")),
    responses((status = 200, description = "Cached backend health", body = BackendStatus, content_type = "application/json"),
        (status = 404, description = "No cached backend health"),
        (status = 400, description = "Invalid path encoding", body = String, content_type = "text/plain"))
))]
async fn handle_single_backend_health(
    Extension(state): Extension<AdminState>,
    Path(name): Path<String>,
) -> Result<Json<BackendStatus>, StatusCode> {
    let backends = state.health.read().await;
    // Match by namespace (with or without trailing separator)
    backends
        .iter()
        .find(|b| {
            b.namespace == name
                || b.namespace == format!("{name}/")
                || b.namespace.trim_end_matches('/') == name
        })
        .cloned()
        .map(Json)
        .ok_or(StatusCode::NOT_FOUND)
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/stats",
    description = "Read local aggregate health and session counts.",
    operation_id = "aggregate_stats",
    responses((status = 200, description = "Aggregate counts", body = AggregateStats, content_type = "application/json"))
))]
async fn handle_aggregate_stats(
    Extension(state): Extension<AdminState>,
    Extension(session_handle): Extension<SessionHandle>,
) -> Json<AggregateStats> {
    let backends = state.health.read().await;
    let total = backends.len();
    let healthy = backends.iter().filter(|b| b.healthy).count();
    let active_sessions = session_handle.session_count().await;
    Json(AggregateStats {
        total_backends: total,
        healthy_backends: healthy,
        unhealthy_backends: total - healthy,
        active_sessions,
    })
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct AggregateStats {
    total_backends: usize,
    healthy_backends: usize,
    unhealthy_backends: usize,
    active_sessions: usize,
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/sessions/detail",
    description = "List local session IDs and elapsed uptime/idle seconds.",
    operation_id = "list_sessions_detail",
    responses((status = 200, description = "Local sessions", body = [SessionInfoResponse], content_type = "application/json"))
))]
async fn handle_list_sessions_detail(
    Extension(session_handle): Extension<SessionHandle>,
) -> Json<Vec<SessionInfoResponse>> {
    let sessions = session_handle.list_sessions().await;
    Json(
        sessions
            .into_iter()
            .map(|s| SessionInfoResponse {
                id: s.id,
                uptime_seconds: s.created_at.as_secs(),
                idle_seconds: s.last_activity.as_secs(),
            })
            .collect(),
    )
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct SessionInfoResponse {
    id: String,
    uptime_seconds: u64,
    idle_seconds: u64,
}

#[cfg_attr(feature = "openapi", utoipa::path(
    delete,
    path = "/admin/sessions/{id}",
    description = "Terminate a session owned by this process.",
    operation_id = "terminate_session",
    params(("id" = String, Path, description = "Local session ID")),
    responses((status = 200, description = "Session terminated", body = BackendOpResponse, content_type = "application/json"),
        (status = 404, description = "Session not found", body = BackendOpResponse, content_type = "application/json"),
        (status = 400, description = "Invalid path encoding", body = String, content_type = "text/plain"))
))]
async fn handle_terminate_session(
    Extension(session_handle): Extension<SessionHandle>,
    Path(id): Path<String>,
) -> (StatusCode, Json<BackendOpResponse>) {
    if session_handle.terminate_session(&id).await {
        (
            StatusCode::OK,
            Json(BackendOpResponse {
                ok: true,
                message: format!("Session '{id}' terminated"),
            }),
        )
    } else {
        (
            StatusCode::NOT_FOUND,
            Json(BackendOpResponse {
                ok: false,
                message: format!("Session '{id}' not found"),
            }),
        )
    }
}

#[cfg_attr(feature = "openapi", utoipa::path(
    put,
    path = "/admin/config",
    description = "Validate and save desired config. HTTP 200 means saved, not applied. Parsing follows the configured file extension (TOML, or YAML with the yaml feature); consult config/status for asynchronous reload or restart requirements.",
    operation_id = "update_config",
    request_body(content = String, content_type = "text/plain", description = "Raw configuration text; content type does not select the parser"),
    responses((status = 200, description = "Saved; applied is false and restart_required may be true", body = ConfigChangeResponse, content_type = "application/json"),
        (status = 400, description = "Invalid config, invalid UTF-8 or missing config path", content((ConfigChangeResponse = "application/json"), (String = "text/plain"))),
        (status = 409, description = "Restart required; file and active configuration retained", body = ConfigChangeResponse, content_type = "application/json"),
        (status = 500, description = "Config file write failed", body = ConfigChangeResponse, content_type = "application/json"),
        (status = 413, description = "Body exceeds the configured HTTP body limit", body = String, content_type = "text/plain"))
))]
async fn handle_update_config(
    Extension(config_path): Extension<Option<std::path::PathBuf>>,
    Extension(policy): Extension<crate::reload_policy::ReloadPolicy>,
    body: String,
) -> (StatusCode, Json<ConfigChangeResponse>) {
    // Detect format from config file extension (or try TOML then YAML)
    let is_yaml = config_path
        .as_ref()
        .and_then(|p| p.extension())
        .is_some_and(|ext| ext == "yaml" || ext == "yml");

    let config = if is_yaml {
        #[cfg(feature = "yaml")]
        {
            crate::config::ProxyConfig::parse_yaml(&body)
        }
        #[cfg(not(feature = "yaml"))]
        {
            Err(anyhow::anyhow!("YAML support requires the 'yaml' feature"))
        }
    } else {
        crate::config::ProxyConfig::parse(&body)
    };

    let config = match config.and_then(resolve_config) {
        Ok(config) => config,
        Err(error) => {
            return config_response(
                StatusCode::BAD_REQUEST,
                false,
                format!("Invalid config: {error}"),
                false,
                &body,
            );
        }
    };
    if let Err(error) = policy.check(&config) {
        let reasons = crate::reload_policy::restart_reasons(&error);
        policy.record_attempt(Some(crate::reload_policy::digest(body.as_bytes())));
        policy.record_rejected(reasons.clone());
        policy.record("restart_required", false, true);
        let response = config_response(StatusCode::CONFLICT, false, error.to_string(), true, &body);
        return with_changes(response, &policy, &config, reasons);
    }
    let Some(path) = config_path else {
        return config_response(
            StatusCode::BAD_REQUEST,
            false,
            "No config file path available",
            false,
            &body,
        );
    };
    let changes = policy.changes(&config);
    if std::fs::write(&path, &body).is_err() {
        return config_response(
            StatusCode::INTERNAL_SERVER_ERROR,
            false,
            "Failed to write config file",
            false,
            &body,
        );
    }
    let active = policy.status().watcher_active;
    policy.record(
        if active {
            "pending"
        } else {
            "restart_required"
        },
        false,
        !active,
    );
    let mut response = config_response(
        StatusCode::OK,
        true,
        if active {
            "Config saved; asynchronous reload pending. Consult /admin/config/status for the last attempt"
        } else {
            "Config saved; restart required because no watcher is active"
        },
        !active,
        &body,
    );
    response.1.changes = Some(changes);
    response
}

#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/circuit-breakers",
    description = "List configured response-aware circuit-breaker states.",
    operation_id = "circuit_breakers",
    responses((status = 200, description = "Circuit-breaker states", body = [CircuitBreakerStatus], content_type = "application/json"))
))]
async fn handle_circuit_breakers(
    Extension(handles): Extension<Arc<std::collections::HashMap<String, crate::proxy::CbHandle>>>,
) -> Json<Vec<CircuitBreakerStatus>> {
    let mut statuses = Vec::new();
    for (name, handle) in handles.iter() {
        statuses.push(CircuitBreakerStatus {
            backend: name.clone(),
            state: format!("{:?}", handle.state()),
            health: handle.health_status().to_string(),
        });
    }
    statuses.sort_by(|a, b| a.backend.cmp(&b.backend));
    Json(statuses)
}

#[derive(Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
struct CircuitBreakerStatus {
    backend: String,
    state: String,
    health: String,
}

// This registry drives both Axum registration and the generated path list.
// Handler path annotations are checked against this inventory in tests.
macro_rules! admin_routes {
    ($($path:literal => { $first:ident: $handler:ident $(, $method:ident: $other:ident)* }),+ $(,)?) => {
        fn register_admin_routes() -> Router {
            let router = Router::new();
            $(let router = router.route($path, axum::routing::$first($handler)$(.$method($other))*);)+
            router
        }
        #[cfg(all(test, feature = "openapi"))]
        fn admin_operations() -> Vec<(String, &'static str)> {
            vec![$((format!("/admin{}", $path), stringify!($first)),
                   $((format!("/admin{}", $path), stringify!($method)),)*)+
                 ("/admin/openapi.json".into(), "get")]
        }
        #[cfg(feature = "openapi")]
        #[derive(utoipa::OpenApi)]
        #[openapi(
            info(title = "mcp-proxy Admin API", description = "Dedicated-token management API. Version follows the mcp-proxy package; not proxy.version. Axum supplies HEAD for GET routes. Metrics is always registered (empty when disabled). No management token means all admin access is denied."),
            paths($($handler, $($other,)*)+ handle_openapi),
            components(schemas(AdminAuthFailure, AdminAuthError))
        )]
        struct ApiDoc;
    };
}
admin_routes! {
    "/backends" => { get: handle_backends },
    "/health" => { get: handle_health },
    "/cache/stats" => { get: handle_cache_stats },
    "/cache/clear" => { post: handle_cache_clear },
    "/metrics" => { get: handle_metrics },
    "/sessions" => { get: handle_list_sessions },
    "/sessions/detail" => { get: handle_list_sessions_detail },
    "/sessions/{id}" => { delete: handle_terminate_session },
    "/stats" => { get: handle_aggregate_stats },
    "/circuit-breakers" => { get: handle_circuit_breakers },
    "/config" => { get: handle_get_config, put: handle_update_config },
    "/config/validate" => { post: handle_validate_config },
    "/config/status" => { get: handle_config_status },
    "/config/effective" => { get: handle_effective_config },
    "/backends/{name}/health" => { get: handle_single_backend_health },
    "/backends/{name}/health/history" => { get: handle_backend_health_history },
    "/backends/add" => { post: handle_add_backend },
    "/backends/{name}" => { delete: handle_remove_backend, put: handle_update_backend },
}

#[cfg(feature = "openapi")]
#[derive(Serialize, utoipa::ToSchema)]
struct AdminAuthFailure {
    jsonrpc: String,
    error: AdminAuthError,
    id: (),
}
#[cfg(feature = "openapi")]
#[derive(Serialize, utoipa::ToSchema)]
struct AdminAuthError {
    code: i32,
    message: String,
}

#[cfg(feature = "openapi")]
fn openapi_document() -> serde_json::Value {
    let mut doc = serde_json::to_value(<ApiDoc as utoipa::OpenApi>::openapi())
        .expect("generated OpenAPI is serializable");
    doc["info"]["version"] = serde_json::json!(env!("CARGO_PKG_VERSION"));
    // The auth layer rejects before decoding a request and always emits id:null.
    // Deriving a unit field yields only default:null, so state its type explicitly.
    doc["components"]["schemas"]["AdminAuthFailure"]["properties"]["id"] =
        serde_json::json!({"type":"null"});
    doc["components"]["securitySchemes"] = serde_json::json!({
        "adminBearer": {"type":"http", "scheme":"bearer",
            "description":"The dedicated security.admin_token, never an ordinary/scoped proxy credential. No configured token means management is disabled."}
    });
    doc["security"] = serde_json::json!([{"adminBearer":[]}]);
    // Common middleware responses apply to every explicit operation, including
    // this document itself. A stopped configured Proxy rejects requests before auth.
    for item in doc["paths"]
        .as_object_mut()
        .expect("generated paths")
        .values_mut()
    {
        for (method, operation) in item
            .as_object_mut()
            .expect("generated path item")
            .iter_mut()
        {
            if !matches!(
                method.as_str(),
                "get" | "post" | "put" | "delete" | "patch" | "head" | "options" | "trace"
            ) {
                continue;
            }
            operation["responses"]["401"] = serde_json::json!({
                "description":"Missing or invalid dedicated management credential; also returned when management is disabled.",
                "content":{"application/json":{"schema":{"$ref":"#/components/schemas/AdminAuthFailure"}}}
            });
            operation["responses"]["503"] = serde_json::json!({"description":"Configured proxy is shutting down; empty response body."});
        }
    }
    doc
}

#[cfg(feature = "openapi")]
#[cfg_attr(feature = "openapi", utoipa::path(
    get,
    path = "/admin/openapi.json",
    description = "Read the OpenAPI document for this build; requires the openapi feature and dedicated management credential.",
    operation_id = "openapi",
    responses((status = 200, description = "OpenAPI document", body = Object, content_type = "application/json"))
))]
async fn handle_openapi() -> impl IntoResponse {
    axum::Json(openapi_document())
}

/// Build the admin API router.
///
/// `cb_handles` must use [`crate::outcome::McpFailureClassifier`] so the status
/// endpoint observes the same response-aware breakers as configured backends.
/// Callers migrating from default classifier handles should build them with
/// `.failure_classifier_type(crate::outcome::McpFailureClassifier)`.
#[allow(clippy::too_many_arguments)]
pub fn admin_router(
    state: AdminState,
    metrics_handle: MetricsHandle,
    session_handle: SessionHandle,
    cache_handle: Option<crate::cache::CacheHandle>,
    proxy: McpProxy,
    config: &crate::config::ProxyConfig,
    config_path: Option<std::path::PathBuf>,
    cb_handles: std::collections::HashMap<String, crate::proxy::CbHandle>,
) -> Router {
    admin_router_with_policy(
        state,
        metrics_handle,
        session_handle,
        cache_handle,
        proxy,
        config,
        config_path,
        cb_handles,
        crate::reload_policy::ReloadPolicy::new(config),
        #[cfg(feature = "metrics")]
        None,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn admin_router_with_policy(
    state: AdminState,
    metrics_handle: MetricsHandle,
    session_handle: SessionHandle,
    cache_handle: Option<crate::cache::CacheHandle>,
    proxy: McpProxy,
    config: &crate::config::ProxyConfig,
    config_path: Option<std::path::PathBuf>,
    cb_handles: std::collections::HashMap<String, crate::proxy::CbHandle>,
    reload_policy: crate::reload_policy::ReloadPolicy,
    #[cfg(feature = "metrics")] metrics_recorder: Option<crate::metrics::MetricsRecorder>,
) -> Router {
    let config_toml = std::sync::Arc::new(crate::config_view::redacted_config_toml(config));

    let router = register_admin_routes()
        .layer(Extension(state))
        .layer(Extension(session_handle))
        .layer(Extension(cache_handle))
        .layer(Extension(proxy))
        .layer(Extension(config_toml))
        .layer(Extension(config_path))
        .layer(Extension(Arc::new(cb_handles)))
        .layer(Extension(reload_policy));

    #[cfg(feature = "metrics")]
    let router = router
        .layer(Extension(metrics_handle))
        .layer(Extension(metrics_recorder));
    #[cfg(not(feature = "metrics"))]
    let _ = metrics_handle;

    #[cfg(feature = "openapi")]
    let router = router.route("/openapi.json", get(handle_openapi));

    // An empty validator denies every request when management is disabled.
    let tokens = crate::management::admin_token(config).map(str::to_owned);
    router.layer(tower_mcp::auth::AuthLayer::new(
        tower_mcp::auth::StaticBearerValidator::new(tokens),
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::Request;
    use tower::ServiceExt;

    #[cfg(feature = "openapi")]
    #[test]
    fn openapi_matches_registered_operations_and_resolves_every_schema_reference() {
        use std::collections::BTreeSet;
        let doc = openapi_document();
        let _: utoipa::openapi::OpenApi = serde_json::from_value(doc.clone()).unwrap();
        assert_eq!(doc["info"]["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(doc["security"], serde_json::json!([{"adminBearer":[]}]));
        assert_eq!(
            doc["components"]["securitySchemes"]["adminBearer"]["scheme"],
            "bearer"
        );
        let mut actual = BTreeSet::new();
        let mut ids = BTreeSet::new();
        for (path, item) in doc["paths"].as_object().unwrap() {
            for (method, operation) in item.as_object().unwrap() {
                actual.insert((path.clone(), method.as_str()));
                assert!(ids.insert(operation["operationId"].as_str().unwrap()));
                assert!(operation["responses"].get("401").is_some());
                assert!(operation["responses"].get("503").is_some());
                assert!(
                    operation.get("security").is_none(),
                    "must inherit dedicated bearer security"
                );
            }
        }
        assert_eq!(actual, admin_operations().into_iter().collect());
        assert_eq!(actual.len(), 21);
        fn references(value: &serde_json::Value, root: &serde_json::Value) {
            match value {
                serde_json::Value::Object(map) => {
                    for (key, value) in map {
                        if key == "$ref" {
                            let pointer = value.as_str().unwrap().strip_prefix('#').unwrap();
                            assert!(
                                root.pointer(pointer).is_some(),
                                "unresolved reference {pointer}"
                            );
                        } else {
                            references(value, root);
                        }
                    }
                }
                serde_json::Value::Array(array) => {
                    for value in array {
                        references(value, root);
                    }
                }
                _ => {}
            }
        }
        references(&doc, &doc);
    }

    fn make_state(statuses: Vec<BackendStatus>) -> AdminState {
        test_admin_state("test-gw", "1.0.0", statuses.len(), statuses)
    }

    fn healthy_backend(name: &str) -> BackendStatus {
        BackendStatus {
            namespace: name.to_string(),
            healthy: true,
            last_checked_at: Some(Utc::now()),
            consecutive_failures: 0,
            error: None,
            transport: Some("http".to_string()),
            age_seconds: None,
        }
    }

    fn unhealthy_backend(name: &str) -> BackendStatus {
        BackendStatus {
            namespace: name.to_string(),
            healthy: false,
            last_checked_at: Some(Utc::now()),
            consecutive_failures: 3,
            error: Some("ping failed".to_string()),
            transport: Some("stdio".to_string()),
            age_seconds: None,
        }
    }

    async fn make_test_proxy() -> McpProxy {
        use tower_mcp::client::ChannelTransport;
        use tower_mcp::{CallToolResult, McpRouter, ToolBuilder};

        let router = McpRouter::new().server_info("test", "1.0.0").tool(
            ToolBuilder::new("ping")
                .description("Ping")
                .handler(|_: tower_mcp::NoParams| async move { Ok(CallToolResult::text("pong")) })
                .build(),
        );

        McpProxy::builder("test-proxy", "1.0.0")
            .backend("test", ChannelTransport::new(router))
            .await
            .build_strict()
            .await
            .unwrap()
    }

    fn make_test_config() -> crate::config::ProxyConfig {
        crate::config::ProxyConfig::parse(
            r#"
            [proxy]
            name = "test"
            [proxy.listen]
            [security]
            admin_token = "test-admin-token"

            [[backends]]
            name = "echo"
            transport = "stdio"
            command = "echo"
            "#,
        )
        .unwrap()
    }

    fn make_session_handle() -> SessionHandle {
        // Create a session handle via HttpTransport (the only public way)
        let svc = tower::util::BoxCloneService::new(tower::service_fn(
            |_req: tower_mcp::RouterRequest| async {
                Ok::<_, std::convert::Infallible>(tower_mcp::RouterResponse {
                    id: tower_mcp::protocol::RequestId::Number(1),
                    inner: Ok(tower_mcp::protocol::McpResponse::Pong(Default::default())),
                })
            },
        ));
        let (_, handle) =
            tower_mcp::transport::http::HttpTransport::from_service(svc).into_router_with_handle();
        handle
    }

    async fn get_json(router: &Router, path: &str) -> serde_json::Value {
        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .uri(path)
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        serde_json::from_slice(&body).unwrap()
    }

    #[tokio::test]
    async fn test_admin_state_accessors() {
        let state = make_state(vec![healthy_backend("db/")]);
        assert_eq!(state.proxy_name(), "test-gw");
        assert_eq!(state.proxy_version(), "1.0.0");
        assert_eq!(state.backend_count(), 1);

        let health = state.health().await;
        assert_eq!(health.len(), 1);
        assert!(health[0].healthy);
    }

    #[tokio::test]
    async fn test_health_endpoint_all_healthy() {
        let state = make_state(vec![healthy_backend("db/"), healthy_backend("api/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/health").await;
        assert_eq!(json["status"], "healthy");
        assert!(json["unhealthy_backends"].as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_health_endpoint_degraded() {
        let state = make_state(vec![healthy_backend("db/"), unhealthy_backend("flaky/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/health").await;
        assert_eq!(json["status"], "degraded");
        let unhealthy = json["unhealthy_backends"].as_array().unwrap();
        assert_eq!(unhealthy.len(), 1);
        assert_eq!(unhealthy[0], "flaky/");
    }

    #[tokio::test]
    async fn test_backends_endpoint() {
        let state = make_state(vec![healthy_backend("db/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/backends").await;
        assert_eq!(json["proxy"]["name"], "test-gw");
        assert_eq!(json["proxy"]["version"], "1.0.0");
        assert_eq!(json["proxy"]["backend_count"], 1);
        assert_eq!(json["backends"].as_array().unwrap().len(), 1);
        assert_eq!(json["backends"][0]["namespace"], "db/");
        assert!(json["backends"][0]["healthy"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_cache_stats_no_cache() {
        let state = make_state(vec![]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/cache/stats").await;
        assert!(json.as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_cache_clear_no_cache() {
        let state = make_state(vec![]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .method("POST")
                    .uri("/cache/clear")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert_eq!(body.as_ref(), b"no caches configured");
    }

    #[tokio::test]
    async fn test_metrics_endpoint_no_recorder() {
        let state = make_state(vec![]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .uri("/metrics")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();

        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        assert!(body.is_empty());
    }

    #[tokio::test]
    async fn test_single_backend_health() {
        let state = make_state(vec![healthy_backend("db/"), unhealthy_backend("flaky/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/backends/db/health").await;
        assert_eq!(json["namespace"], "db/");
        assert!(json["healthy"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_single_backend_health_not_found() {
        let state = make_state(vec![healthy_backend("db/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .uri("/backends/nonexistent/health")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }

    #[tokio::test]
    async fn test_aggregate_stats() {
        let state = make_state(vec![healthy_backend("db/"), unhealthy_backend("flaky/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/stats").await;
        assert_eq!(json["total_backends"], 2);
        assert_eq!(json["healthy_backends"], 1);
        assert_eq!(json["unhealthy_backends"], 1);
    }

    #[tokio::test]
    async fn test_health_history_empty() {
        let state = make_state(vec![healthy_backend("db/")]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/backends/db/health/history").await;
        assert!(json.as_array().unwrap().is_empty());
    }

    #[tokio::test]
    async fn test_health_history_with_events() {
        let state = make_state(vec![healthy_backend("db/")]);
        // Manually insert history events
        {
            let mut history = state.health_history.write().await;
            history.push(HealthEvent {
                namespace: "db/".to_string(),
                healthy: true,
                timestamp: Utc::now(),
            });
            history.push(HealthEvent {
                namespace: "db/".to_string(),
                healthy: false,
                timestamp: Utc::now(),
            });
            history.push(HealthEvent {
                namespace: "other/".to_string(),
                healthy: false,
                timestamp: Utc::now(),
            });
        }

        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        // Should only return events for "db"
        let json = get_json(&router, "/backends/db/health/history").await;
        let events = json.as_array().unwrap();
        assert_eq!(events.len(), 2);
        assert!(events[0]["healthy"].as_bool().unwrap());
        assert!(!events[1]["healthy"].as_bool().unwrap());
    }

    #[tokio::test]
    async fn test_sessions_endpoint() {
        let state = make_state(vec![]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/sessions").await;
        assert_eq!(json["active_sessions"], 0);
    }

    #[tokio::test]
    async fn test_sessions_detail_empty() {
        let state = make_state(vec![]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let json = get_json(&router, "/sessions/detail").await;
        let sessions = json.as_array().unwrap();
        assert!(sessions.is_empty());
    }

    #[tokio::test]
    async fn test_terminate_session_not_found() {
        let state = make_state(vec![]);
        let session_handle = make_session_handle();
        let router = admin_router(
            state,
            None,
            session_handle,
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        let resp = router
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .method("DELETE")
                    .uri("/sessions/nonexistent-id")
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);

        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(!json["ok"].as_bool().unwrap());
        assert!(json["message"].as_str().unwrap().contains("not found"));
    }

    #[tokio::test]
    async fn test_sessions_detail_with_active_session() {
        // Create an HTTP transport and send an initialize request to establish a session
        let svc = tower::util::BoxCloneService::new(tower::service_fn(
            |_req: tower_mcp::RouterRequest| async {
                Ok::<_, std::convert::Infallible>(tower_mcp::RouterResponse {
                    id: tower_mcp::protocol::RequestId::Number(1),
                    inner: Ok(tower_mcp::protocol::McpResponse::Initialize(
                        tower_mcp::protocol::InitializeResult {
                            protocol_version: "2025-03-26".to_string(),
                            server_info: tower_mcp::protocol::Implementation {
                                name: "test".to_string(),
                                version: "1.0.0".to_string(),
                                ..Default::default()
                            },
                            capabilities: Default::default(),
                            instructions: None,
                            meta: None,
                        },
                    )),
                })
            },
        ));

        let (http_router, session_handle) =
            tower_mcp::transport::http::HttpTransport::from_service(svc).into_router_with_handle();

        // Send an initialize request to create a session
        let init_body = serde_json::json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "clientInfo": { "name": "test", "version": "1.0.0" },
                "capabilities": {}
            }
        });

        let resp = http_router
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .method("POST")
                    .uri("/")
                    .header("Content-Type", "application/json")
                    .body(Body::from(serde_json::to_string(&init_body).unwrap()))
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), 200);

        // Extract session ID from response header
        let session_id = resp
            .headers()
            .get("mcp-session-id")
            .expect("initialize response should include mcp-session-id header")
            .to_str()
            .unwrap()
            .to_string();

        // Verify sessions are visible via admin endpoint
        let state = make_state(vec![]);
        let admin = admin_router(
            state,
            None,
            session_handle.clone(),
            None,
            make_test_proxy().await,
            &make_test_config(),
            None,
            std::collections::HashMap::new(),
        );

        // Check session count
        let json = get_json(&admin, "/sessions").await;
        assert_eq!(json["active_sessions"], 1);

        // Check session detail
        let json = get_json(&admin, "/sessions/detail").await;
        let sessions = json.as_array().unwrap();
        assert_eq!(sessions.len(), 1);
        assert!(!sessions[0]["id"].as_str().unwrap().is_empty());
        assert!(sessions[0]["uptime_seconds"].is_number());
        assert!(sessions[0]["idle_seconds"].is_number());

        // Terminate the session
        let resp = admin
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .method("DELETE")
                    .uri(format!("/sessions/{}", session_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);

        let body = axum::body::to_bytes(resp.into_body(), usize::MAX)
            .await
            .unwrap();
        let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
        assert!(json["ok"].as_bool().unwrap());

        // Verify session is gone
        let json = get_json(&admin, "/sessions").await;
        assert_eq!(json["active_sessions"], 0);

        // Terminating again returns not found
        let resp = admin
            .clone()
            .oneshot(
                Request::builder()
                    .header("authorization", "Bearer test-admin-token")
                    .method("DELETE")
                    .uri(format!("/sessions/{}", session_id))
                    .body(Body::empty())
                    .unwrap(),
            )
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    }
    #[tokio::test]
    async fn cancelling_or_dropping_health_owner_joins_even_a_pending_ping() {
        use tower_mcp::{McpRouter, RouterRequest};
        for explicit in [false, true, false, true] {
            let started = Arc::new(tokio::sync::Notify::new());
            let ready = started.clone();
            let release = Arc::new(tokio::sync::Notify::new());
            let released = release.clone();
            let service = tower::service_fn(move |request: RouterRequest| {
                let ready = ready.clone();
                let released = released.clone();
                async move {
                    if matches!(&request.inner, tower_mcp::McpRequest::Ping) {
                        ready.notify_one();
                        released.notified().await;
                    }
                    McpRouter::new().oneshot(request).await
                }
            });
            let proxy = McpProxy::builder("health-owner", "1")
                .backend(
                    "fixture",
                    tower_mcp::client::ChannelTransport::layer(
                        McpRouter::new(),
                        tower::layer::layer_fn(move |_: McpRouter| service.clone()),
                    ),
                )
                .await
                .build_strict()
                .await
                .unwrap();
            let (state, mut checker) =
                spawn_health_checker(proxy, "health-owner".into(), "1".into(), 1, HashMap::new());
            tokio::time::timeout(Duration::from_secs(1), started.notified())
                .await
                .unwrap();
            if explicit {
                tokio::time::timeout(Duration::from_secs(1), checker.shutdown())
                    .await
                    .unwrap()
                    .unwrap();
            } else {
                let thread = checker.thread.take().unwrap();
                drop(checker);
                tokio::time::timeout(
                    Duration::from_secs(1),
                    tokio::task::spawn_blocking(move || thread.join()),
                )
                .await
                .unwrap()
                .unwrap()
                .unwrap();
            }
            release.notify_one();
            assert!(
                state.health().await.is_empty(),
                "cancelled ping wrote a completed health result"
            );
        }
    }
}
