//! Core proxy construction and serving.

use std::collections::HashMap;
use std::convert::Infallible;
use std::time::Duration;

use anyhow::{Context, Result};
use axum::Router;
use tokio::process::Command;
use tower::timeout::TimeoutLayer;
use tower::util::BoxCloneService;
use tower::{Layer, ServiceExt};
use tower_mcp::SessionHandle;
use tower_mcp::auth::{AuthLayer, StaticBearerValidator};
use tower_mcp::client::{HttpClientConfig, HttpClientTransport, StdioClientTransport};
use tower_mcp::proxy::McpProxy;
use tower_mcp::{RouterRequest, RouterResponse};
use tower_resilience::retry::RetryLayer;

use crate::admin::BackendMeta;
use crate::alias;
use crate::cache;
use crate::coalesce;
use crate::config::{AuthConfig, BackendConfig, ProxyConfig, TransportType};
use crate::filter::CapabilityFilterService;
#[cfg(feature = "oauth")]
use crate::rbac::{RbacConfig, RbacService};
use crate::validation::{ValidationConfig, ValidationService};

/// A fully constructed MCP proxy ready to serve or embed.
pub struct Proxy {
    router: Router,
    session_handle: SessionHandle,
    inner: McpProxy,
    config: ProxyConfig,
    runtime: std::sync::Arc<crate::lifecycle::Runtime>,
    reload_policy: crate::reload_policy::ReloadPolicy,
    #[cfg(feature = "discovery")]
    discovery_catalog: Option<crate::discovery::DiscoveryCatalog>,
}

impl Proxy {
    /// Build a proxy from a [`ProxyConfig`].
    ///
    /// Runs [`ProxyConfig::prepare`] before any backend or runtime side effects,
    /// including for directly deserialized or subsequently mutated configs.
    /// Connects to all backends, builds the middleware stack, and prepares
    /// the axum router. Call [`serve()`](Self::serve) to run standalone or
    /// [`into_router()`](Self::into_router) to embed in an existing app.
    pub async fn from_config(config: ProxyConfig) -> Result<Self> {
        Self::from_config_inner(
            config,
            #[cfg(feature = "metrics")]
            None,
        )
        .await
    }

    /// Construct with a shared/custom Prometheus owner, without global state.
    ///
    /// Requires `observability.metrics.enabled = true`. Clone one recorder to
    /// aggregate multiple proxies, or supply distinct owners for isolation.
    /// Library callers independently own their tracing subscriber/provider.
    #[cfg(feature = "metrics")]
    pub async fn from_config_with_metrics(
        config: ProxyConfig,
        metrics: crate::metrics::MetricsRecorder,
    ) -> Result<Self> {
        Self::from_config_inner(config, Some(metrics)).await
    }

    async fn from_config_inner(
        mut config: ProxyConfig,
        #[cfg(feature = "metrics")] metrics: Option<crate::metrics::MetricsRecorder>,
    ) -> Result<Self> {
        config.prepare()?;
        #[cfg(feature = "metrics")]
        let metrics = if config.observability.metrics.enabled {
            Some(metrics.unwrap_or_default())
        } else {
            anyhow::ensure!(
                metrics.is_none(),
                "injected metrics require observability.metrics.enabled = true"
            );
            None
        };
        let reload_policy = crate::reload_policy::ReloadPolicy::new(&config);
        let runtime = crate::lifecycle::Runtime::new(reload_policy.connections().clone());
        let result = Self::construct(
            config,
            reload_policy,
            runtime.clone(),
            #[cfg(feature = "metrics")]
            metrics,
        )
        .await;
        if result.is_err() && runtime.shutdown().await.is_err() {
            tracing::error!("Proxy cleanup after construction failure failed");
        }
        result
    }

    async fn construct(
        config: ProxyConfig,
        reload_policy: crate::reload_policy::ReloadPolicy,
        runtime: std::sync::Arc<crate::lifecycle::Runtime>,
        #[cfg(feature = "metrics")] metrics: Option<crate::metrics::MetricsRecorder>,
    ) -> Result<Self> {
        // Discovery keeps a catalog of the public tool list, refreshed from the
        // proxy's list-changed notifications (search mode implies discovery).
        #[cfg(feature = "discovery")]
        let discovery_catalog = (config.proxy.tool_discovery
            || config.proxy.tool_exposure == crate::config::ToolExposure::Search)
            .then(|| crate::discovery::DiscoveryCatalog::new(&config.proxy.separator));
        #[cfg(feature = "discovery")]
        let (notifications, notification_rx) = match discovery_catalog {
            Some(_) => {
                let (tx, rx) = tokio::sync::mpsc::channel(256);
                (Some(tx), Some(rx))
            }
            None => (None, None),
        };
        #[cfg(not(feature = "discovery"))]
        let notifications = None;
        let (mcp_proxy, cb_handles) =
            build_mcp_proxy(&config, &runtime.connections, notifications).await?;
        *runtime.proxy.lock().expect("backend owner") = Some(mcp_proxy.clone());
        let proxy_for_admin = mcp_proxy.clone();
        let proxy_for_caller = mcp_proxy.clone();
        let proxy_for_management = mcp_proxy.clone();

        #[cfg(feature = "metrics")]
        let metrics_handle = metrics
            .as_ref()
            .map(crate::metrics::MetricsRecorder::handle);
        #[cfg(not(feature = "metrics"))]
        let metrics_handle = None;

        let (service, cache_handle) = build_middleware_stack(
            &config,
            mcp_proxy,
            #[cfg(feature = "discovery")]
            discovery_catalog.as_ref(),
        )?;
        #[cfg(feature = "metrics")]
        let call_metrics = metrics.clone();
        #[cfg(feature = "metrics")]
        let admin_metrics = metrics.clone();
        #[cfg(feature = "metrics")]
        let service = if let Some(metrics) = metrics {
            BoxCloneService::new(crate::metrics::MetricsService::with_recorder(
                service, metrics, &config,
            ))
        } else {
            service
        };
        let service = if config.observability.tracing.enabled {
            BoxCloneService::new(crate::telemetry::RequestSpans::new(service, &config))
        } else {
            service
        };

        // Outermost: every call gets a diagnostics record.
        let service = BoxCloneService::new(crate::diagnostics::CallRecordService::new(
            service,
            #[cfg(feature = "metrics")]
            call_metrics,
        ));

        let (router, session_handle) =
            tower_mcp::transport::http::HttpTransport::from_service(service)
                .bridge_extension::<crate::management::Identity>()
                .bridge_extension::<crate::diagnostics::SessionFingerprint>()
                .session_principal_resolver(crate::management::session_principal)
                .into_router_with_handle();
        let router = crate::diagnostics::session_fingerprints(router);

        // Inbound authentication (axum-level middleware)
        let transport = router.clone();
        let router = apply_auth(&config, router).await?;
        let router = crate::management::authenticate(&config, transport, router);

        // Collect backend metadata for the health checker
        let backend_meta: std::collections::HashMap<String, BackendMeta> = config
            .backends
            .iter()
            .map(|b| {
                (
                    b.name.clone(),
                    BackendMeta {
                        transport: format!("{:?}", b.transport).to_lowercase(),
                    },
                )
            })
            .collect();

        // Admin API
        *runtime.sessions.lock().expect("session owner") = Some(session_handle.clone());
        let (admin_state, health_checker) = crate::admin::spawn_health_checker(
            proxy_for_admin,
            config.proxy.name.clone(),
            config.proxy.version.clone(),
            config.backends.len(),
            backend_meta,
        );
        *runtime.health.lock().expect("health checker owner") = Some(health_checker);
        let router = router.nest(
            "/admin",
            crate::admin::admin_router_with_policy(
                admin_state.clone(),
                metrics_handle,
                session_handle.clone(),
                cache_handle,
                proxy_for_management,
                &config,
                config.source_path.clone(),
                cb_handles,
                reload_policy.clone(),
                #[cfg(feature = "metrics")]
                admin_metrics,
            ),
        );
        if crate::management::admin_token(&config).is_some() {
            tracing::info!("HTTP/MCP management enabled with a dedicated credential");
        } else {
            tracing::info!("Management disabled: configure security.admin_token to enable it");
        }

        // These process probes expose no backend/configuration information and
        // are added after authentication layers so orchestrators need no token.
        // Readiness means construction completed, not that every backend is up.
        let router = router
            .route("/livez", axum::routing::get(|| async { "ok" }))
            .route("/readyz", axum::routing::get(|| async { "ok" }));

        let router = if config.observability.tracing.enabled {
            crate::telemetry::http_spans(router)
        } else {
            router
        };

        // Index the public catalog, then follow tool-list changes.
        #[cfg(feature = "discovery")]
        let discovery_tools = match (&discovery_catalog, notification_rx) {
            (Some(catalog), Some(rx)) => {
                catalog.refresh().await;
                catalog.listen(rx);
                Some(catalog.tools())
            }
            _ => None,
        };
        #[cfg(not(feature = "discovery"))]
        let discovery_tools: Option<Vec<tower_mcp::Tool>> = None;

        // MCP admin tools (proxy/ namespace)
        if let Err(e) = crate::admin_tools::register_admin_tools_with_policy(
            &proxy_for_caller,
            admin_state,
            session_handle.clone(),
            &config,
            discovery_tools,
            reload_policy.clone(),
        )
        .await
        {
            tracing::warn!("Failed to register admin tools: {e}");
        } else {
            tracing::info!("MCP admin tools registered under proxy/ namespace");
        }

        Ok(Self {
            router,
            session_handle,
            inner: proxy_for_caller,
            config,
            runtime,
            reload_policy,
            #[cfg(feature = "discovery")]
            discovery_catalog,
        })
    }

