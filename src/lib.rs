//! Config-driven MCP reverse proxy with auth, resilience middleware, and observability.
//!
//! Aggregates multiple MCP backends behind a single HTTP endpoint with namespace
//! isolation, per-backend middleware, and a comprehensive admin API. Built on
//! [tower-mcp](https://docs.rs/tower-mcp) and the [tower](https://docs.rs/tower) ecosystem.
//!
//! # Quick Start
//!
//! ## From a config file
//!
//! ```rust,no_run
//! use mcp_proxy::{Proxy, ProxyConfig};
//!
//! # async fn example() -> anyhow::Result<()> {
//! let config = ProxyConfig::load("proxy.toml".as_ref())?;
//! let proxy = Proxy::from_config(config).await?;
//! proxy.serve().await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Programmatic builder
//!
//! ```rust,no_run
//! use mcp_proxy::ProxyBuilder;
//!
//! # async fn example() -> anyhow::Result<()> {
//! let proxy = ProxyBuilder::new("my-proxy")
//!     .listen("0.0.0.0", 9090)
//!     .http_backend("api", "http://api:8080")
//!     .timeout(30)
//!     .rate_limit(100, 1)
//!     .stdio_backend("files", "npx", &["-y", "@modelcontextprotocol/server-filesystem"])
//!     .build()
//!     .await?;
//!
//! proxy.serve().await?;
//! # Ok(())
//! # }
//! ```
//!
//! ## Embed in an existing axum app
//!
//! ```rust,no_run
//! use mcp_proxy::{Proxy, ProxyConfig};
//!
//! # async fn example() -> anyhow::Result<()> {
//! let config = ProxyConfig::load("proxy.toml".as_ref())?;
//! let proxy = Proxy::from_config(config).await?;
//! let (router, session_handle) = proxy.into_router();
//! // Mount `router` in your axum app
//! # Ok(())
//! # }
//! ```
//!
//! # Backend Transports
//!
//! | Transport | Config | Use Case |
//! |-----------|--------|----------|
//! | `stdio` | `command`, `args`, `env` | Local subprocess (npx, python, etc.) |
//! | `http` | `url`, `bearer_token`, `headers` | Remote HTTP+SSE MCP server |
//! | `websocket` | `url`, `bearer_token`, `headers` | Remote WebSocket MCP server |
//!
//! Backends are namespaced: a backend named `"files"` exposes tools as
//! `files/read_file`, `files/write_file`, etc.
//!
//! # Per-Backend Middleware
//!
//! Each backend can independently configure:
//!
//! - **Timeout** -- per-request deadline
//! - **Circuit breaker** -- failure-rate based with observable state handles
//! - **Rate limit** -- request volume caps
//! - **Retry** -- exponential backoff with budget control
//! - **Hedging** -- parallel requests for tail latency reduction
//! - **Outlier detection** -- passive health tracking with ejection
//! - **Response caching** -- per-backend TTL with memory, Redis, or SQLite backends
//! - **Argument injection** -- merge default args into tool calls
//! - **Parameter overrides** -- hide or rename tool parameters
//! - **Capability filtering** -- allowlist/denylist tools, resources, prompts
//!   (glob patterns and `re:` regex support)
//! - **Annotation filtering** -- hide destructive tools, read-only-only mode
//!
//! Middleware shares the [`outcome`] policy: tool `isError` results are never
//! cached and do not trigger ordinary retries or backend-health failures.
//! Configured hedges seek successful alternatives to tool/server failures;
//! metrics and request logs distinguish bounded outcome classes.
//!
//! # Middleware order
//!
//! This is the authoritative configured **request** order (outermost first).
//! Optional layers run only when enabled. Responses unwind in reverse order.
//!
//! ```text
//! HTTP spans -> Auth (axum) -> MCP spans -> Metrics -> Global Rate Limit
//!   -> Audit -> Access Log -> Management Dispatch -> Ordinary Guard
//!   -> Search Invocation -> Discovery -> Token Validation -> RBAC -> Bearer Scoping
//!   -> Composite -> Alias -> Search Mode Filter -> Capability Filter
//!   -> Validation -> Coalesce -> Cache -> Parameter Overrides -> Inject Args
//!   -> Mirror -> Failover -> Canary -> Locked Args -> Backend Management Guard
//!   -> McpProxy
//!
//! Per backend:
//! Outlier Detection -> CatchError -> Circuit Breaker -> Timeout -> Rate Limit
//!   -> Concurrency Limit -> Hedge -> Retry -> Backend
//! ```
//!
//! Management branches at Management Dispatch to an admin-only guard around the
//! raw proxy, sharing the incoming rate limit, audit/access records and metrics,
//! while bypassing data-plane policy/transforms/caches. Ordinary requests cannot
//! use that branch. Search Invocation resolves the public target before caller
//! authorization. Discovery answers `proxy/search_tools` and `proxy/get_tool`
//! from a catalog of the public tool list (the stack below caller policy),
//! limited to what the caller's own `tools/list` returns through policy.
//! Composite targets independently re-enter caller policy and
//! the ordinary stack below composite expansion; nested expansion is unsupported.
//!
//! Aliases map public request names to backend names before capability filtering;
//! filtering uses original backend names. On responses, filtering removes hidden
//! capabilities before aliases rename the surviving entries for callers. Caller
//! policy uses public names. Validation checks arguments after caller policy and
//! name translation, before coalescing/caching and backend argument injection.
//! Parameter overrides and argument injection run before mirror, failover, and
//! canary routing, so their rules are chosen by the namespace the client called
//! and apply to whichever backend serves the call. Rerouted requests keep the
//! original extensions; the mirrored copy gets its own request context so client
//! cancellation does not reach it. Locked arguments run last and use the
//! namespace the request is sent to, with derived backends inheriting the
//! primary's locks.
//! Raw [`Proxy::mcp_proxy`] access bypasses this configured stack and HTTP auth;
//! embedders serving it must supply their own complete policy boundary.
//!
//! # Traffic Routing
//!
//! - **Failover** -- N-way priority chains with automatic fallback
//! - **Canary routing** -- weight-based traffic splitting
//! - **Traffic mirroring** -- fire-and-forget shadow traffic
//! - **Composite tools** -- fan-out a single call to multiple backends
//! - **Tool aliasing** -- rename tools across backends
//!
//! # Authentication
//!
//! Three auth modes, configured via `[auth]`:
//!
//! - **Bearer tokens** -- simple static tokens with optional per-token tool scoping
//! - **JWT/JWKS** -- validate JWTs via remote JWKS endpoint with RBAC role mapping
//! - **OAuth 2.1** -- auto-discovery (RFC 8414), token introspection (RFC 7662),
//!   JWT+introspection fallback
//!
//! Backend credentials are configured separately. Inbound tokens are never
//! forwarded; `forward_auth = true` is rejected. See [backend authentication and
//! migration](config#backend-authentication-and-migration) for identity, cache
//! and redirect boundaries.
//!
//! # Admin API
//!
//! REST API at `/admin/` for monitoring and management:
//!
//! - Backend health, history, and circuit breaker states
//! - Session listing and termination
//! - Cache stats and clearing
//! - Config viewing, validation, and updates
//! - Prometheus metrics and OpenAPI spec
//! - Dedicated management credential (`security.admin_token`); absent means disabled
//!
//! # Tool Discovery
//!
//! When `tool_discovery = true`, BM25 full-text search indexes all backend tools
//! and exposes `proxy/search_tools`, `proxy/get_tool`, `proxy/similar_tools`, and
//! `proxy/tool_categories` for finding tools across large deployments.
//!
//! Set `tool_exposure = "search"` to hide individual tools from listing and expose
//! only meta-tools, scaling to hundreds of backends. Search for a tool, pass its
//! returned ID to `proxy/get_tool` for the complete description and input schema,
//! then invoke it through `proxy/call_tool`.
//!
//! # Agent Skills
//!
//! MCP prompts following the [agentskills.io](https://agentskills.io) specification
//! for agent-assisted proxy management: setup, auth configuration, resilience tuning,
//! config validation, diagnostics, and status reporting.
//!
//! # Config Formats
//!
//! - **TOML** (default): `proxy.toml`
//! - **YAML** (`yaml` feature): `proxy.yaml` / `proxy.yml`
//! - **`.mcp.json`**: `mcp-proxy --from-mcp-json .mcp.json` for zero-config mode
//!
//! # Hot Reload
//!
//! The CLI uses `hot_reload = true` to watch its config file. Library applications
//! call [`Proxy::enable_hot_reload`]. Plain, unreferenced backends can be added,
//! removed or reconnected, and discovery indexes are re-indexed. A reconnected
//! backend is initialized before it takes over, so a failure keeps the previous
//! one serving; failed backends are retried with capped backoff. While the
//! watcher runs, the file owns the backend names it declares, and management
//! changes to those names are rejected. The event wait is
//! asynchronous so reloaded stdio, HTTP and WebSocket drivers keep progressing.
//!
//! `Proxy` owns one watcher; repeated enable calls keep the original watcher.
//! [`Proxy::into_router`] transfers ownership to the router and its clones.
//! Dropping the final owner cancels watching and stops the reload runtime;
//! standalone serving joins it after requests drain. Low-level
//! [`reload::spawn_config_watcher`] callers must retain the returned
//! [`reload::ConfigWatcher`] until finished with reloaded backends and can await
//! [`reload::ConfigWatcher::shutdown`] for explicit joined cleanup.
//! Global/auth changes, all backend policy changes, and mutation of policy-bearing
//! or routing/composite-referenced backends require reconstruction/restart.
//! Unsupported revisions are rejected before any mutation. Management config
//! endpoints report restart-required or pending outcomes explicitly; authenticated
//! `/admin/config/status` reports the last reload attempt without credentials.
//!
//! # Shutdown and Embedding
//!
//! Standalone serving enforces `proxy.shutdown_timeout_seconds` (default 30)
//! as an HTTP drain limit after SIGTERM/SIGINT. Short requests finish; at the
//! deadline owned connection and HTTP/2 stream tasks are cancelled, including
//! pending tools and SSE. Managed transports then close concurrently (250 ms
//! bound each); stdio children get 100 ms after EOF, then are killed and reaped
//! with another 100 ms wait. Only the direct child is managed, not descendants
//! launched in independent process groups. Health/reload workers are joined.
//!
//! Proxy/router/retained [`ShutdownHandle`] clones share resource ownership.
//! Last-owner drop cancels without waiting. For explicit joined cleanup, retain
//! a handle before embedding, stop accepting and drain the host's requests, then:
//!
//! ```rust,no_run
//! # async fn example(proxy: mcp_proxy::Proxy) -> anyhow::Result<()> {
//! let shutdown = proxy.shutdown_handle();
//! let (_router, _sessions) = proxy.into_router();
//! // Host serves the router and later stops/drains its requests.
//! shutdown.shutdown().await?;
//! # Ok(())
//! # }
//! ```
//!
//! [`Proxy::shutdown`] also cleans up without embedding. Shutdown closes MCP
//! sessions and managed backends, joins workers, and returns HTTP 503 for new
//! requests through retained proxy routers. It is idempotent across handles;
//! the host retains ownership of its own listener and other routes. Cleanup
//! requires an active Tokio runtime. Aborted operations are not replayed and
//! remote side effects cannot be undone. Failed/cancelled construction also
//! closes created transports. Retain an owner while using raw `mcp_proxy()`
//! clones; transports added directly through that trusted upstream API bypass
//! managed registration and remain the caller's responsibility.
//!
//! Low-level [`admin::spawn_health_checker`] now returns `(AdminState,
//! HealthChecker)`: retain the handle or checking stops, and await its shutdown
//! method for joined cleanup. Health-check and initialization timeouts are
//! independent of shutdown cancellation.
//!
//! # Multiple replicas and sessions
//!
//! The default Streamable HTTP protocol (2025-11-25) stores each initialized
//! session in **one proxy process**. All its POST, GET/SSE and DELETE requests
//! must reach that process, including requests on new TCP connections. A shared
//! Redis response cache does not share sessions, subscriptions, in-flight calls,
//! cancellation state, backend connections or management state. Configure every
//! replica with the same public authentication/resource identity and policies;
//! affinity is routing, never authentication or permission to reuse a session.
//!
//! The Helm chart keeps one replica by default and enables Service `ClientIP`
//! affinity with a 10,800-second timeout. For direct Service traffic with a stable
//! source IP, a two-replica configuration is:
//!
//! ```text
//! replicaCount: 2
//! service:
//!   sessionAffinity: ClientIP
//!   sessionAffinityTimeoutSeconds: 10800
//! ```
//!
//! This requires the Service to see a consistent source address and traffic to
//! pass through its affinity implementation. An ingress controller may route
//! directly to pod endpoints, bypassing Service affinity. Configure and verify
//! affinity at that controller instead; setting Service affinity alone is not
//! enough. Source NAT, a changing client IP, multiple ingress egress IPs, affinity
//! expiry and endpoint membership changes can move a session. Many clients
//! behind one NAT share an affinity bucket, concentrating load. Cookie-based
//! affinity additionally requires the MCP client to retain/send the cookie;
//! do not assume all MCP clients do. Hashing only `Mcp-Session-Id` cannot route
//! the initial request, whose session ID does not yet exist.
//!
//! [The NGINX example](https://github.com/joshrotenberg/mcp-proxy/blob/main/examples/nginx-session-affinity.conf)
//! supplies an executable two-instance source-IP routing model: adapt the listen
//! and upstream addresses, run the replicas on ports 8081/8082, and expose the
//! balancer on 8080. It preserves Host/auth/session headers and SSE, uses HTTP/1.1,
//! disables response buffering/cache and upstream retries, and sets explicit
//! stream timeouts. Add TLS/public-endpoint policy for your deployment. NGINX
//! `ip_hash` uses the first three IPv4 octets (full IPv6 address); it can concentrate
//! even more clients than Kubernetes ClientIP affinity. Keep the visible source
//! stable at every balancer; neither model promises even per-session distribution.
//!
//! **Rollouts, scale-in and pod loss destroy session ownership.** Keep readiness
//! probes enabled, allow connection draining, and set the pod termination grace
//! period above `proxy.shutdown_timeout_seconds` plus cleanup time. A surviving
//! replica does not inherit the retired process's sessions. A call to an
//! unreachable owner can fail at the transport/balancer (for example HTTP 502);
//! a stale ID delivered to another proxy returns HTTP 404 with JSON-RPC
//! `-32005`, and a request missing a required session ID returns HTTP 400.
//! Spec clients reinitialize on 404. Removal of unhealthy
//! endpoints restores reachability, not the lost session. Changing the affinity
//! timeout or restarting a balancer may also require reinitialization.
//!
//! On ownership loss, authenticate and initialize a **new** session, send the
//! initialized notification, rediscover tools and restore subscriptions/application
//! state as needed. Do not transparently replay a tool call after an ambiguous
//! failure: the old process/backend may have executed it before disconnecting.
//! Reconcile its result or use an application-level idempotency contract before
//! explicitly retrying. Proxy backend failover/retries do not migrate frontend
//! sessions. Keep a single replica if the deployment cannot provide this routing
//! and client recovery contract; HPA alone does not make sessions portable.
//!
//! `tests/replica_sessions.rs` runs the example with real NGINX and two configured
//! CLI processes, proving full sessions across new connections and no replay after
//! graceful/abrupt owner loss, followed by fresh initialization on the survivor.
//! Helm tests verify the Service affinity fields and timeout bounds. These are
//! local routing/application tests, not a Kubernetes controller or ingress
//! conformance test. Validate the actual controller, network path and client
//! during deployment. Shared/stateless session scaling, including the experimental
//! `protocol-2026-07-28` mode, is separate work; this guide makes no portability
//! claim for that feature. The optional modern protocol uses per-request metadata
//! and matching HTTP method/name headers without initialization or a frontend
//! session. Requesting it in legacy initialization still selects the proxy's
//! `2025-11-25` baseline. See the protocol coverage matrix in the repository's
//! `CONTRIBUTING.md` for configured library/CLI and feature-negative checks.
//!
//! # Feature Flags
//!
//! | Feature | Default | Description |
//! |---------|---------|-------------|
//! | `otel` | Yes | OpenTelemetry tracing export |
//! | `metrics` | Yes | Prometheus metrics at `/admin/metrics` |
//! | `oauth` | Yes | JWT/JWKS auth, OAuth 2.1, bearer scoping, RBAC |
//! | `openapi` | Yes | OpenAPI spec at `/admin/openapi.json` |
//! | `websocket` | Yes | WebSocket backend transport |
//! | `discovery` | Yes | BM25 tool discovery via jpx-engine |
//! | `yaml` | Yes | YAML config format support |
//! | `skills` | Yes | agentskills.io management prompts |
//! | `redis-cache` | No | Redis cache backend |
//! | `sqlite-cache` | No | SQLite cache backend |
//! | `protocol-2026-07-28` | No | Released MCP 2026-07-28 protocol support |
//!
//! Minimal build: `cargo install mcp-proxy --no-default-features`
//!
//! # Telemetry ownership
//!
//! See [`telemetry`] for request spans, OTLP HTTP endpoints, explicit CLI/host
//! provider shutdown and per-proxy/shared metrics ownership. Configured proxies
//! never install process-global metrics or tracing providers. The CLI installs
//! one subscriber and flushes its owned provider after proxy shutdown.
//!
//! # Request logging
//!
//! Configured audit/access middleware emits INFO completion events on
//! `mcp::audit` and `mcp::access`. The CLI enables each target independently of
//! application verbosity. Embedded users must enable them in their subscriber.
//! Records omit arguments, credential headers and response/error bodies while
//! retaining target identifiers. HTTP authentication rejections happen outside
//! this middleware; caller attribution is not provided.
//!
//! # Performance
//!
//! Optional request coalescing bounds active keys, followers and whole-group
//! lifetime through [`config::CoalesceConfig`]. Cancellation wakes followers;
//! interrupted tool calls are not replayed automatically. The default group
//! deadline is 300 seconds, including backend readiness.
//!
//! See the [benchmark methodology and historical results](https://github.com/joshrotenberg/mcp-proxy/blob/main/docs/benchmarks.md).
//! These are workload/version-specific measurements, not current production
//! latency guarantees; representative benchmark composition is tracked in #296.