    /// Get a reference to the session handle for monitoring active sessions.
    pub fn session_handle(&self) -> &SessionHandle {
        &self.session_handle
    }

    /// The discovery catalog, when `tool_discovery` or search mode is enabled.
    ///
    /// The catalog follows backend changes on its own, including changes made
    /// through [`Self::mcp_proxy`]. See [`crate::discovery::DiscoveryCatalog`].
    ///
    /// ```no_run
    /// # async fn demo(proxy: &mcp_proxy::Proxy) {
    /// let revision = proxy.discovery_catalog().map(|c| c.revision());
    /// # }
    /// ```
    #[cfg(feature = "discovery")]
    pub fn discovery_catalog(&self) -> Option<&crate::discovery::DiscoveryCatalog> {
        self.discovery_catalog.as_ref()
    }

    /// Get a reference to the underlying [`McpProxy`] for dynamic operations.
    ///
    /// Use this trusted administration handle to add backends dynamically via
    /// [`McpProxy::add_backend()`]. It bypasses the configured HTTP/MCP credential
    /// boundary; expose [`Self::into_router`] to untrusted clients instead.
    /// Retain a proxy/router/shutdown owner while using a raw clone. Transports
    /// added directly through this upstream API bypass managed transport
    /// registration and remain the trusted caller's cleanup responsibility.
    pub fn mcp_proxy(&self) -> &McpProxy {
        &self.inner
    }

    /// Enable hot reload by watching the given config file path.
    ///
    /// New backends added to the config file will be connected dynamically
    /// without restarting the proxy. The proxy owns the watcher; embedding via
    /// [`Self::into_router`] transfers ownership to the router and its clones.
    /// Repeated calls keep the first watcher instead of creating duplicate writers.
    pub fn enable_hot_reload(&self, config_path: std::path::PathBuf) {
        let mut watcher = self.runtime.watcher.lock().expect("config watcher owner");
        if watcher.is_some() || self.runtime.connections.stopped() {
            return;
        }
        tracing::info!("Hot reload enabled, watching config file for changes");
        *watcher = Some(crate::reload::spawn_config_watcher_with_policy(
            config_path,
            self.inner.clone(),
            // Reloaded backends notify the discovery catalog directly.
            #[cfg(feature = "discovery")]
            None,
            Ok(self.reload_policy.clone()),
        ));
    }

    /// Consume the proxy and return the axum Router and SessionHandle.
    ///
    /// Use this to embed the proxy in an existing axum application:
    ///
    /// ```rust,no_run
    /// use axum::{Router, routing::get};
    /// # fn embed(proxy: mcp_proxy::Proxy) {
    /// let (proxy_router, session_handle) = proxy.into_router();
    ///
    /// let app = Router::new()
    ///     .merge(proxy_router)
    ///     .route("/app-health", get(|| async { "ok" }));
    /// # }
    /// ```
    pub fn into_router(self) -> (Router, SessionHandle) {
        let runtime = self.runtime;
        let gate = runtime.clone();
        let router = self
            .router
            .layer(axum::middleware::from_fn(
                move |request: axum::extract::Request, next: axum::middleware::Next| {
                    let runtime = gate.clone();
                    async move {
                        if runtime.connections.stopped() {
                            axum::response::IntoResponse::into_response(
                                axum::http::StatusCode::SERVICE_UNAVAILABLE,
                            )
                        } else {
                            next.run(request).await
                        }
                    }
                },
            ))
            .layer(axum::Extension(runtime));
        (router, self.session_handle)
    }

    /// Retain an explicit shutdown handle before embedding or serving.
    ///
    /// Router clones share ownership. Stop/drain the host's requests before
    /// awaiting the handle; last-owner drop also cancels without waiting.
    pub fn shutdown_handle(&self) -> crate::ShutdownHandle {
        crate::ShutdownHandle(self.runtime.clone())
    }

    /// Close sessions/backends and cancel/join owned workers without serving.
    ///
    /// For embedding, retain [`Self::shutdown_handle`] before [`Self::into_router`].
    /// Managed transports are interrupted after HTTP draining; remote side
    /// effects cannot be undone. Raw transports added through [`Self::mcp_proxy`]
    /// remain the trusted caller's responsibility.
    pub async fn shutdown(self) -> Result<()> {
        self.runtime.shutdown().await
    }

    /// Serve until SIGTERM/SIGINT, draining at most the configured timeout.
    ///
    /// At the deadline all owned connection and HTTP/2 stream tasks are cancelled,
    /// including pending tools and open SSE. Backend transports then stop and
    /// health/reload workers are joined. A short completed request drains normally.
    pub async fn serve(self) -> Result<()> {
        let addr = format!(
            "{}:{}",
            self.config.proxy.listen.host, self.config.proxy.listen.port
        );
        let timeout = Duration::from_secs(self.config.proxy.shutdown_timeout_seconds);
        let runtime = self.runtime.clone();
        // Tuple binding supports bare IPv6; accept bracketed IPv6 config too.
        let host = self
            .config
            .proxy
            .listen
            .host
            .trim_start_matches('[')
            .trim_end_matches(']');
        let listener =
            match tokio::net::TcpListener::bind((host, self.config.proxy.listen.port)).await {
                Ok(listener) => listener,
                Err(error) => {
                    if runtime.shutdown().await.is_err() {
                        tracing::error!("Proxy cleanup after bind failure failed");
                    }
                    return Err(error).with_context(|| format!("binding to {}", addr));
                }
            };
        tracing::info!(listen = %addr, "Proxy ready");
        let (router, _) = self.into_router();
        let result =
            crate::server::serve(listener, router, shutdown_signal(timeout), timeout).await;
        let cleanup = runtime.shutdown().await;
        result?;
        cleanup?;
        tracing::info!("Proxy shut down");
        Ok(())
    }
}

/// Circuit breaker handle type alias.
pub type CbHandle =
    tower_resilience::circuitbreaker::CircuitBreakerHandle<crate::outcome::McpFailureClassifier>;

/// Build the circuit breaker layer for one backend from its config.
///
/// The count-based breaker only evaluates once its sliding window is full,
/// and the window defaults to 100 calls. Aligning the window with
/// `minimum_calls` makes the failure rate cover the most recent
/// `minimum_calls` calls and evaluation begin exactly at the documented
/// threshold (#220).
fn build_breaker_layer(
    cb: &crate::config::CircuitBreakerConfig,
    backend_name: &str,
) -> Result<(
    tower_resilience::circuitbreaker::CircuitBreakerLayer<crate::outcome::McpFailureClassifier>,
    CbHandle,
)> {
    tower_resilience::circuitbreaker::CircuitBreakerLayer::builder()
        .failure_classifier_type(crate::outcome::McpFailureClassifier)
        .failure_rate_threshold(cb.failure_rate_threshold)
        .minimum_number_of_calls(cb.minimum_calls)
        .sliding_window_size(cb.minimum_calls)
        .wait_duration_in_open(Duration::from_secs(cb.wait_duration_seconds))
        .permitted_calls_in_half_open(cb.permitted_calls_in_half_open)
        .name(format!("{backend_name}-cb"))
        .build_with_handle()
        .map_err(Into::into)
}

type InfallibleService = BoxCloneService<RouterRequest, RouterResponse, Infallible>;
type MwService = BoxCloneService<RouterRequest, RouterResponse, tower::BoxError>;
type MwStage = Box<dyn Fn(MwService) -> MwService + Send + Sync>;

/// Every configured per-backend middleware composed into ONE tower-mcp
/// backend layer, built from the backend's full middleware configuration in
/// one place. tower-mcp's `backend_layer` used to replace the previously
/// applied layer rather than stack (joshrotenberg/tower-mcp#1173, fixed
/// upstream in 0.22.0); single-call composition predates that fix and
/// remains correct, producing one `CatchError` fold across all zones instead
/// of one per configured middleware.
///
/// Composition happens in three zones matching the middlewares' type
/// contracts: retry and hedging operate on the raw `Error = Infallible`
/// backend service (both classify failures from the response, and hedging
/// requires a `Clone` error type); concurrency, rate limit, timeout, and
/// circuit breaker operate in a widened `BoxError` plane where they can
/// produce service-level errors; a `CatchError` fold then converts those
/// errors into JSON-RPC error responses, and outlier detection sits on top,
/// observing the response plane (its `Service` impl requires
/// `Error = Infallible`).
#[derive(Default)]
struct BackendMiddlewareLayer {
    /// Innermost: retries against the raw backend service.
    retry: Option<RetryLayer<RouterRequest, RouterResponse, Infallible>>,
    /// Outside retry, still in the Infallible zone.
    hedge: Option<tower_resilience::hedge::HedgeLayer>,
    /// BoxError zone, applied outward in push order: concurrency, rate
    /// limit, timeout, circuit breaker.
    stages: Vec<MwStage>,
    /// Outermost, after the error fold: observes response-plane errors.
    outlier: Option<crate::outlier::OutlierDetectionLayer>,
    /// Tool classification: calls that must run once bypass retry and
    /// hedging. `None` replays every call.
    effects: Option<std::sync::Arc<crate::execution::BackendEffects>>,
    /// Backend name and bounded metric label for call diagnostics.
    backend: String,
    label: String,
}

impl BackendMiddlewareLayer {
    /// `reason` names this stage when its error rejects a call.
    fn stage<L>(&mut self, reason: &'static str, layer: L)
    where
        L: Layer<MwService> + Send + Sync + 'static,
        L::Service:
            tower::Service<RouterRequest, Response = RouterResponse> + Clone + Send + 'static,
        <L::Service as tower::Service<RouterRequest>>::Error: std::fmt::Display,
        <L::Service as tower::Service<RouterRequest>>::Future: Send + 'static,
    {
        self.stages.push(Box::new(move |inner| {
            BoxCloneService::new(crate::diagnostics::StageRejection::new(
                layer
                    .layer(inner)
                    .map_err(|e| -> tower::BoxError { e.to_string().into() }),
                reason,
            ))
        }));
    }
}

impl<S> Layer<S> for BackendMiddlewareLayer
where
    S: tower::Service<RouterRequest, Response = RouterResponse, Error = Infallible>
        + Clone
        + Send
        + 'static,
    S::Future: Send + 'static,
{
    type Service = InfallibleService;

    fn layer(&self, base: S) -> InfallibleService {
        fn widen(e: Infallible) -> tower::BoxError {
            match e {}
        }

        use crate::execution::{EffectBranch, Mark, MarkProbe};

        // The transport: reaching it marks the request as dispatched, which
        // tells failover that the backend may have received it.
        // Each call reaching it is one recorded backend attempt.
        let base: InfallibleService = BoxCloneService::new(crate::diagnostics::DispatchService(
            MarkProbe::new(base, Mark::Dispatched),
        ));

        // Zone A: retry classifies responses over the Infallible base.
        // The hedge adapter promotes failed responses into a private Clone
        // error plane, then restores the original response after all failures.
        // The stamps number retries and hedge copies for attempt records.
        let after_retry: InfallibleService = match &self.retry {
            Some(retry) => {
                BoxCloneService::new(retry.layer(crate::diagnostics::RetryStamp(base.clone())))
            }
            None => base.clone(),
        };
        let replay: InfallibleService = match &self.hedge {
            Some(hedge) => BoxCloneService::new(crate::outcome::hedged(
                BoxCloneService::new(crate::diagnostics::HedgeStamp(after_retry)),
                hedge,
            )),
            None => after_retry,
        };
        // Calls that must run once skip retry and hedging entirely.
        let zone_a: InfallibleService = match &self.effects {
            Some(effects) if self.retry.is_some() || self.hedge.is_some() => {
                BoxCloneService::new(EffectBranch::new(effects.clone(), replay, base))
            }
            _ => replay,
        };

        // Zone B: concurrency/rate/timeout/breaker can produce typed errors.
        // Hedging has already restored its response plane before widening.
        let mut svc: MwService = BoxCloneService::new(zone_a.map_err(widen));
        for stage in &self.stages {
            svc = stage(svc);
        }

        // Fold middleware errors into JSON-RPC error responses.
        let folded: InfallibleService =
            BoxCloneService::new(tower_mcp::transport::CatchError::new(svc));

        // Zone C: outlier detection observes the response plane.
        let observed = match &self.outlier {
            Some(outlier) => BoxCloneService::new(outlier.layer(folded)),
            None => folded,
        };
        // Entering marks the request, so a response without a dispatch mark
        // is a rejection by this backend's own middleware.
        BoxCloneService::new(crate::diagnostics::EntryService::new(
            MarkProbe::new(observed, Mark::Entered),
            &self.backend,
            &self.label,
            self.outlier.is_some(),
        ))
    }
}

/// Build the HTTP client config for a backend.
///
/// [`HttpClientTransport`] defaults to a 30 second `request_timeout`. Left at
/// that default it caps every HTTP backend request at 30 seconds no matter how
/// large `[backends.timeout]` is, because the configured backend timeout is
/// applied separately as a [`TimeoutLayer`] above the transport. Carrying the
/// configured timeout into the transport keeps the Tower layer the effective
/// deadline. Backends with no configured timeout keep the transport default.
pub(crate) fn http_client_config(backend: &BackendConfig) -> HttpClientConfig {
    let mut config = HttpClientConfig::default();
    if let Some(timeout) = &backend.timeout {
        config.request_timeout = Duration::from_secs(timeout.seconds);
    }
    config
}

/// Build an HTTP client transport for `backend`, applying its configured
/// request timeout and bearer token.
pub(crate) fn build_http_transport(url: &str, backend: &BackendConfig) -> HttpClientTransport {
    let mut transport = HttpClientTransport::with_config(url, http_client_config(backend));
    if let Some(token) = &backend.bearer_token
        && !backend
            .headers
            .keys()
            .any(|name| name.eq_ignore_ascii_case("authorization"))
    {
        transport = transport.bearer_token(token);
    }
    for (name, value) in &backend.headers {
        transport = transport.header(name, value);
    }
    transport
}

/// Build the McpProxy with all backends and per-backend middleware.
/// Returns the proxy and a map of backend name -> circuit breaker handle.
async fn build_mcp_proxy(
    config: &ProxyConfig,
    connections: &crate::lifecycle::Connections,
    notifications: Option<tower_mcp::context::NotificationSender>,
) -> Result<(McpProxy, HashMap<String, CbHandle>)> {
    let mut builder = McpProxy::builder(&config.proxy.name, &config.proxy.version)
        .separator(&config.proxy.separator);
    if let Some(tx) = notifications {
        builder = builder.notification_sender(tx);
    }
    let mut cb_handles: HashMap<String, CbHandle> = HashMap::new();

    if let Some(instructions) = &config.proxy.instructions {
        builder = builder.instructions(instructions);
    }

    // Create shared outlier detector if any backend has outlier_detection configured.
    // Use the max of all max_ejection_percent values.
    let outlier_detector = {
        let max_pct = config
            .backends
            .iter()
            .filter_map(|b| b.outlier_detection.as_ref())
            .map(|od| od.max_ejection_percent)
            .max();
        max_pct.map(crate::outlier::OutlierDetector::new)
    };

    for backend in &config.backends {
        tracing::info!(name = %backend.name, transport = ?backend.transport, "Adding backend");

        match backend.transport {
            TransportType::Stdio => {
                let command = backend
                    .command
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("stdio backend requires command"))?;
                let args: Vec<&str> = backend.args.iter().map(|s| s.as_str()).collect();

                let mut cmd = Command::new(command);
                cmd.args(&args);

                for (key, value) in &backend.env {
                    cmd.env(key, value);
                }

                let transport = StdioClientTransport::spawn_command(&mut cmd)
                    .await
                    .with_context(|| format!("spawning backend '{}'", backend.name))?
                    .close_timeout(Duration::from_millis(100));

                builder = builder
                    .backend(&backend.name, connections.wrap(transport))
                    .await;
            }
            TransportType::Http => {
                let url = backend
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("remote backend requires url"))?;
                let transport = build_http_transport(url, backend);

                builder = builder
                    .backend(&backend.name, connections.wrap(transport))
                    .await;
            }
            #[cfg(feature = "websocket")]
            TransportType::Websocket => {
                let url = backend
                    .url
                    .as_deref()
                    .ok_or_else(|| anyhow::anyhow!("remote backend requires url"))?;
                tracing::info!(backend = %backend.name, "Connecting to WebSocket backend");
                let transport =
                    crate::ws_transport::WebSocketClientTransport::connect_with_headers(
                        url,
                        backend.bearer_token.as_deref(),
                        &backend.headers,
                    )
                    .await?;

                builder = builder
                    .backend(&backend.name, connections.wrap(transport))
                    .await;
            }
            #[cfg(not(feature = "websocket"))]
            TransportType::Websocket => {
                anyhow::bail!(
                    "WebSocket transport requires the 'websocket' feature. \
                     Rebuild with: cargo install mcp-proxy --features websocket"
                );
            }
            #[cfg(feature = "wasm")]
            TransportType::Wasm => {
                let wasm = backend
                    .wasm
                    .as_ref()
                    .ok_or_else(|| anyhow::anyhow!("wasm backend requires [backends.wasm]"))?;
                let transport = crate::wasm::connect(&backend.name, wasm)
                    .await
                    .with_context(|| format!("loading wasm backend '{}'", backend.name))?;

                builder = builder
                    .backend(&backend.name, connections.wrap(transport))
                    .await;
            }
            #[cfg(not(feature = "wasm"))]
            TransportType::Wasm => {
                anyhow::bail!(
                    "wasm transport requires the 'wasm' feature. \
                     Rebuild with: cargo install mcp-proxy --features wasm"
                );
            }
        }

        // Per-backend middleware stack (applied in order: inner -> outer).
        // Collected into one BackendMiddlewareLayer and handed to tower-mcp
        // as a single backend_layer call; see the type's doc comment.
        let mut mw = BackendMiddlewareLayer {
            effects: Some(std::sync::Arc::new(
                crate::execution::BackendEffects::from_backend(backend),
            )),
            backend: backend.name.clone(),
            label: backend.name.clone(),
            ..Default::default()
        };

        // Retry (innermost -- retries happen before other middleware)
        if let Some(retry_cfg) = &backend.retry {
            tracing::info!(
                backend = %backend.name,
                max_retries = retry_cfg.max_retries,
                initial_backoff_ms = retry_cfg.initial_backoff_ms,
                max_backoff_ms = retry_cfg.max_backoff_ms,
                "Applying retry policy"
            );
            mw.retry = Some(crate::retry::build_retry_layer(retry_cfg, &backend.name));
        }