#![warn(missing_docs)]

pub mod access_log;
pub mod admin;
pub mod admin_tools;
pub mod alias;
mod audit;
#[cfg(feature = "oauth")]
pub mod bearer_scope;
pub mod builder;
pub mod cache;
pub mod canary;
pub mod coalesce;
pub mod composite;
pub mod config;
mod config_env;
mod config_validation;
mod config_view;
mod diagnostics;
#[cfg(feature = "discovery")]
pub mod discovery;
pub mod execution;
pub mod failover;
pub mod filter;
pub mod inject;
#[cfg(feature = "oauth")]
pub mod introspection;
mod invocation;
pub mod locked_args;
mod management;
pub mod mcp_json;
#[cfg(feature = "metrics")]
pub mod metrics;
pub mod mirror;
pub mod outcome;
pub mod outlier;
pub mod param_override;
#[cfg(feature = "oauth")]
pub mod rbac;
pub mod reload;
mod reload_policy;
pub mod retry;
#[cfg(feature = "skills")]
pub mod skills;
pub mod telemetry;
#[cfg(feature = "oauth")]
pub mod token;
pub mod validation;
#[cfg(feature = "wasm")]
mod wasm;
#[cfg(feature = "websocket")]
pub mod ws_transport;

#[cfg(test)]
mod test_util;

mod lifecycle;
mod proxy;
mod server;

pub use builder::ProxyBuilder;
pub use config::ProxyConfig;
pub use lifecycle::ShutdownHandle;
pub use proxy::Proxy;