        // Hedging (after retry, before concurrency -- hedges are separate requests)
        if let Some(hedge_cfg) = &backend.hedging {
            let delay = Duration::from_millis(hedge_cfg.delay_ms);
            let max_attempts = hedge_cfg.max_hedges + 1; // +1 for the primary request
            tracing::info!(
                backend = %backend.name,
                delay_ms = hedge_cfg.delay_ms,
                max_hedges = hedge_cfg.max_hedges,
                "Applying request hedging"
            );
            let layer = if delay.is_zero() {
                tower_resilience::hedge::HedgeLayer::builder()
                    .no_delay()
                    .max_hedged_attempts(max_attempts)
                    .name(format!("{}-hedge", backend.name))
                    .build()
            } else {
                tower_resilience::hedge::HedgeLayer::builder()
                    .delay(delay)
                    .max_hedged_attempts(max_attempts)
                    .name(format!("{}-hedge", backend.name))
                    .build()
            };
            mw.hedge = Some(layer);
        }

        // Concurrency limit
        if let Some(cc) = &backend.concurrency {
            tracing::info!(
                backend = %backend.name,
                max = cc.max_concurrent,
                "Applying concurrency limit"
            );
            mw.stage(
                "concurrency",
                tower::limit::ConcurrencyLimitLayer::new(cc.max_concurrent),
            );
        }

        // Rate limit
        if let Some(rl) = &backend.rate_limit {
            tracing::info!(
                backend = %backend.name,
                requests = rl.requests,
                period_seconds = rl.period_seconds,
                "Applying rate limit"
            );
            let layer = tower_resilience::ratelimiter::RateLimiterLayer::builder()
                .limit_for_period(rl.requests)
                .refresh_period(Duration::from_secs(rl.period_seconds))
                .name(format!("{}-ratelimit", backend.name))
                .build()?;
            mw.stage("rate_limit", layer);
        }

        // Timeout
        if let Some(timeout) = &backend.timeout {
            tracing::info!(
                backend = %backend.name,
                seconds = timeout.seconds,
                "Applying timeout"
            );
            mw.stage(
                "timeout",
                TimeoutLayer::new(Duration::from_secs(timeout.seconds)),
            );
        }

        // Circuit breaker
        if let Some(cb) = &backend.circuit_breaker {
            tracing::info!(
                backend = %backend.name,
                failure_rate = cb.failure_rate_threshold,
                wait_seconds = cb.wait_duration_seconds,
                "Applying circuit breaker"
            );
            let (layer, handle) = build_breaker_layer(cb, &backend.name)?;
            cb_handles.insert(backend.name.clone(), handle);
            mw.stage("circuit_breaker", layer);
        }

        // Outlier detection (outermost -- observes errors after all other middleware)
        if let Some(od) = &backend.outlier_detection
            && let Some(ref detector) = outlier_detector
        {
            tracing::info!(
                backend = %backend.name,
                consecutive_errors = od.consecutive_errors,
                base_ejection_seconds = od.base_ejection_seconds,
                max_ejection_percent = od.max_ejection_percent,
                "Applying outlier detection"
            );
            let layer = crate::outlier::OutlierDetectionLayer::new(
                backend.name.clone(),
                od.clone(),
                detector.clone(),
            );
            mw.outlier = Some(layer);
        }

        // Always applied: it also records backend attempts.
        builder = builder.backend_layer(mw);
    }

    let result = builder.build().await?;

    if !result.skipped.is_empty() {
        for s in &result.skipped {
            tracing::warn!("Skipped backend: {s}");
        }
    }

    Ok((result.proxy, cb_handles))
}

/// Build a scope-enforcement layer from configured OAuth `required_scopes`.
///
/// Returns `None` when no scopes are required (the layer would be a no-op).
/// Otherwise returns a [`ScopeEnforcementLayer`](tower_mcp::oauth::ScopeEnforcementLayer)
/// whose default policy requires *all* of `required_scopes` to be present in the
/// token (AND semantics) for every request.
#[cfg(feature = "oauth")]
fn oauth_scope_layer(
    required_scopes: &[String],
) -> Option<tower_mcp::oauth::ScopeEnforcementLayer> {
    if required_scopes.is_empty() {
        return None;
    }
    let policy = tower_mcp::oauth::ScopePolicy::new().default_scopes(
        tower_mcp::oauth::ScopeRequirement::all(required_scopes.iter().cloned()),
    );
    Some(tower_mcp::oauth::ScopeEnforcementLayer::new(policy))
}

/// Apply caller policy to a public tool name before aliases or backend dispatch.
fn invocation_policy(
    config: &ProxyConfig,
    #[allow(unused_mut)] mut service: BoxCloneService<RouterRequest, RouterResponse, Infallible>,
) -> Result<BoxCloneService<RouterRequest, RouterResponse, Infallible>> {
    // Bearer token scoping (per-token allow/deny lists)
    #[cfg(feature = "oauth")]
    if matches!(
        &config.auth,
        Some(AuthConfig::Bearer {
            scoped_tokens,
            ..
        }) if !scoped_tokens.is_empty()
    ) {
        tracing::info!("Enabling bearer token scoping middleware");
        service = BoxCloneService::new(crate::bearer_scope::BearerScopingService::new(service));
    }

    // RBAC for verified JWT or introspection claims
    #[cfg(feature = "oauth")]
    {
        let rbac_config = match &config.auth {
            Some(
                AuthConfig::Jwt {
                    roles,
                    role_mapping: Some(mapping),
                    ..
                }
                | AuthConfig::OAuth {
                    roles,
                    role_mapping: Some(mapping),
                    ..
                },
            ) => {
                tracing::info!(
                    roles = roles.len(),
                    claim = %mapping.claim,
                    "Enabling RBAC"
                );
                Some(RbacConfig::new(roles, mapping)?)
            }
            _ => None,
        };

        if let Some(rbac) = rbac_config {
            service = BoxCloneService::new(RbacService::new(service, rbac));
        }

        // OAuth `required_scopes` enforcement: a coarse global gate that rejects
        // any token missing one of the configured scopes (AND semantics). Runs
        // outside RBAC so a token lacking the required scopes is denied for every
        // operation, including `tools/list`. Reads TokenClaims injected by the
        // OAuth auth layer; requests without claims pass through (already rejected
        // upstream by the HTTP auth layer when auth is enabled).
        let required_scopes: &[String] = match &config.auth {
            Some(AuthConfig::OAuth {
                required_scopes, ..
            }) => required_scopes,
            _ => &[],
        };
        if let Some(layer) = oauth_scope_layer(required_scopes) {
            tracing::info!(
                scopes = ?required_scopes,
                "Enabling OAuth required_scopes enforcement"
            );
            // The gate is tower-mcp's; record its denials from outside it.
            let gated = tower::Layer::layer(&layer, crate::diagnostics::GatePassed(service));
            service = BoxCloneService::new(crate::diagnostics::Gate::new(gated, "auth_scope"));
        }
    }

    Ok(BoxCloneService::new(crate::management::Guard::new(
        service,
        &config.proxy.separator,
        false,
    )))
}

/// Build the MCP-level middleware stack around the proxy.
fn build_middleware_stack(
    config: &ProxyConfig,
    proxy: McpProxy,
    #[cfg(feature = "discovery")] catalog: Option<&crate::discovery::DiscoveryCatalog>,
) -> Result<(
    BoxCloneService<RouterRequest, RouterResponse, Infallible>,
    Option<cache::CacheHandle>,
)> {
    // Per-tool effects decide what cache, coalescing, mirror and failover
    // may duplicate or suppress.
    let execution = std::sync::Arc::new(crate::execution::ExecutionPolicy::from_config(config));
    crate::execution::log_protection(config, &execution);

    let admin_service = crate::management::Guard::new(proxy.clone(), &config.proxy.separator, true);
    let mut service: BoxCloneService<RouterRequest, RouterResponse, Infallible> =
        BoxCloneService::new(crate::management::Guard::new(
            proxy,
            &config.proxy.separator,
            false,
        ));
    let mut cache_handle: Option<cache::CacheHandle> = None;

    // Locked arguments (innermost -- runs after every layer that rewrites tool
    // names or arguments, and sees the namespace a request is actually sent to)
    let lock_rules = crate::locked_args::rules_for_config(config);
    if !lock_rules.is_empty() {
        tracing::info!(rules = lock_rules.len(), "Applying locked arguments");
        service = BoxCloneService::new(crate::locked_args::LockedArgsService::new(
            service, lock_rules,
        ));
    }

    // Canary routing (rewrites requests from primary to canary namespace based on weight)
    let canary_mappings: std::collections::HashMap<String, (String, u32, u32)> = config
        .backends
        .iter()
        .filter_map(|b| {
            b.canary_of.as_ref().map(|primary_name| {
                // Find the primary backend's weight
                let primary_weight = config
                    .backends
                    .iter()
                    .find(|p| p.name == *primary_name)
                    .map(|p| p.weight)
                    .unwrap_or(100);
                (
                    primary_name.clone(),
                    (b.name.clone(), primary_weight, b.weight),
                )
            })
        })
        .collect();

    if !canary_mappings.is_empty() {
        for (primary, (canary, pw, cw)) in &canary_mappings {
            tracing::info!(
                primary = %primary,
                canary = %canary,
                primary_weight = pw,
                canary_weight = cw,
                "Enabling canary routing"
            );
        }
        service = BoxCloneService::new(crate::canary::CanaryService::new(
            service,
            canary_mappings,
            &config.proxy.separator,
        ));
    }

    // Failover routing (deterministic fallback on primary error)
    // Collect failover backends grouped by primary, sorted by priority (ascending).
    let mut failover_groups: std::collections::HashMap<String, Vec<(u32, String)>> =
        std::collections::HashMap::new();
    for b in &config.backends {
        if let Some(ref primary) = b.failover_for {
            failover_groups
                .entry(primary.clone())
                .or_default()
                .push((b.priority, b.name.clone()));
        }
    }
    // Sort each group by priority (lower = preferred)
    let failover_mappings: std::collections::HashMap<String, Vec<String>> = failover_groups
        .into_iter()
        .map(|(primary, mut backends)| {
            backends.sort_by_key(|(priority, _)| *priority);
            let names: Vec<String> = backends.into_iter().map(|(_, name)| name).collect();
            (primary, names)
        })
        .collect();

    if !failover_mappings.is_empty() {
        for (primary, failovers) in &failover_mappings {
            tracing::info!(
                primary = %primary,
                failovers = ?failovers,
                "Enabling failover routing"
            );
        }
        service = BoxCloneService::new(
            crate::failover::FailoverService::new(
                service,
                failover_mappings,
                &config.proxy.separator,
            )
            .with_execution_policy(execution.clone()),
        );
    }

    // Traffic mirroring (sends cloned requests through the proxy)
    let mirror_mappings: std::collections::HashMap<String, (String, u32)> = config
        .backends
        .iter()
        .filter_map(|b| {
            b.mirror_of
                .as_ref()
                .map(|source| (source.clone(), (b.name.clone(), b.mirror_percent)))
        })
        .collect();

    if !mirror_mappings.is_empty() {
        for (source, (mirror, pct)) in &mirror_mappings {
            tracing::info!(
                source = %source,
                mirror = %mirror,
                percent = pct,
                "Enabling traffic mirroring"
            );
        }
        service = BoxCloneService::new(
            crate::mirror::MirrorService::new(service, mirror_mappings, &config.proxy.separator)
                .with_execution_policy(execution.clone()),
        );
    }

    // Argument injection and parameter overrides run outside canary, failover,
    // and mirror routing, so rules are chosen by the namespace the client
    // called and reach whichever backend serves the call (#364).
    // Argument injection (merges default/per-tool args into CallTool requests)
    let injection_rules: Vec<_> = config
        .backends
        .iter()
        .filter(|b| !b.default_args.is_empty() || !b.inject_args.is_empty())
        .map(|b| {
            let namespace = format!("{}{}", b.name, config.proxy.separator);
            tracing::info!(
                backend = %b.name,
                default_args = b.default_args.len(),
                tool_rules = b.inject_args.len(),
                "Applying argument injection"
            );
            crate::inject::InjectionRules::new(
                namespace,
                b.default_args.clone(),
                b.inject_args.clone(),
            )
        })
        .collect();

    if !injection_rules.is_empty() {
        service = BoxCloneService::new(crate::inject::InjectArgsService::new(
            service,
            injection_rules,
        ));
    }

    // Parameter overrides (outside inject -- hides/renames tool params)
    let param_overrides: Vec<_> = config
        .backends
        .iter()
        .filter(|b| !b.param_overrides.is_empty())
        .flat_map(|b| {
            let namespace = format!("{}{}", b.name, config.proxy.separator);
            tracing::info!(
                backend = %b.name,
                overrides = b.param_overrides.len(),
                "Applying parameter overrides"
            );
            b.param_overrides
                .iter()
                .map(move |c| crate::param_override::ToolOverride::new(&namespace, c))
        })
        .collect();

    if !param_overrides.is_empty() {
        service = BoxCloneService::new(crate::param_override::ParamOverrideService::new(
            service,
            param_overrides,
        ));
    }

    // Backends whose cached and coalesced responses are kept per caller.
    let principal_namespaces: Vec<String> = config
        .backends
        .iter()
        .filter(|b| b.cache_scope == crate::config::CacheScope::Principal)
        .map(|b| format!("{}{}", b.name, config.proxy.separator))
        .collect();

    // Response caching
    let cache_configs: Vec<_> = config
        .backends
        .iter()
        .filter_map(|b| {
            b.cache
                .as_ref()
                .map(|c| (format!("{}{}", b.name, config.proxy.separator), c))
        })
        .collect();

    if !cache_configs.is_empty() {
        for (ns, cfg) in &cache_configs {
            tracing::info!(
                backend = %ns.trim_end_matches(&config.proxy.separator),
                resource_ttl = cfg.resource_ttl_seconds,
                tool_ttl = cfg.tool_ttl_seconds,
                max_entries = cfg.max_entries,
                "Applying response cache"
            );
        }
        let (cache_svc, handle) =
            cache::CacheService::try_new(service, cache_configs, &config.cache)?;
        service = BoxCloneService::new(
            cache_svc
                .principal_scoped(principal_namespaces.clone())
                .with_execution_policy(execution.clone()),
        );
        cache_handle = Some(handle);
    }

    // Request coalescing
    if config.performance.coalesce_requests {
        tracing::info!("Request coalescing enabled");
        service = BoxCloneService::new(
            coalesce::CoalesceService::with_config(service, &config.performance.coalesce)?
                .principal_scoped(principal_namespaces.clone())
                .with_execution_policy(execution.clone()),
        );
    }

    // Request validation
    if config.security.max_argument_size.is_some() {
        let validation = ValidationConfig {
            max_argument_size: config.security.max_argument_size,
        };
        if let Some(max) = validation.max_argument_size {
            tracing::info!(max_argument_size = max, "Applying request validation");
        }
        service = BoxCloneService::new(ValidationService::new(service, validation));
    }

    // Static capability filtering
    let filters: Vec<_> = config
        .backends
        .iter()
        .filter_map(|b| b.build_filter(&config.proxy.separator).transpose())
        .collect::<anyhow::Result<Vec<_>>>()?;

    if !filters.is_empty() {
        for f in &filters {
            tracing::info!(
                backend = %f.namespace.trim_end_matches(&config.proxy.separator),
                tool_filter = ?f.tool_filter,
                resource_filter = ?f.resource_filter,
                prompt_filter = ?f.prompt_filter,
                "Applying capability filter"
            );
        }
        service = BoxCloneService::new(CapabilityFilterService::new(service, filters));
    }

    // Search-mode filtering: hide all tools except proxy/ namespace
    if config.proxy.tool_exposure == crate::config::ToolExposure::Search {
        let prefix = format!("proxy{}", config.proxy.separator);
        tracing::info!(
            prefix = %prefix,
            "Search mode: ListTools will only show proxy/ namespace tools"
        );
        service =
            BoxCloneService::new(crate::filter::SearchModeFilterService::new(service, prefix));
    }

    // Tool aliasing
    let alias_mappings: Vec<_> = config
        .backends
        .iter()
        .flat_map(|b| {
            let ns = format!("{}{}", b.name, config.proxy.separator);
            b.aliases
                .iter()
                .map(move |a| (ns.clone(), a.from.clone(), a.to.clone()))
        })
        .collect();

    if let Some(alias_map) = alias::AliasMap::new(alias_mappings) {
        let count = alias_map.forward.len();
        tracing::info!(aliases = count, "Applying tool aliases");
        service = BoxCloneService::new(alias::AliasService::new(service, alias_map));
    }

    // Composite tools (fan-out to multiple backend tools)
    if !config.composite_tools.is_empty() {
        let count = config.composite_tools.len();
        tracing::info!(composite_tools = count, "Applying composite tool fan-out");
        // Each delegated target must pass the same caller policy independently.
        // The target service excludes composites, so delegation cannot recurse.
        let targets = invocation_policy(config, service.clone())?;
        service = BoxCloneService::new(crate::composite::CompositeService::with_targets(
            service,
            config.composite_tools.clone(),
            targets,
        ));
    }

    // The discovery catalog lists the public catalog below caller policy...
    #[cfg(feature = "discovery")]
    if let Some(catalog) = catalog {
        catalog.set_source(service.clone());
    }

    service = invocation_policy(config, service)?;

    // ...and answers each discovery call for its caller, just outside policy.
    #[cfg(feature = "discovery")]
    if let Some(catalog) = catalog {
        service = BoxCloneService::new(crate::discovery::DiscoveryService::new(
            service,
            catalog.clone(),
            &config.proxy.separator,
        ));
    }

    // Resolve the search wrapper before the ordinary target's policy stack.
    if config.proxy.tool_exposure == crate::config::ToolExposure::Search {
        service = BoxCloneService::new(crate::invocation::SearchInvocation::new(
            service,
            &config.proxy.separator,
        ));
    }

    // Select authority before shared observability and the global rate limit,
    // but outside every data-plane cache, transformation, and policy layer.
    let data_service = crate::management::Guard::new(service, &config.proxy.separator, false);
    service = BoxCloneService::new(crate::management::Dispatch::new(
        data_service,
        admin_service,
    ));

    // Global rate limit (protects the entire proxy; only access and audit
    // records sit outside it)
    if let Some(ref rl) = config.proxy.rate_limit {
        tracing::info!(
            requests = rl.requests,
            period_seconds = rl.period_seconds,
            "Applying global rate limit"
        );
        let layer = tower_resilience::ratelimiter::RateLimiterLayer::builder()
            .limit_for_period(rl.requests)
            .refresh_period(Duration::from_secs(rl.period_seconds))
            .name("global-ratelimit")
            .build()?;
        let limited = tower::Layer::layer(&layer, service);
        service = BoxCloneService::new(tower_mcp::CatchError::new(
            crate::diagnostics::DenyOnError::new(limited, "global_rate_limit"),
        ));
    }

    // Access and audit records sit outside the global rate limit, so calls
    // it rejects are recorded too.
    // Structured access logging
    if config.observability.access_log.enabled {
        tracing::info!("Access logging enabled (target: mcp::access)");
        service = BoxCloneService::new(crate::access_log::AccessLogService::new(
            service,
            &config.proxy.separator,
        ));
    }

    // Audit logging
    if config.observability.audit {
        tracing::info!("Audit logging enabled (target: mcp::audit)");
        service = BoxCloneService::new(crate::audit::AuditService::new(service));
    }

    Ok((service, cache_handle))
}

#[cfg(feature = "oauth")]
fn with_oauth_metadata(
    router: Router,
    metadata: tower_mcp::oauth::ProtectedResourceMetadata,
) -> Result<Router> {
    let path = tower_mcp::oauth::ProtectedResourceMetadata::well_known_path_for_resource(
        &metadata.resource,
    )
    .map_err(|_| anyhow::anyhow!("invalid OAuth resource metadata URL"))?;
    Ok(router.route(
        &path,
        axum::routing::get(move || {
            let metadata = metadata.clone();
            async move { axum::Json(metadata) }
        }),
    ))
}

/// Apply inbound authentication middleware to the router.
async fn apply_auth(config: &ProxyConfig, router: Router) -> Result<Router> {
    let router = if let Some(auth) = &config.auth {
        match auth {
            AuthConfig::Bearer {
                tokens,
                scoped_tokens,
            } => {
                let total = tokens.len() + scoped_tokens.len();
                if scoped_tokens.is_empty() {
                    // Simple bearer auth: use StaticBearerValidator
                    tracing::info!(token_count = total, "Enabling bearer token auth");
                    let validator = StaticBearerValidator::new(tokens.iter().cloned());
                    let layer = AuthLayer::new(validator);
                    router.layer(layer)
                } else {
                    // Scoped bearer auth: use custom layer that injects TokenClaims
                    #[cfg(feature = "oauth")]
                    {
                        tracing::info!(
                            token_count = total,
                            scoped = scoped_tokens.len(),
                            "Enabling bearer token auth with per-token scoping"
                        );
                        let layer =
                            crate::bearer_scope::ScopedBearerAuthLayer::new(tokens, scoped_tokens);
                        router.layer(layer)
                    }
                    #[cfg(not(feature = "oauth"))]
                    {
                        anyhow::bail!(
                            "Per-token tool scoping requires the 'oauth' feature. \
                             Rebuild with: cargo install mcp-proxy --features oauth"
                        );
                    }
                }
            }
            #[cfg(feature = "oauth")]
            AuthConfig::Jwt {
                issuer,
                audience,
                jwks_uri,
                ..
            } => {
                tracing::info!("Enabling JWT auth (JWKS)");
                let validator = tower_mcp::oauth::JwksValidator::builder(jwks_uri)
                    .expected_audience(audience)
                    .expected_issuer(issuer)
                    .http_client(crate::introspection::auth_http_client())
                    .build()
                    .await
                    .map_err(|_| anyhow::anyhow!("building JWKS validator failed"))?;

                let metadata = tower_mcp::oauth::ProtectedResourceMetadata::new(audience)
                    .authorization_server(issuer);

                let layer = tower_mcp::oauth::OAuthLayer::new(validator, metadata.clone());
                with_oauth_metadata(router.layer(layer), metadata)?
            }
            #[cfg(not(feature = "oauth"))]
            AuthConfig::Jwt { .. } => {
                anyhow::bail!(
                    "JWT auth requires the 'oauth' feature. Rebuild with: cargo install mcp-proxy --features oauth"
                );
            }
            #[cfg(feature = "oauth")]
            AuthConfig::OAuth {
                issuer,
                audience,
                token_validation,
                jwks_uri,
                introspection_endpoint,
                client_id,
                client_secret,
                ..
            } => {
                use crate::config::TokenValidationStrategy;

                tracing::info!(
                    strategy = ?token_validation,
                    "Enabling OAuth 2.1 auth"
                );

                let needs_jwks = *token_validation != TokenValidationStrategy::Introspection;
                let needs_introspection = *token_validation != TokenValidationStrategy::Jwt;
                let discovered = if (needs_jwks && jwks_uri.is_none())
                    || (needs_introspection && introspection_endpoint.is_none())
                {
                    Some(
                        crate::introspection::discover_auth_server(issuer)
                            .await
                            .context("discovering OAuth authorization server")?,
                    )
                } else {
                    None
                };
                let effective_jwks_uri = jwks_uri
                    .as_deref()
                    .or_else(|| discovered.as_ref().and_then(|d| d.jwks_uri.as_deref()));
                let effective_introspection = introspection_endpoint.as_deref().or_else(|| {
                    discovered
                        .as_ref()
                        .and_then(|d| d.introspection_endpoint.as_deref())
                });

                let metadata = tower_mcp::oauth::ProtectedResourceMetadata::new(audience)
                    .authorization_server(issuer);

                match token_validation {
                    TokenValidationStrategy::Jwt => {
                        let validator = tower_mcp::oauth::JwksValidator::builder(
                            effective_jwks_uri.ok_or_else(|| {
                                anyhow::anyhow!(
                                    "JWKS URI not found via discovery and not configured"
                                )
                            })?,
                        )
                        .expected_audience(audience)
                        .expected_issuer(issuer)
                        .http_client(crate::introspection::auth_http_client())
                        .build()
                        .await
                        .map_err(|_| anyhow::anyhow!("building JWKS validator failed"))?;
                        let layer = tower_mcp::oauth::OAuthLayer::new(validator, metadata.clone());
                        with_oauth_metadata(router.layer(layer), metadata)?
                    }
                    TokenValidationStrategy::Introspection => {
                        let endpoint = effective_introspection.ok_or_else(|| {
                            anyhow::anyhow!(
                                "introspection endpoint not found via discovery and not configured"
                            )
                        })?;
                        let validator = crate::introspection::IntrospectionValidator::new(
                            endpoint,
                            client_id.as_deref().ok_or_else(|| {
                                anyhow::anyhow!("introspection requires client_id")
                            })?,
                            client_secret.as_deref().ok_or_else(|| {
                                anyhow::anyhow!("introspection requires client_secret")
                            })?,
                        )
                        .expected_audience(audience)
                        .expected_issuer(issuer);
                        let layer = tower_mcp::oauth::OAuthLayer::new(validator, metadata.clone());
                        with_oauth_metadata(router.layer(layer), metadata)?
                    }
                    TokenValidationStrategy::Both => {
                        let endpoint = effective_introspection.ok_or_else(|| {
                            anyhow::anyhow!(
                                "introspection endpoint not found via discovery and not configured"
                            )
                        })?;
                        let jwt_validator = tower_mcp::oauth::JwksValidator::builder(
                            effective_jwks_uri.ok_or_else(|| {
                                anyhow::anyhow!(
                                    "JWKS URI not found via discovery and not configured"
                                )
                            })?,
                        )
                        .expected_audience(audience)
                        .expected_issuer(issuer)
                        .http_client(crate::introspection::auth_http_client())
                        .build()
                        .await
                        .map_err(|_| anyhow::anyhow!("building JWKS validator failed"))?;
                        let introspection_validator =
                            crate::introspection::IntrospectionValidator::new(
                                endpoint,
                                client_id.as_deref().ok_or_else(|| {
                                    anyhow::anyhow!("introspection requires client_id")
                                })?,
                                client_secret.as_deref().ok_or_else(|| {
                                    anyhow::anyhow!("introspection requires client_secret")
                                })?,
                            )
                            .expected_audience(audience)
                            .expected_issuer(issuer);
                        let fallback = crate::introspection::FallbackValidator::new(
                            jwt_validator,
                            introspection_validator,
                        );
                        let layer = tower_mcp::oauth::OAuthLayer::new(fallback, metadata.clone());
                        with_oauth_metadata(router.layer(layer), metadata)?
                    }
                }
            }
            #[cfg(not(feature = "oauth"))]
            AuthConfig::OAuth { .. } => {
                anyhow::bail!(
                    "OAuth auth requires the 'oauth' feature. Rebuild with: cargo install mcp-proxy --features oauth"
                );
            }
        }
    } else {
        router
    };
    Ok(router)
}

/// Wait for SIGTERM or SIGINT, then log and return.
pub async fn shutdown_signal(timeout: Duration) {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut sigterm = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("SIGTERM handler");
        tokio::select! {
            _ = ctrl_c => {},
            _ = sigterm.recv() => {},
        }
    }
    #[cfg(not(unix))]
    {
        ctrl_c.await.ok();
    }
    tracing::info!(
        timeout_seconds = timeout.as_secs(),
        "Shutdown signal received, draining connections"
    );
}

#[cfg(all(test, feature = "oauth"))]
mod scope_enforcement_tests {
    use std::collections::HashMap;

    use tower::{Layer, Service};
    use tower_mcp::oauth::token::TokenClaims;
    use tower_mcp::protocol::{CallToolParams, McpRequest, RequestId};
    use tower_mcp::router::Extensions;

    use super::oauth_scope_layer;
    use crate::test_util::MockService;

    /// Build a `tools/call` request, optionally carrying a token with `scope`.
    fn call_with_scope(scope: Option<&str>) -> tower_mcp::RouterRequest {
        let mut extensions = Extensions::new();
        if let Some(scope) = scope {
            extensions.insert(TokenClaims {
                sub: Some("user".into()),
                iss: None,
                aud: None,
                exp: None,
                scope: Some(scope.to_string()),
                client_id: None,
                extra: HashMap::new(),
            });
        }
        tower_mcp::RouterRequest {
            id: RequestId::Number(1),
            inner: McpRequest::CallTool(CallToolParams {
                name: "fs/read".into(),
                arguments: serde_json::json!({}),
                input_responses: None,
                request_state: None,
                meta: None,
                task: None,
            }),
            extensions,
        }
    }

    #[test]
    fn no_required_scopes_yields_no_layer() {
        assert!(oauth_scope_layer(&[]).is_none());
    }

    #[tokio::test]
    async fn token_missing_required_scope_is_rejected() {
        let required = vec!["mcp:access".to_string()];
        let layer = oauth_scope_layer(&required).expect("layer for non-empty scopes");
        let mut svc = layer.layer(MockService::with_tools(&["fs/read"]));

        // Token carries a different scope -> missing the required one.
        let resp = svc
            .call(call_with_scope(Some("other:scope")))
            .await
            .unwrap();
        let err = resp.inner.unwrap_err();
        assert!(
            err.message.to_lowercase().contains("scope"),
            "expected insufficient-scope error, got: {}",
            err.message
        );
    }

    #[tokio::test]
    async fn token_with_all_required_scopes_is_allowed() {
        let required = vec!["mcp:access".to_string(), "mcp:read".to_string()];
        let layer = oauth_scope_layer(&required).expect("layer for non-empty scopes");
        let mut svc = layer.layer(MockService::with_tools(&["fs/read"]));

        let resp = svc
            .call(call_with_scope(Some("mcp:access mcp:read mcp:extra")))
            .await
            .unwrap();
        assert!(
            resp.inner.is_ok(),
            "token carrying all required scopes should be allowed"
        );
    }
}

#[cfg(test)]
mod middleware_stack_tests {
    //! Regression tests for #218: the per-backend middleware chain must
    //! compose as one stack. Written against tower-mcp's pre-0.22 last-wins
    //! `backend_layer` semantics (joshrotenberg/tower-mcp#1173, fixed
    //! upstream in 0.22.0): naively calling `backend_layer()` once per
    //! middleware would have silently kept only the last one, and the first
    //! test here would fail at "call 1 should time out". These tests pin
    //! `BackendMiddlewareLayer`'s single-call composition independent of
    //! upstream's stacking behavior.

    use std::pin::Pin;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
    use std::task::{Context, Poll};

    use tower::Service;
    use tower_mcp::CallToolResult;
    use tower_mcp::protocol::{CallToolParams, McpRequest, McpResponse, RequestId};
    use tower_mcp::router::Extensions;
    use tower_mcp_types::JsonRpcError;

    use super::*;

    /// Infallible backend with a hit counter, switchable slowness, and a
    /// countdown of response-plane failures to emit before succeeding.
    #[derive(Clone)]
    struct FlakyBackend {
        hits: Arc<AtomicUsize>,
        slow: Arc<AtomicBool>,
        fail_responses: Arc<AtomicUsize>,
    }

    impl FlakyBackend {
        fn new() -> (Self, Arc<AtomicUsize>, Arc<AtomicBool>, Arc<AtomicUsize>) {
            let hits = Arc::new(AtomicUsize::new(0));
            let slow = Arc::new(AtomicBool::new(false));
            let fail_responses = Arc::new(AtomicUsize::new(0));
            (
                Self {
                    hits: hits.clone(),
                    slow: slow.clone(),
                    fail_responses: fail_responses.clone(),
                },
                hits,
                slow,
                fail_responses,
            )
        }
    }

    impl tower::Service<RouterRequest> for FlakyBackend {
        type Response = RouterResponse;
        type Error = Infallible;
        type Future = Pin<Box<dyn Future<Output = Result<RouterResponse, Infallible>> + Send>>;

        fn poll_ready(&mut self, _cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
            Poll::Ready(Ok(()))
        }

        fn call(&mut self, req: RouterRequest) -> Self::Future {
            let hits = self.hits.clone();
            let slow = self.slow.clone();
            let fail_responses = self.fail_responses.clone();
            Box::pin(async move {
                hits.fetch_add(1, Ordering::SeqCst);
                if slow.load(Ordering::SeqCst) {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
                let should_fail = {
                    let mut remaining = fail_responses.load(Ordering::SeqCst);
                    loop {
                        if remaining == 0 {
                            break false;
                        }
                        match fail_responses.compare_exchange_weak(
                            remaining,
                            remaining - 1,
                            Ordering::SeqCst,
                            Ordering::SeqCst,
                        ) {
                            Ok(_) => break true,
                            Err(current) => remaining = current,
                        }
                    }
                };
                let inner = if should_fail {
                    Err(JsonRpcError::internal_error("transient backend failure"))
                } else {
                    Ok(McpResponse::CallTool(CallToolResult::text("pong")))
                };
                Ok(RouterResponse { id: req.id, inner })
            })
        }
    }

    fn req() -> RouterRequest {
        RouterRequest {
            id: RequestId::Number(1),
            inner: McpRequest::CallTool(CallToolParams {
                name: "ping".to_string(),
                arguments: serde_json::json!({}),
                input_responses: None,
                request_state: None,
                meta: None,
                task: None,
            }),
            extensions: Extensions::new(),
        }
    }

    async fn drive(svc: &mut InfallibleService) -> RouterResponse {
        svc.ready()
            .await
            .expect("infallible")
            .call(req())
            .await
            .expect("infallible")
    }

    fn test_breaker(
        minimum_calls: usize,
        wait_in_open: Duration,
        permitted_in_half_open: usize,
    ) -> tower_resilience::circuitbreaker::CircuitBreakerLayer {
        let (layer, _handle) = tower_resilience::circuitbreaker::CircuitBreakerLayer::builder()
            .failure_rate_threshold(0.5)
            .minimum_number_of_calls(minimum_calls)
            // The count-based window must be full before the breaker
            // evaluates; align it with minimum_calls (see #220 for the
            // production-side mapping fix).
            .sliding_window_size(minimum_calls)
            .wait_duration_in_open(wait_in_open)
            .permitted_calls_in_half_open(permitted_in_half_open)
            .name("test-cb")
            .build_with_handle()
            .unwrap();
        layer
    }

    /// Timeout and circuit breaker both apply; timeouts count as failures,
    /// the breaker opens, rejects without reaching the backend, and closes
    /// again through half-open probes once the fault clears.
    #[tokio::test]
    async fn timeout_and_breaker_compose_and_breaker_trips() {
        let (backend, hits, slow, _fail) = FlakyBackend::new();
        slow.store(true, Ordering::SeqCst);

        let mut mw = BackendMiddlewareLayer::default();
        mw.stage("timeout", TimeoutLayer::new(Duration::from_millis(10)));
        mw.stage(
            "circuit_breaker",
            test_breaker(4, Duration::from_millis(200), 2),
        );

        let mut svc = mw.layer(backend);

        for i in 1..=4 {
            let resp = drive(&mut svc).await;
            assert!(resp.inner.is_err(), "call {i} should time out");
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "all four calls reach the backend"
        );

        let resp = drive(&mut svc).await;
        assert!(resp.inner.is_err(), "open breaker rejects");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "rejected call must not reach the backend"
        );

        tokio::time::sleep(Duration::from_millis(300)).await;
        slow.store(false, Ordering::SeqCst);
        for i in 1..=3 {
            let resp = drive(&mut svc).await;
            assert!(resp.inner.is_ok(), "recovered call {i} succeeds");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 7);
    }

    /// Retry (Infallible zone) and timeout (BoxError zone) coexist: the
    /// retry policy absorbs transient response-plane failures while the
    /// timeout stays armed above it.
    #[tokio::test]
    async fn retry_and_timeout_compose() {
        let (backend, hits, _slow, fail) = FlakyBackend::new();
        fail.store(2, Ordering::SeqCst);

        let cfg = crate::config::RetryConfig {
            max_retries: 3,
            initial_backoff_ms: 1,
            max_backoff_ms: 5,
            budget_percent: None,
            min_retries_per_sec: 10,
        };
        let mut mw = BackendMiddlewareLayer {
            retry: Some(crate::retry::build_retry_layer(&cfg, "test")),
            ..Default::default()
        };
        mw.stage("timeout", TimeoutLayer::new(Duration::from_millis(500)));

        let mut svc = mw.layer(backend);

        let resp = drive(&mut svc).await;
        assert!(resp.inner.is_ok(), "retries absorb the transient failures");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            3,
            "two failures plus the successful attempt"
        );
    }

    async fn drive_recorded(
        svc: &mut InfallibleService,
    ) -> (RouterResponse, crate::diagnostics::CallRecord) {
        let record = crate::diagnostics::CallRecord::for_test();
        let mut request = req();
        request.extensions.insert(record.clone());
        let response = svc
            .ready()
            .await
            .expect("infallible")
            .call(request)
            .await
            .expect("infallible");
        (response, record)
    }

    fn named(mut mw: BackendMiddlewareLayer) -> BackendMiddlewareLayer {
        mw.backend = "api".into();
        mw.label = "api".into();
        mw
    }

    #[tokio::test]
    async fn attempts_record_retries_with_their_outcomes() {
        let (backend, _hits, _slow, fail) = FlakyBackend::new();
        fail.store(2, Ordering::SeqCst);
        let cfg = crate::config::RetryConfig {
            max_retries: 3,
            initial_backoff_ms: 1,
            max_backoff_ms: 5,
            budget_percent: None,
            min_retries_per_sec: 10,
        };
        let mut svc = named(BackendMiddlewareLayer {
            retry: Some(crate::retry::build_retry_layer(&cfg, "test")),
            ..Default::default()
        })
        .layer(backend);
        let (response, record) = drive_recorded(&mut svc).await;
        assert!(response.inner.is_ok());
        let attempts = record.attempts();
        let kinds: Vec<_> = attempts.iter().map(|a| a.kind).collect();
        let outcomes: Vec<_> = attempts.iter().map(|a| a.outcome).collect();
        assert_eq!(kinds, ["primary", "retry", "retry"]);
        assert_eq!(outcomes, ["server_error", "server_error", "success"]);
        assert!(attempts.iter().all(|a| a.backend == "api"));
        let summary = record.summary();
        assert_eq!(summary.attempts, 3);
        assert_eq!(summary.served_by.as_deref(), Some("api"));
        assert_eq!(summary.rejected_by, None);
    }

    #[tokio::test]
    async fn attempts_name_the_local_limit_that_stopped_them() {
        // A timeout drops the attempt in flight.
        let (backend, _hits, slow, _fail) = FlakyBackend::new();
        slow.store(true, Ordering::SeqCst);
        let mut mw = named(BackendMiddlewareLayer::default());
        mw.stage("timeout", TimeoutLayer::new(Duration::from_millis(10)));
        let mut svc = mw.layer(backend);
        let (response, record) = drive_recorded(&mut svc).await;
        assert!(response.inner.is_err());
        let attempts = record.attempts();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].outcome, "timed_out");
        assert_eq!(attempts[0].rejected_by, Some("timeout"));
        assert_eq!(record.summary().rejected_by, Some("timeout"));

        // Timeouts open the breaker, which then rejects before the transport.
        let (backend, hits, slow, _fail) = FlakyBackend::new();
        slow.store(true, Ordering::SeqCst);
        let mut mw = named(BackendMiddlewareLayer::default());
        mw.stage("timeout", TimeoutLayer::new(Duration::from_millis(10)));
        mw.stage(
            "circuit_breaker",
            test_breaker(2, Duration::from_secs(60), 1),
        );
        let mut svc = mw.layer(backend);
        for _ in 0..2 {
            drive(&mut svc).await;
        }
        let before = hits.load(Ordering::SeqCst);
        let (response, record) = drive_recorded(&mut svc).await;
        assert!(response.inner.is_err());
        assert_eq!(hits.load(Ordering::SeqCst), before, "the breaker is open");
        let attempts = record.attempts();
        assert_eq!(attempts.len(), 1);
        assert_eq!(attempts[0].outcome, "rejected");
        assert_eq!(attempts[0].rejected_by, Some("circuit_breaker"));
        let summary = record.summary();
        assert_eq!(summary.rejected_by, Some("circuit_breaker"));
        assert_eq!(summary.served_by.as_deref(), Some("api"));
    }

    #[tokio::test]
    async fn hedge_copies_are_recorded_and_losers_cancelled() {
        let (backend, _hits, slow, _fail) = FlakyBackend::new();
        slow.store(true, Ordering::SeqCst);
        let hedge = tower_resilience::hedge::HedgeLayer::builder()
            .delay(Duration::from_millis(5))
            .max_hedged_attempts(2)
            .build();
        let mut svc = named(BackendMiddlewareLayer {
            hedge: Some(hedge),
            ..Default::default()
        })
        .layer(backend);
        let (response, record) = drive_recorded(&mut svc).await;
        assert!(response.inner.is_ok());
        let attempts = record.attempts();
        let mut kinds: Vec<_> = attempts.iter().map(|a| a.kind).collect();
        kinds.sort();
        assert_eq!(kinds, ["hedge", "primary"]);
        assert!(attempts.iter().any(|a| a.outcome == "success"));
        assert!(attempts.iter().any(|a| a.outcome == "cancelled"));
    }

    /// The empty layer is the identity.
    #[tokio::test]
    async fn empty_middleware_layer_is_identity() {
        let (backend, hits, _slow, _fail) = FlakyBackend::new();
        let mw = BackendMiddlewareLayer::default();

        let mut svc = mw.layer(backend);
        let resp = drive(&mut svc).await;
        assert!(resp.inner.is_ok());
        assert_eq!(hits.load(Ordering::SeqCst), 1);
    }

    /// Regression for #220: a breaker built through the production config
    /// mapping opens after exactly `minimum_calls` failing calls, not after
    /// the tower-resilience default 100-call window fills.
    #[tokio::test]
    async fn config_mapped_breaker_opens_at_minimum_calls() {
        let (backend, hits, slow, _fail) = FlakyBackend::new();
        slow.store(true, Ordering::SeqCst);

        let cfg = crate::config::CircuitBreakerConfig {
            failure_rate_threshold: 0.5,
            minimum_calls: 4,
            wait_duration_seconds: 60,
            permitted_calls_in_half_open: 1,
        };
        let (breaker, _handle) = build_breaker_layer(&cfg, "test").unwrap();

        let mut mw = BackendMiddlewareLayer::default();
        mw.stage("timeout", TimeoutLayer::new(Duration::from_millis(10)));
        mw.stage("circuit_breaker", breaker);

        let mut svc = mw.layer(backend);

        for i in 1..=4 {
            let resp = drive(&mut svc).await;
            assert!(resp.inner.is_err(), "call {i} should time out");
        }
        assert_eq!(hits.load(Ordering::SeqCst), 4);

        let resp = drive(&mut svc).await;
        assert!(resp.inner.is_err(), "open breaker rejects");
        assert_eq!(
            hits.load(Ordering::SeqCst),
            4,
            "rejected call must not reach the backend"
        );
    }
    #[tokio::test]
    async fn administrative_and_data_requests_share_the_global_rate_limit() {
        let counter = Arc::new(AtomicUsize::new(0));
        let hits = counter.clone();
        let data = tower_mcp::McpRouter::new().tool(
            tower_mcp::ToolBuilder::new("ping")
                .handler(move |_: serde_json::Value| {
                    hits.fetch_add(1, Ordering::SeqCst);
                    async { Ok(CallToolResult::text("pong")) }
                })
                .build(),
        );
        let management = tower_mcp::McpRouter::new().tool(
            tower_mcp::ToolBuilder::new("config")
                .handler(|_: serde_json::Value| async {
                    Ok(CallToolResult::text("private diagnostic"))
                })
                .build(),
        );
        let proxy = McpProxy::builder("rate-test", "1")
            .separator("/")
            .backend("api", tower_mcp::client::ChannelTransport::new(data))
            .await
            .backend(
                "proxy",
                tower_mcp::client::ChannelTransport::new(management),
            )
            .await
            .build_strict()
            .await
            .unwrap();
        let config = ProxyConfig::parse("[proxy]\nname='rate-test'\n[proxy.listen]\n[proxy.rate_limit]\nrequests=1\nperiod_seconds=60\n[[backends]]\nname='api'\ntransport='stdio'\ncommand='fixture'\n").unwrap();
        let (service, _) = build_middleware_stack(
            &config,
            proxy,
            #[cfg(feature = "discovery")]
            None,
        )
        .unwrap();
        let mut extensions = Extensions::new();
        extensions.insert(crate::management::Identity::Management);
        let response = service
            .clone()
            .oneshot(RouterRequest {
                id: RequestId::Number(1),
                inner: McpRequest::CallTool(
                    serde_json::from_value(
                        serde_json::json!({"name":"proxy/config","arguments":{}}),
                    )
                    .unwrap(),
                ),
                extensions,
            })
            .await
            .unwrap();
        assert!(response.inner.is_ok());
        let response = tokio::time::timeout(
            Duration::from_secs(2),
            service.oneshot(RouterRequest {
                id: RequestId::Number(2),
                inner: McpRequest::CallTool(
                    serde_json::from_value(serde_json::json!({"name":"api/ping","arguments":{}}))
                        .unwrap(),
                ),
                extensions: Extensions::new(),
            }),
        )
        .await
        .expect("rate limit rejection must be bounded")
        .unwrap();
        assert!(response.inner.is_err());
        assert_eq!(counter.load(Ordering::SeqCst), 0);
    }
}

#[cfg(test)]
mod http_transport_tests {
    //! Regression tests for #245: an HTTP backend's configured timeout must
    //! reach the transport, whose own `request_timeout` otherwise caps every
    //! request at 30 seconds.

    use super::*;

    fn backend(toml_src: &str) -> BackendConfig {
        // Parse from TOML so every unrelated field gets its default.
        toml::from_str(toml_src).unwrap()
    }

    #[test]
    fn configured_timeout_reaches_the_transport() {
        let backend = backend(
            r#"
            name = "api"
            transport = "http"
            url = "http://localhost:8080"

            [timeout]
            seconds = 900
            "#,
        );

        let config = http_client_config(&backend);
        assert_eq!(config.request_timeout, Duration::from_secs(900));
    }

    #[test]
    fn no_configured_timeout_keeps_the_transport_default() {
        let backend = backend(
            r#"
            name = "api"
            transport = "http"
            url = "http://localhost:8080"
            "#,
        );

        let config = http_client_config(&backend);
        assert_eq!(config.request_timeout, Duration::from_secs(30));
    }

    #[tokio::test]
    async fn transport_builds_with_timeout_and_bearer_token() {
        let backend = backend(
            r#"
            name = "api"
            transport = "http"
            url = "http://localhost:8080"
            bearer_token = "sk-test"

            [timeout]
            seconds = 120
            "#,
        );

        // Construction only; no request is made.
        let _transport = build_http_transport(backend.url.as_deref().unwrap(), &backend);
    }
}
