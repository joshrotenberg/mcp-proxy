//! Proxy configuration types and parsing.
//!
//! All proxy behavior is driven by [`ProxyConfig`], typically loaded from a TOML
//! file via [`ProxyConfig::load()`]. Each TOML fence below declares whether it is
//! complete or a fragment, its checked composition context and required features.
//! Append fragments to their context in the stated order; do not combine alternatives.
//! The [fragment inventory](https://github.com/joshrotenberg/mcp-proxy/blob/main/docs/configuration-fragments.md)
//! explains the offline checks and their runtime limits. For complete operator
//! recipes, see [the documentation map](https://github.com/joshrotenberg/mcp-proxy/blob/main/docs/README.md).
//! YAML is also supported when the `yaml` feature
//! is enabled. The config can also be built programmatically via [`crate::ProxyBuilder`].
//!
//! # Config Structure
//!
//! Complete configuration (no optional features required).
//!
//! <!-- doc-config: complete features=none -->
//! ```toml
//! [proxy]                    # Core settings
//! name = "my-proxy"
//! [proxy.listen]
//! host = "127.0.0.1"
//! port = 8080
//! [[backends]]               # Backend MCP server
//! name = "api"
//! transport = "http"
//! url = "http://127.0.0.1:9000/mcp"
//! [auth]                     # Caller authentication
//! type = "bearer"
//! tokens = ["${TOKEN}"]
//! [performance]              # Request coalescing is opt-in for safe workloads
//! coalesce_requests = false
//! [security]                 # Dedicated management authority
//! admin_token = "${ADMIN_TOKEN}"
//! [cache]                    # Store used by configured backend caches
//! backend = "memory"
//! [observability]            # Logging, metrics, tracing defaults
//! [[composite_tools]]        # Fan-out, with an explicit backend namespace
//! name = "search_all"
//! description = "Search the API"
//! tools = ["api/search"]
//! strategy = "parallel"
//! ```
//!
//! # Proxy Settings
//!
//! Configuration fragment: append this block after [backend.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/backend.toml).
//! Required features: `discovery`.
//! The import also needs an adjacent `.mcp.json`; the check uses
//! [this import fixture](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/import.mcp.json).
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/backend.toml features=discovery import=tests/fixtures/documentation/import.mcp.json -->
//! ```toml
//! [proxy]
//! name = "my-proxy"              # Proxy name in MCP server info
//! version = "1.0.0"              # Version string (default: "0.1.0")
//! separator = "/"                # Namespace separator (default: "/")
//! hot_reload = true              # Watch config file for changes
//! tool_discovery = true          # Enable BM25 search (adds proxy/search_tools)
//! tool_exposure = "search"       # "direct" (default) or "search" (meta-tools only)
//! shutdown_timeout_seconds = 30  # Graceful shutdown timeout
//! import_backends = ".mcp.json"  # Import backends from Claude/Cursor config
//!
//! [proxy.listen]
//! host = "0.0.0.0"
//! port = 8080
//!
//! [proxy.rate_limit]             # Global rate limit (all backends)
//! requests = 1000
//! period_seconds = 1
//! ```
//!
//! # Backend Configuration
//!
//! Each backend is an MCP server the proxy routes to. The `name` becomes the
//! namespace prefix for all tools/resources/prompts from that backend.
//!
//! ## Transports
//!
//! Configuration fragment: append this block after [proxy.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/proxy.toml).
//! Required features: `websocket`.
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/proxy.toml features=websocket -->
//! ```toml
//! # Subprocess (stdin/stdout)
//! [[backends]]
//! name = "files"
//! transport = "stdio"
//! command = "npx"
//! args = ["-y", "@modelcontextprotocol/server-filesystem", "/tmp"]
//! [backends.env]
//! NODE_ENV = "production"
//!
//! # Remote HTTP server
//! [[backends]]
//! name = "api"
//! transport = "http"
//! url = "http://mcp-server:8080"
//! bearer_token = "${API_TOKEN}"    # ${VAR} syntax for env vars
//! headers = { "X-API-Key" = "${API_KEY}", "X-Tenant" = "acme" }  # custom outbound headers
//! forward_auth = false             # Optional; true is unsupported and rejected
//!
//! # WebSocket server
//! [[backends]]
//! name = "ws"
//! transport = "websocket"
//! url = "wss://mcp.example.com/ws"
//! ```
//!
//! ## Backend authentication and migration
//!
//! Inbound bearer/JWT/OAuth credentials authenticate the caller to this proxy;
//! they are never delegated to a backend. All transports and feature builds reject
//! `forward_auth = true` during configuration preparation, before connecting or
//! spawning any backend. Older versions accepted it but did not forward a token.
//! Remove that setting or set it to false. HTTP and WebSocket peers use only their
//! configured `bearer_token` or explicit `Authorization` header (which takes
//! precedence), independent of the caller. Without either, no Authorization
//! header is added. Use a least-privilege backend-specific credential, not a proxy
//! inbound credential. Stdio credentials remain explicit process environment data.
//!
//! HTTP follows same-origin redirects only (same scheme, host and effective port,
//! at most ten hops); cross-origin redirects and HTTPS downgrades are rejected.
//! WebSocket upgrades do not follow redirects. Credentials must be safe for all
//! paths on the configured origin. Configure a trusted final destination directly.
//!
//! Sessions remain bound to the verified inbound identity: switching identities
//! requires a new session. Backend sessions, coalescing and response caches still
//! operate under a fixed backend identity, with no per-caller identity partition.
//! Cache only results safe to share with all authorized callers of a tool; disable
//! caching/coalescing where responses require caller-specific isolation. Raw-token
//! forwarding, token exchange, trust/audience policy and preservation of delegated
//! identity through canary/failover/mirror routing are unsupported. A future
//! delegation feature must define these boundaries and isolate backend sessions,
//! caches and in-flight work before it can be enabled.
//!
//! ## Per-Backend Middleware
//!
//! All middleware is optional and configured per-backend:
//!
//! Configuration fragment: append this block after [proxy.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/proxy.toml).
//! No optional features required.
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/proxy.toml features=none -->
//! ```toml
//! [[backends]]
//! name = "api"
//! transport = "http"
//! url = "http://api:8080"
//!
//! # Timeout
//! [backends.timeout]
//! seconds = 30
//!
//! # Circuit breaker (failure-rate based)
//! [backends.circuit_breaker]
//! failure_rate_threshold = 0.5       # Trip at 50% failure rate
//! minimum_calls = 5
//! wait_duration_seconds = 30
//! permitted_calls_in_half_open = 3
//!
//! # Rate limit
//! [backends.rate_limit]
//! requests = 100
//! period_seconds = 1
//!
//! # Retry with exponential backoff
//! [backends.retry]
//! max_retries = 3
//! initial_backoff_ms = 100
//! max_backoff_ms = 5000
//! budget_percent = 20.0              # Retry reservations / original calls per window
//!
//! # Request hedging (tail latency)
//! [backends.hedging]
//! delay_ms = 200
//! max_hedges = 1
//!
//! # Outlier detection (passive health)
//! [backends.outlier_detection]
//! consecutive_errors = 5
//! interval_seconds = 10
//! base_ejection_seconds = 30
//!
//! # Response caching
//! [backends.cache]
//! resource_ttl_seconds = 300
//! tool_ttl_seconds = 60
//! max_entries = 1000
//!
//! # Concurrency limit
//! [backends.concurrency]
//! max_concurrent = 10
//! ```
//!
//! ## Capability Filtering
//!
//! Control which tools, resources, and prompts are exposed:
//!
//! Configuration fragment: append this block after [proxy.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/proxy.toml).
//! No optional features required.
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/proxy.toml features=none -->
//! ```toml
//! [[backends]]
//! name = "files"
//! transport = "stdio"
//! command = "file-server"
//! # Allowlist (mutually exclusive with hide_tools)
//! expose_tools = ["read_file", "list_*", "re:^search_.*$"]
//! ```
//!
//! Alternatively, use a denylist and annotation filters:
//!
//! Configuration fragment: append this block after [proxy.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/proxy.toml).
//! No optional features required.
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/proxy.toml features=none -->
//! ```toml
//! [[backends]]
//! name = "files"
//! transport = "stdio"
//! command = "file-server"
//! hide_tools = ["delete_*", "re:^admin_"]
//! hide_destructive = true    # Hide tools with destructive_hint
//! read_only_only = true      # Only expose read_only_hint tools
//! ```
//!
//! ## Traffic Routing
//!
//! Configuration fragment: append this block after [proxy.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/proxy.toml), then [backend.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/backend.toml).
//! No optional features required.
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/proxy.toml,tests/fixtures/documentation/backend.toml features=none -->
//! ```toml
//! # Failover (priority-ordered chain)
//! [[backends]]
//! name = "api-backup"
//! transport = "http"
//! url = "http://backup:8080"
//! failover_for = "api"
//! priority = 1                   # Lower = tried first
//!
//! # Canary routing (weight-based split)
//! [[backends]]
//! name = "api-v2"
//! transport = "http"
//! url = "http://api-v2:8080"
//! canary_of = "api"
//! weight = 10                    # Relative weight; context primary defaults to 100
//!
//! # Traffic mirroring (shadow, fire-and-forget)
//! [[backends]]
//! name = "api-mirror"
//! transport = "http"
//! url = "http://mirror:8080"
//! mirror_of = "api"
//! mirror_percent = 5
//! ```
//!
//! # Authentication
//!
//! Configuration fragment: append this block after [proxy.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/proxy.toml), then [backend.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/backend.toml).
//! Required features: `oauth`.
//!
//! <!-- doc-config: fragment=tests/fixtures/documentation/proxy.toml,tests/fixtures/documentation/backend.toml features=oauth -->
//! ```toml
//! # Bearer tokens (simple)
//! [auth]
//! type = "bearer"
//! tokens = ["${TOKEN}"]
//!
//! # With per-token scoping
//! [[auth.scoped_tokens]]
//! token = "${READONLY_TOKEN}"
//! allow_tools = ["api/read_*"]
//!
//! ```
//!
//! Alternatively, JWT/JWKS (requires `[security].admin_token` below):
//!
//! Configuration fragment: append this block after [gateway.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/examples/gateway.toml), then [admin.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/admin.toml).
//! Required features: `oauth`.
//!
//! <!-- doc-config: fragment=examples/gateway.toml,tests/fixtures/documentation/admin.toml features=oauth -->
//! ```toml
//! [auth]
//! type = "jwt"
//! issuer = "https://auth.example.com"
//! audience = "https://mcp.example.com/mcp"
//! jwks_uri = "https://auth.example.com/.well-known/jwks.json"
//!
//! ```
//!
//! Alternatively, OAuth auto-discovery (also requires the dedicated admin token):
//!
//! Configuration fragment: append this block after [gateway.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/examples/gateway.toml), then [admin.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/tests/fixtures/documentation/admin.toml).
//! Required features: `oauth`.
//!
//! <!-- doc-config: fragment=examples/gateway.toml,tests/fixtures/documentation/admin.toml features=oauth -->
//! ```toml
//! [auth]
//! type = "oauth"
//! issuer = "https://accounts.google.com"
//! audience = "https://mcp.example.com/mcp"
//! token_validation = "both"      # jwt + introspection fallback
//! client_id = "my-client"
//! client_secret = "${OAUTH_SECRET}"
//! ```
//!
//! # Security
//!
//! Configuration fragment: append this block after [gateway.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/examples/gateway.toml).
//! No optional features required.
//!
//! <!-- doc-config: fragment=examples/gateway.toml features=none -->
//! ```toml
//! [security]
//! max_argument_size = 1048576    # 1MB limit on tool call arguments
//! admin_token = "${ADMIN_TOKEN}" # Dedicated HTTP/MCP management credential
//! ```
//!
//! # Cache Backend
//!
//! Configuration fragment: append this block after [gateway.toml](https://github.com/joshrotenberg/mcp-proxy/blob/main/examples/gateway.toml).
//! Required features: `redis-cache`.
//!
//! <!-- doc-config: fragment=examples/gateway.toml features=redis-cache -->
//! ```toml
//! [cache]
//! backend = "redis"              # "memory" (default), "redis", "sqlite"
//! url = "redis://localhost:6379"
//! prefix = "mcp-proxy:"
//! ```
//!
//! # Preparation, strict fields and limits
//!
//! [`ProxyConfig::parse`], [`ProxyConfig::load`] and YAML parsing validate
//! structure while permitting secret templates. [`ProxyConfig::prepare`] is the
//! shared offline runtime check: validate, resolve required secrets atomically,
//! and revalidate. The CLI (`--check` and startup), [`crate::ProxyBuilder`],
//! [`crate::Proxy::from_config`], reload and management use it before backend
//! processes/connections, auth discovery or cache work. Public-field mutations
//! and direct serde deserialization are rechecked. File loading materializes
//! configured `.mcp.json` imports; callers with a file should use `load` first.
//!
//! Unknown fields are errors in every configuration object, including auth,
//! nested resilience/security and observability settings. Free-form maps such
//! as backend environment, headers, injected arguments and parameter defaults
//! remain data. Fix existing typos instead of relying on ignored fields. Backend
//! names must be nonempty, contain neither whitespace nor the separator, and
//! cannot be `proxy` (reserved for management/discovery).
//! Listen hosts must be IP addresses (bare/bracketed IPv6) or DNS hostnames,
//! without a port; port zero remains available for ephemeral binding.
//! Namespace prefixes cannot overlap, including across multi-character separator
//! boundaries or with internal `proxy` routing. Capability regexes are checked
//! even on hidden canary/failover backends. Duplicate alias sources or targets,
//! ambiguous routing roles/destinations, routing cycles, unknown
//! composite references (backend or built-in `proxy`) and composite namespace
//! collisions are rejected. Nested composite targets are rejected before startup.
//! Actual backend tool existence/schema collisions require runtime discovery;
//! offline checking does not connect to validate them.
//!
//! Timeout, rate-period, shutdown, breaker-wait, outlier interval/ejection and
//! cache TTL settings are limited to 31,536,000 seconds (365 days);
//! hedge delays use the same limit in milliseconds. Timeouts, rate periods,
//! breaker wait and outlier durations must be positive; cache TTL zero disables
//! that cache kind and shutdown timeout zero forces immediate HTTP drain.
//! Allocation/admission counts (rate requests, concurrency, breaker window and
//! half-open calls, cache entries, coalescing entries/waiters) are 1..=1,000,000.
//! Hedges allow 0..=16 additional attempts. Existing retry/coalescing limits
//! still apply; outlier percentages are 0..=100 with a positive error threshold.
//! These bounds prevent overflow/unbounded constructor allocations and apply to
//! parsed and programmatic configs alike. Reduce values outside these limits.
//! All enabled optional features must be present in the binary, including
//! scoped bearer/JWT/OAuth, discovery, tracing, metrics and cache/transport types;
//! `--check` predicts unsupported-feature startup errors.
//!
//! [`crate::cache::CacheLayer::try_new`] and
//! [`crate::cache::CacheService::try_new`] provide fallible offline validation for
//! low-level cache users; configured proxies use the latter. Legacy `new`
//! constructors retain their signatures and assume valid settings. Rejected
//! management saves leave the file unchanged; invalid reloads retain active
//! backends. Validated connection
//! replacement still has the non-transactional limitation described in
//! [`crate::reload`] (tracked separately).
//!
//! # Environment Variables
//!
//! Supported fields accept whole-value `${VAR_NAME}` references: `bearer_token`,
//! `headers`, `env` values, auth `tokens`, `scoped_tokens[].token`, `client_secret`,
//! `admin_token`. Runtime resolution is strict and fallible: call
//! [`ProxyConfig::prepare`] and handle its result (`resolve_env_vars` remains a
//! compatible alias). Missing/empty values,
//! malformed or embedded references, and invalid resolved credentials/headers
//! fail before runtime use; parsing/loading alone still permits templates.

pub use crate::config_env::{EnvResolutionError, EnvResolutionErrorKind};

use std::collections::HashMap;
use std::collections::HashSet;
use std::path::Path;

use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};

/// Top-level proxy configuration, typically loaded from a TOML file.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyConfig {
    /// Core proxy settings (name, version, listen address).
    pub proxy: ProxySettings,
    /// Backend MCP servers to proxy.
    #[serde(default)]
    pub backends: Vec<BackendConfig>,
    /// Inbound authentication configuration.
    pub auth: Option<AuthConfig>,
    /// Performance tuning options.
    #[serde(default)]
    pub performance: PerformanceConfig,
    /// Security policies.
    #[serde(default)]
    pub security: SecurityConfig,
    /// Global cache backend configuration.
    #[serde(default)]
    pub cache: CacheBackendConfig,
    /// Logging, metrics, and tracing configuration.
    #[serde(default)]
    pub observability: ObservabilityConfig,
    /// Composite tools that fan out to multiple backend tools.
    #[serde(default)]
    pub composite_tools: Vec<CompositeToolConfig>,
    /// Path to the config file (set during load, not serialized).
    #[serde(skip)]
    pub source_path: Option<std::path::PathBuf>,
}

/// Fan-out strategy for composite tools.
#[derive(Debug, Clone, Default, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum CompositeStrategy {
    /// Execute all tools concurrently using `tokio::JoinSet`.
    #[default]
    Parallel,
}

/// Configuration for a composite tool that fans out to multiple backend tools.
///
/// Composite tools appear in `ListTools` responses alongside regular tools.
/// When called, the proxy dispatches the request to every tool in [`tools`](Self::tools)
/// concurrently (for `parallel` strategy) and aggregates all results.
///
/// # Example
///
/// See the checked configuration fragment in [`crate::composite`].
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CompositeToolConfig {
    /// Name of the composite tool as it appears to MCP clients.
    pub name: String,
    /// Human-readable description of the composite tool.
    pub description: String,
    /// Fully-qualified backend tool names to fan out to (e.g. `"github/search"`).
    pub tools: Vec<String>,
    /// Execution strategy (default: `parallel`).
    #[serde(default)]
    pub strategy: CompositeStrategy,
}

/// Core proxy identity and server settings.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ProxySettings {
    /// Proxy name, used in MCP server info.
    pub name: String,
    /// Proxy version, used in MCP server info (default: "0.1.0").
    #[serde(default = "default_version")]
    pub version: String,
    /// Namespace separator between backend name and tool/resource name (default: "/").
    #[serde(default = "default_separator")]
    pub separator: String,
    /// HTTP listen address.
    pub listen: ListenConfig,
    /// Optional instructions text sent to MCP clients.
    pub instructions: Option<String>,
    /// HTTP drain limit after SIGTERM/SIGINT in seconds (default: 30).
    /// At expiry remaining connection/HTTP2 tasks are cancelled, then managed
    /// transports close and owned workers are joined. See [`crate::ShutdownHandle`].
    #[serde(default = "default_shutdown_timeout")]
    pub shutdown_timeout_seconds: u64,
    /// Enable hot reload: watch config file for new backends
    #[serde(default)]
    pub hot_reload: bool,
    /// Import backends from a `.mcp.json` file. Backends defined in the TOML
    /// config take precedence over imported ones with the same name.
    pub import_backends: Option<String>,
    /// Global rate limit applied to all requests before per-backend dispatch.
    pub rate_limit: Option<GlobalRateLimitConfig>,
    /// Enable BM25-based tool discovery and search (default: false).
    /// Adds `proxy/search_tools`, `proxy/similar_tools`, and
    /// `proxy/tool_categories` tools for finding tools across backends.
    #[serde(default)]
    pub tool_discovery: bool,
    /// How backend tools are exposed to MCP clients (default: "direct").
    ///
    /// - `direct` -- all tools appear in `ListTools` responses (default behavior).
    /// - `search` -- only `proxy/` meta-tools are listed; backend tools are
    ///   discoverable via `proxy/search_tools` and invokable via `proxy/call_tool`.
    ///   Useful when aggregating 100+ tools that would overwhelm LLM context.
    ///   Implies `tool_discovery = true`.
    #[serde(default)]
    pub tool_exposure: ToolExposure,
}

/// How backend tools are exposed to MCP clients.
///
/// Controls whether individual backend tools appear in `ListTools` responses
/// or are hidden behind discovery meta-tools.
///
/// # Examples
///
/// ```
/// use mcp_proxy::config::ToolExposure;
///
/// let direct: ToolExposure = serde_json::from_str("\"direct\"").unwrap();
/// assert_eq!(direct, ToolExposure::Direct);
///
/// let search: ToolExposure = serde_json::from_str("\"search\"").unwrap();
/// assert_eq!(search, ToolExposure::Search);
/// ```
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum ToolExposure {
    /// All backend tools appear in `ListTools` responses.
    #[default]
    Direct,
    /// Only `proxy/` namespace meta-tools appear. Backend tools are hidden
    /// from listings but remain invokable via `proxy/call_tool`.
    Search,
}

/// Global rate limit configuration applied across all backends.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct GlobalRateLimitConfig {
    /// Maximum number of requests allowed per period.
    pub requests: usize,
    /// Period length in seconds (default: 1).
    #[serde(default = "default_rate_period")]
    pub period_seconds: u64,
}

/// HTTP server listen address.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ListenConfig {
    /// Bind host (default: "127.0.0.1").
    #[serde(default = "default_host")]
    pub host: String,
    /// Bind port (default: 8080).
    #[serde(default = "default_port")]
    pub port: u16,
}

/// Configuration for a single backend MCP server.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackendConfig {
    /// Unique backend name, used as the namespace prefix for its tools/resources.
    pub name: String,
    /// Transport protocol to use when connecting to this backend.
    pub transport: TransportType,
    /// Command for stdio backends
    pub command: Option<String>,
    /// Arguments for stdio backends
    #[serde(default)]
    pub args: Vec<String>,
    /// URL for HTTP backends
    pub url: Option<String>,
    /// Environment variables for subprocess backends
    #[serde(default)]
    pub env: HashMap<String, String>,
    /// Per-backend timeout
    pub timeout: Option<TimeoutConfig>,
    /// Per-backend circuit breaker
    pub circuit_breaker: Option<CircuitBreakerConfig>,
    /// Per-backend rate limit
    pub rate_limit: Option<RateLimitConfig>,
    /// Per-backend concurrency limit
    pub concurrency: Option<ConcurrencyConfig>,
    /// Per-backend retry policy
    pub retry: Option<RetryConfig>,
    /// Per-backend outlier detection (passive health checks)
    pub outlier_detection: Option<OutlierDetectionConfig>,
    /// Per-backend request hedging (parallel redundant requests)
    pub hedging: Option<HedgingConfig>,
    /// Mirror traffic from another backend (fire-and-forget).
    /// Set to the name of the source backend to mirror.
    pub mirror_of: Option<String>,
    /// Percentage of requests to mirror (1-100, default: 100).
    #[serde(default = "default_mirror_percent")]
    pub mirror_percent: u32,
    /// Per-backend cache policy
    pub cache: Option<BackendCacheConfig>,
    /// Settings for a `wasm` backend. Required when `transport = "wasm"`,
    /// rejected otherwise.
    pub wasm: Option<WasmBackendConfig>,
    /// Static bearer token for authenticating to this backend (HTTP/WebSocket).
    /// Supports `${ENV_VAR}` syntax for env var resolution.
    pub bearer_token: Option<String>,
    /// Custom headers sent on every request to this backend (HTTP/WebSocket only).
    /// Values support `${ENV_VAR}` syntax for env var resolution.
    /// An explicit `Authorization` header takes precedence over `bearer_token`.
    #[serde(default)]
    pub headers: HashMap<String, String>,
    /// Legacy credential-forwarding setting; must remain false (the default).
    ///
    /// True is rejected for every transport/auth mode and build, before backend
    /// startup. Caller-token delegation is unsupported. Use a backend-specific
    /// `bearer_token` or `headers`; see the module's backend authentication guide.
    #[serde(default)]
    pub forward_auth: bool,
    /// Tool aliases: rename tools exposed by this backend
    #[serde(default)]
    pub aliases: Vec<AliasConfig>,
    /// Default arguments injected into all tool calls for this backend.
    /// Merged into tool call arguments (does not overwrite existing keys).
    #[serde(default)]
    pub default_args: serde_json::Map<String, serde_json::Value>,
    /// Per-tool argument injection rules.
    #[serde(default)]
    pub inject_args: Vec<InjectArgsConfig>,
    /// Per-tool parameter overrides: hide, rename, and inject defaults.
    #[serde(default)]
    pub param_overrides: Vec<ParamOverrideConfig>,
    /// Argument values the proxy enforces on tool calls. Unlike
    /// `default_args` and `inject_args`, a client cannot override them.
    /// See [`crate::locked_args`].
    #[serde(default)]
    pub locked_args: Vec<LockedArgsConfig>,
    /// Whether cached and coalesced responses for this backend are shared by
    /// every caller (`"shared"`, default) or kept per session principal
    /// (`"principal"`). Use `"principal"` when the backend's responses depend
    /// on who is calling.
    #[serde(default)]
    pub cache_scope: CacheScope,
    /// Effect of tools that no `tool_effects` entry matches (default
    /// `"write"`). Only `read` and `idempotent` tools are retried, hedged,
    /// mirrored or re-sent by failover, and only `read` tools are cached or
    /// coalesced. See [`crate::execution`].
    #[serde(default)]
    pub default_effect: Effect,
    /// Per-tool effects, matched in order by backend-local tool name; the
    /// first matching entry wins. See [`crate::execution`].
    #[serde(default)]
    pub tool_effects: Vec<ToolEffectConfig>,
    /// Capability filtering: only expose these tools (allowlist)
    #[serde(default)]
    pub expose_tools: Vec<String>,
    /// Capability filtering: hide these tools (denylist)
    #[serde(default)]
    pub hide_tools: Vec<String>,
    /// Capability filtering: only expose these resources (allowlist, by URI)
    #[serde(default)]
    pub expose_resources: Vec<String>,
    /// Capability filtering: hide these resources (denylist, by URI)
    #[serde(default)]
    pub hide_resources: Vec<String>,
    /// Capability filtering: only expose these prompts (allowlist)
    #[serde(default)]
    pub expose_prompts: Vec<String>,
    /// Capability filtering: hide these prompts (denylist)
    #[serde(default)]
    pub hide_prompts: Vec<String>,
    /// Hide tools annotated as destructive (`destructive_hint = true`).
    #[serde(default)]
    pub hide_destructive: bool,
    /// Only expose tools annotated as read-only (`read_only_hint = true`).
    #[serde(default)]
    pub read_only_only: bool,
    /// Failover: name of the primary backend this is a failover for.
    /// When set, this backend's tools are hidden and requests are only
    /// routed here when the primary returns an error.
    pub failover_for: Option<String>,
    /// Failover priority for ordering multiple failover backends.
    /// Lower values are preferred (tried first). Default is 0.
    /// When multiple backends declare `failover_for` the same primary,
    /// they are tried in ascending priority order until one succeeds.
    #[serde(default)]
    pub priority: u32,
    /// Canary routing: name of the primary backend this is a canary for.
    /// When set, this backend's tools are hidden and requests targeting
    /// the primary are probabilistically routed here based on weight.
    pub canary_of: Option<String>,
    /// Routing weight for canary deployments (default: 100).
    /// Higher values receive proportionally more traffic.
    #[serde(default = "default_weight")]
    pub weight: u32,
}

/// Backend transport protocol.
#[derive(Debug, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransportType {
    /// Subprocess communicating via stdin/stdout.
    Stdio,
    /// HTTP+SSE remote server.
    Http,
    /// WebSocket remote server.
    Websocket,
    /// Sandboxed WebAssembly and JavaScript guests from a directory, run
    /// in-process. Requires the `wasm` feature.
    Wasm,
}

/// Settings for a `wasm` backend: a directory of sandboxed guests served
/// in-process.
///
/// Each `*.wasm` component and `*.js` script in `dir` is one guest. A guest
/// gets no network, environment, or filesystem access unless a `<name>.toml`
/// policy beside it grants some. In a config loaded from a file, relative
/// paths resolve against the file's directory.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct WasmBackendConfig {
    /// Directory holding the guests and their policy files.
    pub dir: std::path::PathBuf,
    /// Prebuilt JS runtime component that runs `*.js` scripts. Without it, a
    /// `.js` file in `dir` fails the load.
    pub js_runtime: Option<std::path::PathBuf>,
    /// Reload the guests when a file in `dir` changes (default: false). A
    /// reload that fails keeps the previous set serving.
    #[serde(default)]
    pub watch: bool,
    /// Memory limit per call in MiB, for guests whose policy sets none
    /// (default: 64).
    #[serde(default = "default_wasm_memory_mb")]
    pub memory_mb: usize,
    /// CPU budget per call in milliseconds of guest execution, for guests
    /// whose policy sets none (default: 5000). Time a guest spends waiting on
    /// I/O does not count.
    #[serde(default = "default_wasm_cpu_ms")]
    pub cpu_ms: u64,
}

fn default_wasm_memory_mb() -> usize {
    64
}

fn default_wasm_cpu_ms() -> u64 {
    5_000
}

impl WasmBackendConfig {
    /// Resolve relative paths against `base`, the config file's directory.
    fn resolve(&mut self, base: &Path) {
        // An empty `dir` is left for validation to reject.
        if self.dir.is_relative() && !self.dir.as_os_str().is_empty() {
            self.dir = base.join(&self.dir);
        }
        if let Some(runtime) = &mut self.js_runtime
            && runtime.is_relative()
        {
            *runtime = base.join(&*runtime);
        }
    }
}

/// Per-backend request timeout.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TimeoutConfig {
    /// Timeout duration in seconds.
    pub seconds: u64,
}

/// Per-backend circuit breaker configuration.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct CircuitBreakerConfig {
    /// Failure rate threshold (0.0-1.0) to trip open (default: 0.5)
    #[serde(default = "default_failure_rate")]
    pub failure_rate_threshold: f64,
    /// Minimum number of calls before evaluating failure rate (default: 5)
    #[serde(default = "default_min_calls")]
    pub minimum_calls: usize,
    /// Seconds to wait in open state before half-open (default: 30)
    #[serde(default = "default_wait_duration")]
    pub wait_duration_seconds: u64,
    /// Number of permitted calls in half-open state (default: 3)
    #[serde(default = "default_half_open_calls")]
    pub permitted_calls_in_half_open: usize,
}

/// Per-backend rate limiting configuration.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RateLimitConfig {
    /// Maximum requests per period
    pub requests: usize,
    /// Period in seconds (default: 1)
    #[serde(default = "default_rate_period")]
    pub period_seconds: u64,
}

/// Per-backend concurrency limit configuration.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ConcurrencyConfig {
    /// Maximum concurrent requests.
    pub max_concurrent: usize,
}

/// Per-backend retry policy with exponential backoff.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RetryConfig {
    /// Maximum retries after the original attempt (default: 3, maximum: 1000).
    /// Cumulative configured backoff must not exceed 300000 ms; configure a
    /// backend timeout to bound execution and retry readiness after dispatch.
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    /// Initial backoff in milliseconds (default: 100)
    #[serde(default = "default_initial_backoff_ms")]
    pub initial_backoff_ms: u64,
    /// Maximum backoff in milliseconds (default: 5000)
    #[serde(default = "default_max_backoff_ms")]
    pub max_backoff_ms: u64,
    /// Retry reservations as a percentage of original calls (0..=100, default:
    /// none / unlimited). Shared across layer clones in non-overlapping
    /// ten-second windows, with the larger of this allowance and the floor
    /// below. See [`crate::retry`] for reset/cancellation and migration semantics.
    pub budget_percent: Option<f64>,
    /// Low-volume retry floor, expressed per second (default: 10).
    /// Grants ten times this many reservations per ten-second window, including
    /// at startup. Zero requires volume-funded credit; this is not an RPS limit.
    #[serde(default = "default_min_retries_per_sec")]
    pub min_retries_per_sec: u32,
}

/// Passive health check / outlier detection configuration.
///
/// Tracks consecutive errors on live traffic and ejects unhealthy backends.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct OutlierDetectionConfig {
    /// Number of consecutive errors before ejecting (default: 5)
    #[serde(default = "default_consecutive_errors")]
    pub consecutive_errors: u32,
    /// Compatibility interval in seconds (default: 10). Outlier evaluation is
    /// completion-driven and recovery occurs on a new call; no timer uses this.
    #[serde(default = "default_interval_seconds")]
    pub interval_seconds: u64,
    /// How long to eject in seconds (default: 30)
    #[serde(default = "default_base_ejection_seconds")]
    pub base_ejection_seconds: u64,
    /// New-ejection quota as a percentage of outlier-enabled registered backends
    /// (default: 50; nonzero allows at least one). Configured proxies use the
    /// largest backend percentage; see [`crate::outlier`] for lifecycle semantics.
    #[serde(default = "default_max_ejection_percent")]
    pub max_ejection_percent: u32,
}

/// Per-tool argument injection configuration.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct InjectArgsConfig {
    /// Tool name (backend-local, without namespace prefix).
    pub tool: String,
    /// Arguments to inject. Merged into the tool call arguments.
    /// Does not overwrite existing keys unless `overwrite` is true.
    pub args: serde_json::Map<String, serde_json::Value>,
    /// Whether injected args should overwrite existing values (default: false).
    #[serde(default)]
    pub overwrite: bool,
}

/// Who may share a backend's cached and coalesced responses.
///
/// ```
/// use mcp_proxy::config::CacheScope;
/// let scope: CacheScope = serde_json::from_str("\"principal\"").unwrap();
/// assert_eq!(scope, CacheScope::Principal);
/// assert_eq!(CacheScope::default(), CacheScope::Shared);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CacheScope {
    /// Every caller shares entries and in-flight requests (default). Correct
    /// while responses do not depend on the caller.
    #[default]
    Shared,
    /// Entries and in-flight requests are partitioned by session principal:
    /// a static bearer token, a scoped token, the management credential or an
    /// OAuth subject. Requires configured authentication.
    Principal,
}

/// What running a tool twice, or answering it without running it, does.
///
/// ```
/// use mcp_proxy::config::Effect;
/// let effect: Effect = serde_json::from_str("\"idempotent\"").unwrap();
/// assert_eq!(effect, Effect::Idempotent);
/// assert_eq!(Effect::default(), Effect::Write);
/// ```
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Effect {
    /// No side effects: retry, hedging, mirroring, failover, caching and
    /// coalescing all apply.
    Read,
    /// Repeating the call has the same effect as making it once: retry,
    /// hedging, mirroring and failover apply; caching and coalescing do not.
    Idempotent,
    /// The call changes state (default): it is sent once, never cached or
    /// coalesced, and failover re-sends it only when the primary backend
    /// never received it.
    #[default]
    Write,
}

/// One `[[backends.tool_effects]]` entry.
///
/// # Configuration
///
/// See the checked configuration fragment in [`crate::execution`].
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ToolEffectConfig {
    /// Backend-local tool names or wildcard patterns (the syntax of
    /// `expose_tools` and `hide_tools`).
    pub tools: Vec<String>,
    /// Effect of the matching tools.
    pub effect: Effect,
    /// For `write` tools: an argument whose non-empty value lets the backend
    /// deduplicate the call. A call carrying it is treated as `idempotent`.
    /// Names the backend's argument, after `param_overrides` and `inject_args`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub idempotency_key: Option<String>,
}

/// What to do when a client sends a value for a locked argument that differs
/// from the configured value.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum OnConflict {
    /// Fail the call with a JSON-RPC `-32602 Invalid params` error (default).
    #[default]
    Reject,
    /// Replace the client value with the locked value.
    Replace,
}

/// Locked argument values for a backend's tools.
///
/// Locked keys are always present in the arguments the backend receives,
/// with the configured value. Keys use the backend's own parameter names,
/// after alias resolution and `param_overrides.rename`.
///
/// # Configuration
///
/// See the checked configuration fragment in [`crate::locked_args`].
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct LockedArgsConfig {
    /// Backend-local tool names the rule applies to. Omitted means every
    /// tool on the backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub tools: Option<Vec<String>>,
    /// Top-level argument keys and the values they are locked to.
    pub args: serde_json::Map<String, serde_json::Value>,
    /// Behavior when the client sends a different value (default: `reject`).
    #[serde(default)]
    pub on_conflict: OnConflict,
}

/// Per-tool parameter override configuration.
///
/// Allows hiding parameters from tool schemas (injecting defaults instead),
/// and renaming parameters to present a more domain-specific interface.
///
/// # Configuration
///
/// See the checked configuration fragment in [`crate::param_override`].
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ParamOverrideConfig {
    /// Tool name (backend-local, without namespace prefix).
    pub tool: String,
    /// Parameters to hide from the tool's input schema.
    /// Hidden parameters are removed from the schema and their values
    /// are injected from `defaults` at call time.
    #[serde(default)]
    pub hide: Vec<String>,
    /// Default values for hidden parameters. These are injected into
    /// tool call arguments when the parameter is hidden.
    #[serde(default)]
    pub defaults: serde_json::Map<String, serde_json::Value>,
    /// Parameter renames: maps original parameter names to new names.
    /// The schema exposes the new name; at call time the new name is
    /// mapped back to the original before forwarding to the backend.
    #[serde(default)]
    pub rename: HashMap<String, String>,
}

/// Request hedging configuration.
///
/// Sends parallel redundant requests to reduce tail latency. If the primary
/// request hasn't completed after `delay_ms`, a hedge request is fired.
/// The first successful response wins.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct HedgingConfig {
    /// Delay in milliseconds before sending a hedge request (default: 200).
    /// Set to 0 for parallel mode (all requests fire immediately).
    #[serde(default = "default_hedge_delay_ms")]
    pub delay_ms: u64,
    /// Maximum number of additional hedge requests (default: 1)
    #[serde(default = "default_max_hedges")]
    pub max_hedges: usize,
}

/// Inbound authentication configuration.
#[derive(Debug, Deserialize, Serialize)]
#[serde(tag = "type", rename_all = "lowercase", deny_unknown_fields)]
pub enum AuthConfig {
    /// Static bearer token authentication.
    Bearer {
        /// Accepted ordinary bearer tokens (backend tools allowed; no management authority).
        #[serde(default)]
        tokens: Vec<String>,
        /// Tokens with per-token tool access control.
        #[serde(default)]
        scoped_tokens: Vec<BearerTokenConfig>,
    },
    /// JWT authentication via JWKS endpoint.
    Jwt {
        /// Expected token issuer (`iss` claim).
        issuer: String,
        /// Public MCP resource URL and expected token audience (`aud` claim).
        /// Use HTTPS, or HTTP loopback for local development; independent of listen address.
        audience: String,
        /// URL to fetch the JSON Web Key Set for token verification.
        jwks_uri: String,
        /// RBAC role definitions
        #[serde(default)]
        roles: Vec<RoleConfig>,
        /// Map JWT claims to roles
        role_mapping: Option<RoleMappingConfig>,
    },
    /// OAuth 2.1 authentication with auto-discovery and token introspection.
    ///
    /// Discovers authorization server endpoints (JWKS URI, introspection endpoint)
    /// from the issuer URL via RFC 8414 metadata. Supports JWT validation,
    /// opaque token introspection, or both.
    OAuth {
        /// Authorization server issuer URL (e.g. `https://accounts.google.com`).
        /// Used for RFC 8414 metadata discovery.
        issuer: String,
        /// Public MCP resource URL and expected token audience (`aud` claim).
        /// Use HTTPS, or HTTP loopback for local development; independent of listen address.
        audience: String,
        /// OAuth client ID (required for token introspection).
        #[serde(default)]
        client_id: Option<String>,
        /// OAuth client secret (required for token introspection).
        /// Supports `${ENV_VAR}` syntax.
        #[serde(default)]
        client_secret: Option<String>,
        /// Token validation strategy.
        #[serde(default)]
        token_validation: TokenValidationStrategy,
        /// Override the auto-discovered JWKS URI.
        #[serde(default)]
        jwks_uri: Option<String>,
        /// Override the auto-discovered introspection endpoint.
        #[serde(default)]
        introspection_endpoint: Option<String>,
        /// Scopes a token must carry to access the proxy.
        ///
        /// Every listed scope must be present in the token (AND semantics);
        /// requests whose token is missing any of them are rejected for all
        /// operations. Empty (the default) means no scope gate. Enforced at the
        /// MCP middleware level via the OAuth scope-enforcement layer.
        #[serde(default)]
        required_scopes: Vec<String>,
        /// RBAC role definitions.
        #[serde(default)]
        roles: Vec<RoleConfig>,
        /// Map JWT/token claims to roles.
        role_mapping: Option<RoleMappingConfig>,
    },
}

/// Token validation strategy for OAuth 2.1 auth.
#[derive(Debug, Default, Clone, Deserialize, Serialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum TokenValidationStrategy {
    /// Validate JWTs locally via JWKS (default). Fast, no network call per request.
    #[default]
    Jwt,
    /// Validate tokens via the authorization server's introspection endpoint (RFC 7662).
    /// Works with opaque tokens. Requires `client_id` and `client_secret`.
    Introspection,
    /// Try JWT validation first; fall back to introspection for non-JWT tokens.
    /// Requires `client_id` and `client_secret`.
    Both,
}

/// Per-token configuration for bearer auth with optional tool scoping.
///
/// Allows restricting which tools each bearer token can access, bridging
/// the gap between all-or-nothing bearer auth and full JWT/RBAC.
///
/// # Examples
///
/// ```
/// use mcp_proxy::config::BearerTokenConfig;
///
/// let frontend = BearerTokenConfig {
///     token: "frontend-token".into(),
///     allow_tools: vec!["files/read_file".into()],
///     deny_tools: vec![],
/// };
///
/// let admin = BearerTokenConfig {
///     token: "admin-token".into(),
///     allow_tools: vec![],
///     deny_tools: vec![],
/// };
/// ```
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BearerTokenConfig {
    /// The bearer token value. Supports `${ENV_VAR}` syntax.
    pub token: String,
    /// Tools this token can access (namespaced, e.g. "files/read_file").
    /// Empty means all tools allowed.
    /// Entries are public tool names or wildcard patterns, the syntax capability
    /// filters use: `*` matches any run of characters including `/`, `?` one
    /// character, plus `[...]` sets and `{a,b}` alternatives (e.g.
    /// `"files/read_*"`, `"github/*"`). `re:` regex entries are rejected.
    #[serde(default)]
    pub allow_tools: Vec<String>,
    /// Tools this token cannot access. Same syntax as `allow_tools`.
    #[serde(default)]
    pub deny_tools: Vec<String>,
}

/// RBAC role definition.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoleConfig {
    /// Unique, nonempty role name, referenced by `RoleMappingConfig`.
    pub name: String,
    /// Tools this role grants (namespaced, e.g. "files/read_file").
    /// Empty grants all tools. Grants from all mapped roles are combined.
    /// Entries are public tool names or wildcard patterns, the syntax capability
    /// filters use: `*` matches any run of characters including `/`, `?` one
    /// character, plus `[...]` sets and `{a,b}` alternatives (e.g.
    /// `"files/read_*"`, `"github/*"`). `re:` regex entries are rejected.
    #[serde(default)]
    pub allow_tools: Vec<String>,
    /// Tools denied by this role. A deny overrides grants from every mapped role.
    /// Same syntax as `allow_tools`.
    #[serde(default)]
    pub deny_tools: Vec<String>,
}

/// Maps JWT claim values to RBAC role names.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct RoleMappingConfig {
    /// Verified token claim to read (e.g. "scope", "role", "groups").
    /// Scopes are space-delimited. Custom claims accept a string or string array;
    /// strings use an exact mapping if present, otherwise whitespace splitting.
    /// Array elements match exactly. Other JSON types are rejected.
    pub claim: String,
    /// Nonempty mapping from claim values to defined role names. All matching
    /// roles contribute grants; any role's explicit deny overrides every grant.
    pub mapping: HashMap<String, String>,
    /// Default-deny policy for authenticated principals whose claim value is
    /// not present in `mapping`.
    ///
    /// When `false` (the default, for backwards compatibility), a request that
    /// carries valid token claims but whose mapped scope is unrecognized passes
    /// through with no RBAC restriction. When `true`, such a request is denied.
    ///
    /// Recommended `true` for gateway deployments: an authenticated principal
    /// carrying an unrecognized scope should not get unrestricted access. This
    /// only governs valid but unmapped claims. An installed RBAC layer always
    /// rejects missing verified claims and malformed role claims. Roles and
    /// mappings must be configured together and reference defined, unique roles.
    #[serde(default)]
    pub default_deny: bool,
}

/// Tool alias: exposes a backend tool under a different name.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AliasConfig {
    /// Original tool name (backend-local, without namespace prefix)
    pub from: String,
    /// New tool name to expose (will be namespaced as backend/to)
    pub to: String,
}

/// Per-backend response cache configuration.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct BackendCacheConfig {
    /// TTL for cached resource reads in seconds (0 = disabled)
    #[serde(default)]
    pub resource_ttl_seconds: u64,
    /// TTL for cached tool call results in seconds (0 = disabled)
    #[serde(default)]
    pub tool_ttl_seconds: u64,
    /// Maximum live entries per backend across tool/resource responses (default: 1000).
    #[serde(default = "default_max_cache_entries")]
    pub max_entries: u64,
}

/// Global cache backend configuration.
///
/// Controls which storage backend is used for response caching. Per-backend
/// TTL and max_entries settings remain the same regardless of backend.
///
/// # Backends
///
/// - `"memory"` (default): In-process cache using moka. Fast, no external deps,
///   but not shared across proxy instances.
/// - `"redis"`: External Redis cache. Explicit generations allow sharing. Requires the
///   `redis-cache` feature.
/// - `"sqlite"`: Local SQLite cache. Explicit generations allow restart reuse. Requires the
///   `sqlite-cache` feature.
#[derive(Debug, Deserialize, Serialize, Clone)]
#[serde(deny_unknown_fields)]
pub struct CacheBackendConfig {
    /// Cache backend type: "memory" (default), "redis", or "sqlite".
    #[serde(default = "default_cache_backend")]
    pub backend: String,
    /// Connection URL for external backends (Redis or SQLite path).
    pub url: Option<String>,
    /// Explicit persistent-cache generation for intentional restart/instance sharing.
    /// By default, each new cache service uses a fresh generation. Change this
    /// value whenever backend configuration or authorization semantics change.
    #[serde(default)]
    pub generation: Option<String>,
    /// Exact namespace prefix for external cache entries (default: "mcp-proxy:").
    #[serde(default = "default_cache_prefix")]
    pub prefix: String,
}

impl Default for CacheBackendConfig {
    fn default() -> Self {
        Self {
            backend: default_cache_backend(),
            url: None,
            prefix: default_cache_prefix(),
            generation: None,
        }
    }
}

fn default_cache_backend() -> String {
    "memory".to_string()
}

fn default_cache_prefix() -> String {
    "mcp-proxy:".to_string()
}

/// Performance tuning options.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct PerformanceConfig {
    /// Deduplicate identical concurrent tool calls and resource reads
    #[serde(default)]
    pub coalesce_requests: bool,
    /// Bounds for request coalescing, used when `coalesce_requests` is enabled.
    #[serde(default)]
    pub coalesce: CoalesceConfig,
}

/// Resource and lifetime bounds for identical in-flight request groups.
#[derive(Debug, Clone, Deserialize, Serialize)]
#[serde(default)]
#[serde(deny_unknown_fields)]
pub struct CoalesceConfig {
    /// Maximum active distinct request keys (default: 1024).
    pub max_entries: usize,
    /// Maximum followers per active key, excluding its leader (default: 128).
    pub max_waiters: usize,
    /// Whole-group deadline from leader election, including readiness (default: 300).
    /// Must be between 1 second and 24 hours. No automatic replay occurs on expiry.
    pub timeout_seconds: u64,
}

impl Default for CoalesceConfig {
    fn default() -> Self {
        Self {
            max_entries: 1024,
            max_waiters: 128,
            timeout_seconds: 300,
        }
    }
}

impl CoalesceConfig {
    pub(crate) fn validate(&self) -> Result<()> {
        anyhow::ensure!(
            self.max_entries > 0,
            "coalesce.max_entries must be positive"
        );
        anyhow::ensure!(
            self.max_waiters > 0,
            "coalesce.max_waiters must be positive"
        );
        anyhow::ensure!(
            (1..=86400).contains(&self.timeout_seconds),
            "coalesce.timeout_seconds must be between 1 and 86400"
        );
        Ok(())
    }
}

/// Security policies.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct SecurityConfig {
    /// Maximum size of tool call arguments in bytes (default: unlimited)
    pub max_argument_size: Option<usize>,
    /// Dedicated credential for HTTP and MCP management. Never falls back to
    /// ordinary or scoped bearer tokens; omission disables management access.
    /// Must be a nonempty ASCII token without whitespace, distinct from data tokens.
    /// Required for JWT/OAuth configuration. Supports `${ENV_VAR}` syntax.
    pub admin_token: Option<String>,
}

/// Logging, metrics, and distributed tracing configuration.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct ObservabilityConfig {
    /// Enable INFO audit records for completed MCP requests (default: false).
    /// Includes identifiers, duration, JSON-RPC status/error code and annotation
    /// hints; excludes arguments, response bodies and free-form error messages.
    /// The CLI enables this target independently of `log_level`.
    #[serde(default)]
    pub audit: bool,
    /// Application log level filter (default: "info"). Enabled CLI audit/access
    /// records use INFO independently of this setting.
    #[serde(default = "default_log_level")]
    pub log_level: String,
    /// Emit structured JSON logs (default: false).
    #[serde(default)]
    pub json_logs: bool,
    /// Prometheus metrics configuration.
    #[serde(default)]
    pub metrics: MetricsConfig,
    /// OpenTelemetry distributed tracing configuration.
    #[serde(default)]
    pub tracing: TracingConfig,
    /// Structured access logging configuration.
    #[serde(default)]
    pub access_log: AccessLogConfig,
}

/// Structured access log configuration.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct AccessLogConfig {
    /// Enable INFO access records for completed MCP requests (default: false).
    /// The CLI enables this target independently of the application log level.
    #[serde(default)]
    pub enabled: bool,
}

/// Prometheus metrics configuration.
#[derive(Debug, Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct MetricsConfig {
    /// Enable Prometheus metrics at `/admin/metrics` (default: false).
    #[serde(default)]
    pub enabled: bool,
}

/// OpenTelemetry distributed tracing configuration.
#[derive(Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct TracingConfig {
    /// Enable OTLP trace export (default: false).
    #[serde(default)]
    pub enabled: bool,
    /// OTLP HTTP/protobuf trace URL (default: http://localhost:4318/v1/traces)
    #[serde(default = "default_otlp_endpoint")]
    pub endpoint: String,
    /// Service name for traces (default: "mcp-proxy")
    #[serde(default = "default_service_name")]
    pub service_name: String,
}

impl Default for TracingConfig {
    fn default() -> Self {
        Self {
            enabled: false,
            endpoint: default_otlp_endpoint(),
            service_name: default_service_name(),
        }
    }
}

// Defaults

fn default_version() -> String {
    "0.1.0".to_string()
}

fn default_separator() -> String {
    "/".to_string()
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}

fn default_port() -> u16 {
    8080
}

fn default_log_level() -> String {
    "info".to_string()
}

fn default_failure_rate() -> f64 {
    0.5
}

fn default_min_calls() -> usize {
    5
}

fn default_wait_duration() -> u64 {
    30
}

fn default_half_open_calls() -> usize {
    3
}

fn default_rate_period() -> u64 {
    1
}

fn default_max_retries() -> u32 {
    3
}

fn default_initial_backoff_ms() -> u64 {
    100
}

fn default_max_backoff_ms() -> u64 {
    5000
}

fn default_min_retries_per_sec() -> u32 {
    10
}

fn default_consecutive_errors() -> u32 {
    5
}

fn default_interval_seconds() -> u64 {
    10
}

fn default_base_ejection_seconds() -> u64 {
    30
}

fn default_max_ejection_percent() -> u32 {
    50
}

fn default_hedge_delay_ms() -> u64 {
    200
}

fn default_max_hedges() -> usize {
    1
}

fn default_mirror_percent() -> u32 {
    100
}

fn default_weight() -> u32 {
    100
}

fn default_max_cache_entries() -> u64 {
    1000
}

fn default_shutdown_timeout() -> u64 {
    30
}

fn default_otlp_endpoint() -> String {
    "http://localhost:4318/v1/traces".to_string()
}

fn default_service_name() -> String {
    "mcp-proxy".to_string()
}

/// Resolved filter rules for a backend's capabilities.
#[derive(Debug, Clone)]
pub struct BackendFilter {
    /// Namespace prefix (e.g. "db/") this filter applies to.
    pub namespace: String,
    /// Filter for tool names.
    pub tool_filter: NameFilter,
    /// Filter for resource URIs.
    pub resource_filter: NameFilter,
    /// Filter for prompt names.
    pub prompt_filter: NameFilter,
    /// Hide tools with `destructive_hint = true`.
    pub hide_destructive: bool,
    /// Only allow tools with `read_only_hint = true`.
    pub read_only_only: bool,
}

/// A compiled pattern for name matching -- either a glob or a regex.
///
/// Constructed internally by [`NameFilter::allow_list`] and
/// [`NameFilter::deny_list`].
#[derive(Debug, Clone)]
pub enum CompiledPattern {
    /// A wildcard pattern: `*` matches any run of characters including `/`,
    /// `?` one character, plus `[...]` sets and `{a,b}` alternatives.
    Glob(String),
    /// A pre-compiled regex pattern (from `re:` prefix).
    Regex(regex::Regex),
}

impl CompiledPattern {
    /// Compile a pattern string. Patterns prefixed with `re:` are treated as
    /// regular expressions; all others are treated as glob patterns.
    fn compile(pattern: &str) -> Result<Self> {
        if let Some(re_pat) = pattern.strip_prefix("re:") {
            let re = regex::Regex::new(re_pat)
                .with_context(|| format!("invalid regex in filter pattern: {pattern}"))?;
            Ok(Self::Regex(re))
        } else {
            wildcard_regex(pattern)?;
            Ok(Self::Glob(pattern.to_string()))
        }
    }

    /// Check if this pattern matches the given name.
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Glob(pat) => wildcard_matches(pat, name),
            Self::Regex(re) => re.is_match(name),
        }
    }
}

/// Translate a wildcard pattern into an anchored regular expression.
///
/// `*` matches any run of characters, including `/` and the namespace
/// separator; `?` matches one character; `[abc]`, `[a-z]` and `[!abc]` match
/// one character from (or not from) a set; `{a,b}` matches any listed
/// alternative. Every other character is literal.
pub(crate) fn wildcard_regex(pattern: &str) -> Result<regex::Regex> {
    let mut out = String::from("^");
    let mut chars = pattern.chars().peekable();
    let mut in_group = false;
    while let Some(c) = chars.next() {
        match c {
            '*' => {
                while chars.peek() == Some(&'*') {
                    chars.next();
                }
                out.push_str(".*");
            }
            '?' => out.push('.'),
            '[' => {
                let mut class = String::from("[");
                if chars.peek() == Some(&'!') {
                    chars.next();
                    class.push('^');
                }
                let mut closed = false;
                for c in chars.by_ref() {
                    if c == ']' {
                        closed = true;
                        break;
                    }
                    if c == '\\' || c == '[' {
                        class.push('\\');
                    }
                    class.push(c);
                }
                anyhow::ensure!(closed, "unclosed '[' in pattern '{pattern}'");
                class.push(']');
                out.push_str(&class);
            }
            '{' if !in_group => {
                in_group = true;
                out.push_str("(?:");
            }
            ',' if in_group => out.push('|'),
            '}' if in_group => {
                in_group = false;
                out.push(')');
            }
            c => out.push_str(&regex::escape(&c.to_string())),
        }
    }
    anyhow::ensure!(!in_group, "unclosed '{{' in pattern '{pattern}'");
    out.push('$');
    regex::Regex::new(&out).with_context(|| format!("invalid pattern '{pattern}'"))
}

/// Whether `name` matches a wildcard pattern (see [`wildcard_regex`]).
///
/// Compiled patterns are cached; patterns come from configuration, and the
/// cache is cleared if it ever grows past a fixed bound. A pattern that does
/// not compile matches nothing.
pub(crate) fn wildcard_matches(pattern: &str, name: &str) -> bool {
    use std::sync::{Mutex, OnceLock};
    static CACHE: OnceLock<Mutex<HashMap<String, Option<regex::Regex>>>> = OnceLock::new();
    const MAX_CACHED: usize = 4096;
    let mut cache = CACHE
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if cache.len() >= MAX_CACHED && !cache.contains_key(pattern) {
        cache.clear();
    }
    cache
        .entry(pattern.to_string())
        .or_insert_with(|| wildcard_regex(pattern).ok())
        .as_ref()
        .is_some_and(|re| re.is_match(name))
}

/// Whether `name` matches a tool-list entry from `allow_tools` or `deny_tools`.
///
/// Entries use the same wildcard syntax as capability filters (see
/// [`wildcard_regex`]): an entry without wildcards matches only that exact
/// public tool name, and `*` crosses `/`, so `"api/*"` covers `api/read` and
/// `api/query/nested` alike.
#[cfg(feature = "oauth")]
pub(crate) fn tool_pattern_matches(pattern: &str, name: &str) -> bool {
    wildcard_matches(pattern, name)
}

/// Reject `re:` entries in a tool list that only accepts glob patterns.
pub(crate) fn validate_tool_patterns(field: &str, patterns: &[String]) -> Result<()> {
    if let Some(p) = patterns.iter().find(|p| p.starts_with("re:")) {
        anyhow::bail!(
            "{field}: regex entries are not supported (got '{p}'); use wildcard patterns such as 'api/read_*'"
        );
    }
    for p in patterns {
        wildcard_regex(p).with_context(|| format!("{field}: invalid pattern"))?;
    }
    Ok(())
}

/// A name-based allow/deny filter.
///
/// Patterns support two syntaxes:
/// - **Wildcard** (default): `*` matches any sequence, including `/`, `?` matches
///   one character, `[abc]`/`[!abc]` match a set, `{a,b}` matches alternatives.
/// - **Regex** (`re:` prefix): e.g. `re:^list_.*$` uses the `regex` crate.
///
/// Regex syntax is checked during configuration validation. Runtime filters
/// compile and retain their patterns when the middleware stack is built.
#[derive(Debug, Clone)]
pub enum NameFilter {
    /// No filtering -- everything passes.
    PassAll,
    /// Only items matching at least one pattern are allowed.
    AllowList(Vec<CompiledPattern>),
    /// Items matching any pattern are denied.
    DenyList(Vec<CompiledPattern>),
}

impl NameFilter {
    /// Build an allow-list filter from raw pattern strings.
    ///
    /// Patterns prefixed with `re:` are compiled as regular expressions;
    /// all others are treated as glob patterns.
    ///
    /// # Errors
    ///
    /// Returns an error if any `re:` pattern contains invalid regex syntax.
    pub fn allow_list(patterns: impl IntoIterator<Item = String>) -> Result<Self> {
        let compiled: Result<Vec<_>> = patterns
            .into_iter()
            .map(|p| CompiledPattern::compile(&p))
            .collect();
        Ok(Self::AllowList(compiled?))
    }

    /// Build a deny-list filter from raw pattern strings.
    ///
    /// Patterns prefixed with `re:` are compiled as regular expressions;
    /// all others are treated as glob patterns.
    ///
    /// # Errors
    ///
    /// Returns an error if any `re:` pattern contains invalid regex syntax.
    pub fn deny_list(patterns: impl IntoIterator<Item = String>) -> Result<Self> {
        let compiled: Result<Vec<_>> = patterns
            .into_iter()
            .map(|p| CompiledPattern::compile(&p))
            .collect();
        Ok(Self::DenyList(compiled?))
    }

    /// Check if a capability name is allowed by this filter.
    ///
    /// Supports glob patterns (`*`, `?`) and regex patterns (`re:` prefix).
    /// Exact strings match themselves.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_proxy::config::NameFilter;
    ///
    /// let filter = NameFilter::deny_list(["delete".to_string()]).unwrap();
    /// assert!(filter.allows("read"));
    /// assert!(!filter.allows("delete"));
    ///
    /// let filter = NameFilter::allow_list(["read".to_string()]).unwrap();
    /// assert!(filter.allows("read"));
    /// assert!(!filter.allows("write"));
    ///
    /// assert!(NameFilter::PassAll.allows("anything"));
    ///
    /// // Glob patterns
    /// let filter = NameFilter::allow_list(["*_file".to_string()]).unwrap();
    /// assert!(filter.allows("read_file"));
    /// assert!(filter.allows("write_file"));
    /// assert!(!filter.allows("query"));
    ///
    /// // Regex patterns
    /// let filter = NameFilter::allow_list(["re:^list_.*$".to_string()]).unwrap();
    /// assert!(filter.allows("list_files"));
    /// assert!(!filter.allows("get_files"));
    /// ```
    pub fn allows(&self, name: &str) -> bool {
        match self {
            Self::PassAll => true,
            Self::AllowList(patterns) => patterns.iter().any(|p| p.matches(name)),
            Self::DenyList(patterns) => !patterns.iter().any(|p| p.matches(name)),
        }
    }
}

impl BackendConfig {
    /// Build a [`BackendFilter`] from this backend's expose/hide lists.
    /// Returns `None` if no filtering is configured.
    ///
    /// Canary and failover backends automatically hide all capabilities so
    /// their tools don't appear in `ListTools` responses (traffic reaches
    /// them via routing middleware, not direct tool calls).
    pub fn build_filter(&self, separator: &str) -> Result<Option<BackendFilter>> {
        // Canary and failover backends hide all capabilities -- tools are
        // accessed via routing middleware rewriting the primary namespace.
        if self.canary_of.is_some() || self.failover_for.is_some() {
            return Ok(Some(BackendFilter {
                namespace: format!("{}{}", self.name, separator),
                tool_filter: NameFilter::allow_list(std::iter::empty::<String>())?,
                resource_filter: NameFilter::allow_list(std::iter::empty::<String>())?,
                prompt_filter: NameFilter::allow_list(std::iter::empty::<String>())?,
                hide_destructive: false,
                read_only_only: false,
            }));
        }

        let tool_filter = if !self.expose_tools.is_empty() {
            NameFilter::allow_list(self.expose_tools.iter().cloned())?
        } else if !self.hide_tools.is_empty() {
            NameFilter::deny_list(self.hide_tools.iter().cloned())?
        } else {
            NameFilter::PassAll
        };

        let resource_filter = if !self.expose_resources.is_empty() {
            NameFilter::allow_list(self.expose_resources.iter().cloned())?
        } else if !self.hide_resources.is_empty() {
            NameFilter::deny_list(self.hide_resources.iter().cloned())?
        } else {
            NameFilter::PassAll
        };

        let prompt_filter = if !self.expose_prompts.is_empty() {
            NameFilter::allow_list(self.expose_prompts.iter().cloned())?
        } else if !self.hide_prompts.is_empty() {
            NameFilter::deny_list(self.hide_prompts.iter().cloned())?
        } else {
            NameFilter::PassAll
        };

        // Only create a filter if at least one dimension has filtering
        if matches!(tool_filter, NameFilter::PassAll)
            && matches!(resource_filter, NameFilter::PassAll)
            && matches!(prompt_filter, NameFilter::PassAll)
            && !self.hide_destructive
            && !self.read_only_only
        {
            return Ok(None);
        }

        Ok(Some(BackendFilter {
            namespace: format!("{}{}", self.name, separator),
            tool_filter,
            resource_filter,
            prompt_filter,
            hide_destructive: self.hide_destructive,
            read_only_only: self.read_only_only,
        }))
    }
}

/// OAuth identities are public URLs, never bind addresses or credential-bearing URLs.
pub(crate) fn validate_oauth_identity(value: &str, field: &str) -> Result<url::Url> {
    let invalid = || {
        anyhow::anyhow!(
            "{field} must be an absolute HTTPS URL (HTTP loopback is allowed), without user information, query, fragment, or whitespace"
        )
    };
    let parsed = url::Url::parse(value).map_err(|_| invalid())?;
    let loopback = parsed.host_str().is_some_and(|host| {
        host == "localhost"
            || host
                .trim_matches(['[', ']'])
                .parse::<std::net::IpAddr>()
                .is_ok_and(|ip| ip.is_loopback())
    });
    if !value.is_ascii()
        || value.bytes().any(|b| b.is_ascii_whitespace())
        || !(parsed.scheme() == "https" || (parsed.scheme() == "http" && loopback))
        || parsed.host_str().is_none()
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return Err(invalid());
    }
    Ok(parsed)
}

/// Validate RBAC even in builds without the OAuth runtime feature.
pub(crate) fn validate_rbac(
    roles: &[RoleConfig],
    mapping: Option<&RoleMappingConfig>,
) -> Result<()> {
    if roles.is_empty() && mapping.is_none() {
        return Ok(());
    }
    let mapping =
        mapping.ok_or_else(|| anyhow::anyhow!("auth.roles requires auth.role_mapping"))?;
    if roles.is_empty() {
        anyhow::bail!("auth.role_mapping requires nonempty auth.roles");
    }
    let mut names = std::collections::HashSet::new();
    for role in roles {
        if role.name.trim().is_empty() || role.name.trim() != role.name {
            anyhow::bail!("auth.roles names must be nonempty and have no surrounding whitespace");
        }
        if !names.insert(role.name.as_str()) {
            anyhow::bail!("auth.roles contains duplicate role definitions");
        }
        validate_tool_patterns("auth.roles.allow_tools", &role.allow_tools)?;
        validate_tool_patterns("auth.roles.deny_tools", &role.deny_tools)?;
    }
    if mapping.claim.trim().is_empty() || mapping.claim.trim() != mapping.claim {
        anyhow::bail!("auth.role_mapping.claim must be nonempty without surrounding whitespace");
    }
    if mapping.mapping.is_empty() {
        anyhow::bail!("auth.role_mapping.mapping must be nonempty");
    }
    for (value, role) in &mapping.mapping {
        if value.trim().is_empty() {
            anyhow::bail!("auth.role_mapping.mapping contains an empty claim value");
        }
        if !names.contains(role.as_str()) {
            anyhow::bail!("auth.role_mapping.mapping references an undefined role");
        }
    }
    Ok(())
}

impl ProxyConfig {
    // Parser errors can include entire source lines or rejected string values.
    // Keep positions, but never retain the original error in the anyhow chain.
    fn deserialize_toml(input: &str) -> Result<Self> {
        toml::from_str(input).map_err(|error: toml::de::Error| {
            let position = error
                .span()
                .map(|span| format!(" at byte {}", span.start))
                .unwrap_or_default();
            anyhow::anyhow!("invalid TOML configuration{position}; input omitted")
        })
    }

    #[cfg(feature = "yaml")]
    fn deserialize_yaml(input: &str) -> Result<Self> {
        yaml_serde::from_str(input).map_err(|error: yaml_serde::Error| {
            // Preserve useful error categories without quoting the field name
            // or rejected value (either may be supplied by the input).
            let message = error.to_string();
            let category = [
                "duplicate field",
                "unknown field",
                "missing field",
                "invalid type",
            ]
            .into_iter()
            .find(|category| message.contains(category))
            .unwrap_or("invalid syntax");
            let position = error
                .location()
                .map(|location| {
                    format!(" at line {}, column {}", location.line(), location.column())
                })
                .unwrap_or_default();
            anyhow::anyhow!("invalid YAML configuration: {category}{position}; input omitted")
        })
    }

    /// Load and validate a config from a file path.
    ///
    /// If `import_backends` is set in the config, backends from the referenced
    /// `.mcp.json` file are merged (TOML backends take precedence on name conflicts).
    pub fn load(path: &Path) -> Result<Self> {
        let content =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::load_content(path, &content)
    }

    /// Load and validate `content`, read from `path`, as [`Self::load`] does.
    pub(crate) fn load_content(path: &Path, content: &str) -> Result<Self> {
        let content = content.to_string();

        let mut config: Self = match path.extension().and_then(|e| e.to_str()) {
            #[cfg(feature = "yaml")]
            Some("yaml" | "yml") => Self::deserialize_yaml(&content)
                .with_context(|| format!("parsing YAML {}", path.display()))?,
            #[cfg(not(feature = "yaml"))]
            Some("yaml" | "yml") => {
                anyhow::bail!(
                    "YAML config requires the 'yaml' feature. Rebuild with: cargo install mcp-proxy --features yaml"
                );
            }
            _ => Self::deserialize_toml(&content)
                .with_context(|| format!("parsing {}", path.display()))?,
        };

        let base = path.parent().unwrap_or(Path::new("."));
        for backend in &mut config.backends {
            if let Some(wasm) = &mut backend.wasm {
                wasm.resolve(base);
            }
        }

        // Import backends from .mcp.json if configured
        if let Some(ref mcp_json_path) = config.proxy.import_backends {
            let mcp_path = if std::path::Path::new(mcp_json_path).is_relative() {
                // Resolve relative to config file directory
                path.parent().unwrap_or(Path::new(".")).join(mcp_json_path)
            } else {
                std::path::PathBuf::from(mcp_json_path)
            };

            let mcp_json = crate::mcp_json::McpJsonConfig::load(&mcp_path)
                .with_context(|| format!("importing backends from {}", mcp_path.display()))?;

            let existing_names: HashSet<String> =
                config.backends.iter().map(|b| b.name.clone()).collect();

            for backend in mcp_json.into_backends()? {
                if !existing_names.contains(&backend.name) {
                    config.backends.push(backend);
                }
            }
        }

        config.source_path = Some(path.to_path_buf());
        config.validate()?;
        Ok(config)
    }

    /// Build a minimal `ProxyConfig` from a `.mcp.json` file.
    ///
    /// This is a convenience mode for quick local development. The proxy name
    /// is derived from the file's parent directory (or the filename itself),
    /// and the server listens on `127.0.0.1:8080` with no middleware or auth.
    ///
    /// # Examples
    ///
    /// ```no_run
    /// use std::path::Path;
    /// use mcp_proxy::ProxyConfig;
    ///
    /// let config = ProxyConfig::from_mcp_json(Path::new(".mcp.json")).unwrap();
    /// assert_eq!(config.proxy.listen.host, "127.0.0.1");
    /// assert_eq!(config.proxy.listen.port, 8080);
    /// ```
    pub fn from_mcp_json(path: &Path) -> Result<Self> {
        let mcp_json = crate::mcp_json::McpJsonConfig::load(path)?;
        let backends = mcp_json.into_backends()?;

        // Derive a proxy name from the parent directory or filename
        let name = path
            .parent()
            .and_then(|p| p.file_name())
            .or_else(|| path.file_stem())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "mcp-proxy".to_string());

        let config = Self {
            proxy: ProxySettings {
                name,
                version: default_version(),
                separator: default_separator(),
                listen: ListenConfig {
                    host: default_host(),
                    port: default_port(),
                },
                instructions: None,
                shutdown_timeout_seconds: default_shutdown_timeout(),
                hot_reload: false,
                import_backends: None,
                rate_limit: None,
                tool_discovery: false,
                tool_exposure: ToolExposure::default(),
            },
            backends,
            auth: None,
            performance: PerformanceConfig::default(),
            security: SecurityConfig::default(),
            cache: CacheBackendConfig::default(),
            observability: ObservabilityConfig::default(),
            composite_tools: Vec::new(),
            source_path: Some(path.to_path_buf()),
        };

        config.validate()?;
        Ok(config)
    }

    /// Parse and validate a config from a TOML string.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_proxy::ProxyConfig;
    ///
    /// let config = ProxyConfig::parse(r#"
    ///     [proxy]
    ///     name = "my-proxy"
    ///     [proxy.listen]
    ///
    ///     [[backends]]
    ///     name = "echo"
    ///     transport = "stdio"
    ///     command = "echo"
    /// "#).unwrap();
    ///
    /// assert_eq!(config.proxy.name, "my-proxy");
    /// assert_eq!(config.backends.len(), 1);
    /// ```
    pub fn parse(toml: &str) -> Result<Self> {
        let config = Self::deserialize_toml(toml).context("parsing config")?;
        config.validate()?;
        Ok(config)
    }

    /// Parse and validate a config from a YAML string.
    ///
    /// # Examples
    ///
    /// ```
    /// use mcp_proxy::ProxyConfig;
    ///
    /// let config = ProxyConfig::parse_yaml(r#"
    /// proxy:
    ///   name: my-proxy
    ///   listen:
    ///     host: "127.0.0.1"
    ///     port: 8080
    /// backends:
    ///   - name: echo
    ///     transport: stdio
    ///     command: echo
    /// "#).unwrap();
    ///
    /// assert_eq!(config.proxy.name, "my-proxy");
    /// ```
    #[cfg(feature = "yaml")]
    pub fn parse_yaml(yaml: &str) -> Result<Self> {
        let config = Self::deserialize_yaml(yaml).context("parsing YAML config")?;
        config.validate()?;
        Ok(config)
    }

    fn validate(&self) -> Result<()> {
        crate::config_validation::validate(self)?;
        self.performance.coalesce.validate()?;
        for backend in &self.backends {
            if let Some(retry) = &backend.retry {
                crate::retry::validate_config(retry)?;
            }
        }
        if let Some(
            AuthConfig::Jwt {
                issuer,
                audience,
                roles,
                role_mapping,
                ..
            }
            | AuthConfig::OAuth {
                issuer,
                audience,
                roles,
                role_mapping,
                ..
            },
        ) = &self.auth
        {
            validate_oauth_identity(issuer, "auth.issuer")?;
            validate_oauth_identity(audience, "auth.audience")?;
            validate_rbac(roles, role_mapping.as_ref())?;
        }

        crate::management::validate(self)?;
        if self.backends.is_empty() {
            anyhow::bail!("at least one backend is required");
        }

        // Validate bearer auth config
        if let Some(AuthConfig::Bearer {
            tokens,
            scoped_tokens,
        }) = &self.auth
        {
            if tokens.is_empty() && scoped_tokens.is_empty() {
                anyhow::bail!(
                    "bearer auth requires at least one token in 'tokens' or 'scoped_tokens'"
                );
            }
            // Check for duplicate tokens across both lists
            let mut seen_tokens = HashSet::new();
            for t in tokens {
                if !seen_tokens.insert(t.as_str()) {
                    anyhow::bail!("duplicate bearer token in 'tokens'");
                }
            }
            for st in scoped_tokens {
                if !seen_tokens.insert(st.token.as_str()) {
                    anyhow::bail!(
                        "duplicate bearer token (appears in both 'tokens' and 'scoped_tokens' or duplicated within 'scoped_tokens')"
                    );
                }
                if !st.allow_tools.is_empty() && !st.deny_tools.is_empty() {
                    anyhow::bail!(
                        "scoped_tokens: cannot specify both allow_tools and deny_tools for the same token"
                    );
                }
                validate_tool_patterns("scoped_tokens.allow_tools", &st.allow_tools)?;
                validate_tool_patterns("scoped_tokens.deny_tools", &st.deny_tools)?;
            }
        }

        // Validate OAuth config
        if let Some(AuthConfig::OAuth {
            token_validation,
            client_id,
            client_secret,
            ..
        }) = &self.auth
            && matches!(
                token_validation,
                TokenValidationStrategy::Introspection | TokenValidationStrategy::Both
            )
            && (client_id.is_none() || client_secret.is_none())
        {
            anyhow::bail!("OAuth introspection requires both 'client_id' and 'client_secret'");
        }

        // Preserve the explicit management-credential requirement for JWT/OAuth.
        if matches!(
            &self.auth,
            Some(AuthConfig::Jwt { .. }) | Some(AuthConfig::OAuth { .. })
        ) && self.security.admin_token.is_none()
        {
            anyhow::bail!(
                "security.admin_token is required when auth.type is 'jwt' or 'oauth': \
                 set a dedicated management credential (supports ${{ENV_VAR}})."
            );
        }

        // Check for duplicate backend names
        let mut seen_names = HashSet::new();
        for backend in &self.backends {
            if !seen_names.insert(&backend.name) {
                anyhow::bail!("duplicate backend name '{}'", backend.name);
            }
        }

        for backend in &self.backends {
            if !backend.headers.is_empty()
                && matches!(
                    backend.transport,
                    TransportType::Stdio | TransportType::Wasm
                )
            {
                anyhow::bail!(
                    "backend '{}': headers require HTTP or WebSocket transport",
                    backend.name
                );
            }
            let mut header_names = HashSet::new();
            for (name, value) in &backend.headers {
                axum::http::HeaderName::try_from(name.as_str())
                    .with_context(|| format!("backend '{}': invalid header name", backend.name))?;
                if !header_names.insert(name.to_ascii_lowercase()) {
                    anyhow::bail!(
                        "backend '{}': duplicate header name '{}'",
                        backend.name,
                        name
                    );
                }
                axum::http::HeaderValue::try_from(value.as_str()).map_err(|_| {
                    anyhow::anyhow!(
                        "backend '{}': invalid value for header '{}'",
                        backend.name,
                        name
                    )
                })?;
            }
            match backend.transport {
                TransportType::Stdio => {
                    if backend.command.is_none() {
                        anyhow::bail!(
                            "backend '{}': stdio transport requires 'command'",
                            backend.name
                        );
                    }
                }
                TransportType::Http => {
                    if backend.url.is_none() {
                        anyhow::bail!("backend '{}': http transport requires 'url'", backend.name);
                    }
                }
                TransportType::Websocket => {
                    if backend.url.is_none() {
                        anyhow::bail!(
                            "backend '{}': websocket transport requires 'url'",
                            backend.name
                        );
                    }
                }
                TransportType::Wasm => {
                    if !cfg!(feature = "wasm") {
                        anyhow::bail!(
                            "backend '{}': wasm transport requires the 'wasm' feature. \
                             Rebuild with: cargo install mcp-proxy --features wasm",
                            backend.name
                        );
                    }
                    if backend.wasm.is_none() {
                        anyhow::bail!(
                            "backend '{}': wasm transport requires a [backends.wasm] table \
                             with 'dir'",
                            backend.name
                        );
                    }
                    if backend.command.is_some() || backend.url.is_some() {
                        anyhow::bail!(
                            "backend '{}': wasm transport takes neither 'command' nor 'url'",
                            backend.name
                        );
                    }
                }
            }
            if backend.wasm.is_some() && !matches!(backend.transport, TransportType::Wasm) {
                anyhow::bail!(
                    "backend '{}': [backends.wasm] requires transport = \"wasm\"",
                    backend.name
                );
            }

            if let Some(cb) = &backend.circuit_breaker
                && (!cb.failure_rate_threshold.is_finite()
                    || cb.failure_rate_threshold <= 0.0
                    || cb.failure_rate_threshold > 1.0)
            {
                anyhow::bail!(
                    "backend '{}': circuit_breaker.failure_rate_threshold must be in (0.0, 1.0]",
                    backend.name
                );
            }

            if let Some(cb) = &backend.circuit_breaker
                && cb.minimum_calls == 0
            {
                anyhow::bail!(
                    "backend '{}': circuit_breaker.minimum_calls must be > 0",
                    backend.name
                );
            }

            if let Some(rl) = &backend.rate_limit
                && rl.period_seconds == 0
            {
                anyhow::bail!(
                    "backend '{}': rate_limit.period_seconds must be > 0",
                    backend.name
                );
            }

            if let Some(rl) = &backend.rate_limit
                && rl.requests == 0
            {
                anyhow::bail!(
                    "backend '{}': rate_limit.requests must be > 0",
                    backend.name
                );
            }

            if let Some(cc) = &backend.concurrency
                && cc.max_concurrent == 0
            {
                anyhow::bail!(
                    "backend '{}': concurrency.max_concurrent must be > 0",
                    backend.name
                );
            }

            if !backend.expose_tools.is_empty() && !backend.hide_tools.is_empty() {
                anyhow::bail!(
                    "backend '{}': cannot specify both expose_tools and hide_tools",
                    backend.name
                );
            }
            if !backend.expose_resources.is_empty() && !backend.hide_resources.is_empty() {
                anyhow::bail!(
                    "backend '{}': cannot specify both expose_resources and hide_resources",
                    backend.name
                );
            }
            if !backend.expose_prompts.is_empty() && !backend.hide_prompts.is_empty() {
                anyhow::bail!(
                    "backend '{}': cannot specify both expose_prompts and hide_prompts",
                    backend.name
                );
            }
        }

        // Validate mirror_of references
        let backend_names: HashSet<&str> = self.backends.iter().map(|b| b.name.as_str()).collect();
        for backend in &self.backends {
            if let Some(ref source) = backend.mirror_of {
                if !backend_names.contains(source.as_str()) {
                    anyhow::bail!(
                        "backend '{}': mirror_of references unknown backend '{}'",
                        backend.name,
                        source
                    );
                }
                if source == &backend.name {
                    anyhow::bail!(
                        "backend '{}': mirror_of cannot reference itself",
                        backend.name
                    );
                }
                if backend.mirror_percent > 100 {
                    anyhow::bail!(
                        "backend '{}': mirror_percent must be 0-100, got {}",
                        backend.name,
                        backend.mirror_percent
                    );
                }
            }
        }

        // Validate failover_for references
        for backend in &self.backends {
            if let Some(ref primary) = backend.failover_for {
                if !backend_names.contains(primary.as_str()) {
                    anyhow::bail!(
                        "backend '{}': failover_for references unknown backend '{}'",
                        backend.name,
                        primary
                    );
                }
                if primary == &backend.name {
                    anyhow::bail!(
                        "backend '{}': failover_for cannot reference itself",
                        backend.name
                    );
                }
            }
        }

        // Validate composite tools
        {
            let mut composite_names = HashSet::new();
            for ct in &self.composite_tools {
                if ct.name.is_empty() {
                    anyhow::bail!("composite_tools: name must not be empty");
                }
                if ct.tools.is_empty() {
                    anyhow::bail!(
                        "composite_tools '{}': must reference at least one tool",
                        ct.name
                    );
                }
                if !composite_names.insert(&ct.name) {
                    anyhow::bail!("duplicate composite_tools name '{}'", ct.name);
                }
            }
        }

        // Validate canary_of references
        for backend in &self.backends {
            if let Some(ref primary) = backend.canary_of {
                if !backend_names.contains(primary.as_str()) {
                    anyhow::bail!(
                        "backend '{}': canary_of references unknown backend '{}'",
                        backend.name,
                        primary
                    );
                }
                if primary == &backend.name {
                    anyhow::bail!(
                        "backend '{}': canary_of cannot reference itself",
                        backend.name
                    );
                }
                if backend.weight == 0 || backend.weight > 100 {
                    anyhow::bail!(
                        "backend '{}': weight must be 1-100, got {}",
                        backend.name,
                        backend.weight
                    );
                }
            }
        }

        // Validate websocket transport requires the websocket feature, so
        // --check predicts the startup failure instead of passing configs
        // the binary will refuse to run (#229). Startup keeps its own bail
        // as a second line of defense.
        #[cfg(not(feature = "websocket"))]
        for backend in &self.backends {
            if matches!(backend.transport, TransportType::Websocket) {
                anyhow::bail!(
                    "backend '{}': transport = \"websocket\" requires the 'websocket' feature. \
                     Rebuild with: cargo install mcp-proxy --features websocket",
                    backend.name
                );
            }
        }

        // Validate tool_exposure = "search" requires the discovery feature
        #[cfg(not(feature = "discovery"))]
        if self.proxy.tool_exposure == ToolExposure::Search {
            anyhow::bail!(
                "tool_exposure = \"search\" requires the 'discovery' feature. \
                 Rebuild with: cargo install mcp-proxy --features discovery"
            );
        }

        // Validate param_overrides
        for backend in &self.backends {
            let mut seen_tools = HashSet::new();
            for po in &backend.param_overrides {
                if po.tool.is_empty() {
                    anyhow::bail!(
                        "backend '{}': param_overrides.tool must not be empty",
                        backend.name
                    );
                }
                if !seen_tools.insert(&po.tool) {
                    anyhow::bail!(
                        "backend '{}': duplicate param_overrides for tool '{}'",
                        backend.name,
                        po.tool
                    );
                }
                // Hidden params that have no default are a warning-level concern,
                // but renamed params that conflict with hide are an error.
                for hidden in &po.hide {
                    if po.rename.contains_key(hidden) {
                        anyhow::bail!(
                            "backend '{}': param_overrides for tool '{}': \
                             parameter '{}' cannot be both hidden and renamed",
                            backend.name,
                            po.tool,
                            hidden
                        );
                    }
                }
                // Check for rename target conflicts (two originals mapping to same name)
                let mut rename_targets = HashSet::new();
                for target in po.rename.values() {
                    if !rename_targets.insert(target) {
                        anyhow::bail!(
                            "backend '{}': param_overrides for tool '{}': \
                             duplicate rename target '{}'",
                            backend.name,
                            po.tool,
                            target
                        );
                    }
                }
            }
        }

        crate::config_validation::validate_features(self)?;
        Ok(())
    }

    /// Resolve required whole-value `${VAR_NAME}` references and validate runtime values.
    ///
    /// Applies to backend environment values, headers and bearer credentials,
    /// inbound bearer/scoped tokens, `security.admin_token`, and OAuth client
    /// secrets. Missing, empty, non-Unicode, malformed, embedded, and recursively
    /// unresolved references fail with a redacted [`EnvResolutionError`].
    /// Resolved credentials, token uniqueness, and header values are validated
    /// before use. On any failure, the original configuration is retained.
    ///
    /// Parsing/loading permits templates. CLI startup and `--check`, library
    /// construction, management validation/update, and reload require resolution.
    /// Library callers using this method directly must now handle its result.
    pub fn resolve_env_vars(&mut self) -> Result<()> {
        self.prepare()
    }

    /// Prepare configuration for this build before starting any runtime work.
    ///
    /// Validates the complete configuration, compiles filters to check syntax,
    /// resolves required secrets, then revalidates resolved values. CLI checking
    /// and startup, library/builder construction, reload and management use this
    /// same contract. Direct deserialization or public-field edits never bypass it.
    /// No backend process, connection, cache file or auth discovery is started.
    /// Secret resolution is atomic: failure retains the original configuration.
    ///
    /// Parsing/loading validates structure while permitting secret templates;
    /// call this method for an offline runtime check. Runtime construction calls
    /// it again because public fields can change after an earlier check.
    /// See the [module documentation](crate::config) for limits and migration.
    pub fn prepare(&mut self) -> Result<()> {
        self.validate()?;
        let originals = crate::config_env::resolve(self)?;
        if let Err(error) = self.validate() {
            crate::config_env::restore(self, originals);
            return Err(error);
        }
        Ok(())
    }

    /// Check for `${VAR}` references where the environment variable is not set.
    ///
    /// Returns a list of human-readable warning strings. This method does not
    /// modify the config or fail -- it only reports potential issues. It is not
    /// runtime validation; use [`Self::resolve_env_vars`] and handle its result.
    ///
    /// # Example
    ///
    /// ```
    /// use mcp_proxy::config::ProxyConfig;
    ///
    /// let toml = r#"
    /// [proxy]
    /// name = "test"
    /// [proxy.listen]
    ///
    /// [[backends]]
    /// name = "svc"
    /// transport = "stdio"
    /// command = "echo"
    /// bearer_token = "${UNSET_VAR}"
    /// "#;
    ///
    /// let config = ProxyConfig::parse(toml).unwrap();
    /// let warnings = config.check_env_vars();
    /// assert!(!warnings.is_empty());
    /// ```
    pub fn check_env_vars(&self) -> Vec<String> {
        fn is_unset_env_ref(value: &str) -> Option<&str> {
            let var_name = value.strip_prefix("${").and_then(|s| s.strip_suffix('}'))?;
            if std::env::var(var_name).is_err() {
                Some(var_name)
            } else {
                None
            }
        }

        let mut warnings = Vec::new();

        for backend in &self.backends {
            // backend.bearer_token
            if let Some(ref token) = backend.bearer_token
                && let Some(var) = is_unset_env_ref(token)
            {
                warnings.push(format!(
                    "backend '{}': bearer_token references unset env var '{}'",
                    backend.name, var
                ));
            }
            // backend.headers values
            for (key, value) in &backend.headers {
                if let Some(var) = is_unset_env_ref(value) {
                    warnings.push(format!(
                        "backend '{}': headers.{} references unset env var '{}'",
                        backend.name, key, var
                    ));
                }
            }
            // backend.env values
            for (key, value) in &backend.env {
                if let Some(var) = is_unset_env_ref(value) {
                    warnings.push(format!(
                        "backend '{}': env.{} references unset env var '{}'",
                        backend.name, key, var
                    ));
                }
            }
        }

        if let Some(token) = &self.security.admin_token
            && let Some(var) = is_unset_env_ref(token)
        {
            warnings.push(format!(
                "security.admin_token references unset env var '{}'",
                var
            ));
        }

        match &self.auth {
            Some(AuthConfig::Bearer {
                tokens,
                scoped_tokens,
            }) => {
                for (i, token) in tokens.iter().enumerate() {
                    if let Some(var) = is_unset_env_ref(token) {
                        warnings.push(format!(
                            "auth.bearer: tokens[{}] references unset env var '{}'",
                            i, var
                        ));
                    }
                }
                for (i, st) in scoped_tokens.iter().enumerate() {
                    if let Some(var) = is_unset_env_ref(&st.token) {
                        warnings.push(format!(
                            "auth.bearer: scoped_tokens[{}] references unset env var '{}'",
                            i, var
                        ));
                    }
                }
            }
            Some(AuthConfig::OAuth {
                client_secret: Some(secret),
                ..
            }) => {
                if let Some(var) = is_unset_env_ref(secret) {
                    warnings.push(format!(
                        "auth.oauth: client_secret references unset env var '{}'",
                        var
                    ));
                }
            }
            _ => {}
        }

        warnings
    }
}

#[cfg(test)]
mod tests {
    #[cfg(feature = "oauth")]
    #[test]
    fn rbac_configuration_rejects_incomplete_and_ambiguous_policies() {
        let base = r#"
[proxy]
name = "rbac-validation"
[proxy.listen]
[security]
admin_token = "fixture-admin"
[[backends]]
name = "api"
transport = "http"
url = "http://127.0.0.1:9999/"
[auth]
type = "AUTH_TYPE"
issuer = "https://issuer.example.test"
audience = "https://resource.example.test/mcp"
jwks_uri = "https://issuer.example.test/keys"
"#;
        let roles = "[[auth.roles]]\nname = 'reader'\n";
        let mapping = "[auth.role_mapping]\nclaim = 'scope'\nmapping = { read = 'reader' }\n";
        for auth_type in ["jwt", "oauth"] {
            let base = base.replace("AUTH_TYPE", auth_type);
            ProxyConfig::parse(&base).unwrap();
            assert!(ProxyConfig::parse(&format!("{base}{roles}{mapping}")).is_ok());
            for policy in [
                roles.to_string(),
                mapping.to_string(),
                format!("{roles}{roles}{mapping}"),
                format!("{}{mapping}", roles.replace("'reader'", "''")),
                format!("{}{mapping}", roles.replace("'reader'", "' reader'")),
                format!("{roles}{}", mapping.replace("'scope'", "''")),
                format!("{roles}{}", mapping.replace("read = 'reader'", "")),
                format!(
                    "{roles}{}",
                    mapping.replace("read = 'reader'", "read = 'sentinel-undefined'")
                ),
                format!("{roles}{}", mapping.replace("read =", "'' =")),
            ] {
                let error = ProxyConfig::parse(&format!("{base}{policy}")).unwrap_err();
                assert!(error.to_string().contains("auth.role"), "{error}");
                assert!(!format!("{error:#} {error:?}").contains("sentinel-undefined"));
            }
        }
    }

    #[test]
    fn oauth_identities_are_public_urls_with_loopback_development_support() {
        for value in [
            "https://gateway.example.com/mcp",
            "http://127.0.0.1:8080/mcp",
            "http://localhost:8080",
            "http://[::1]:8080/mcp",
        ] {
            assert!(super::validate_oauth_identity(value, "auth.audience").is_ok());
        }
        for value in [
            "gateway",
            "",
            "http://remote.example.com/mcp",
            "https://sentinel:secret@example.com/mcp",
            "https://example.com/?sentinel=secret",
            "https://example.com/#sentinel",
            " https://example.com/mcp",
        ] {
            let error = super::validate_oauth_identity(value, "auth.audience").unwrap_err();
            assert!(error.to_string().contains("auth.audience"));
            assert!(!format!("{error:?} {error}").contains("sentinel"));
        }
    }

    use super::*;

    fn minimal_config() -> &'static str {
        r#"
        [proxy]
        name = "test"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#
    }

    fn wasm_config(backend: &str) -> String {
        format!(
            "[proxy]\nname = 'test'\n[proxy.listen]\n[[backends]]\nname = 'sandboxed'\n{backend}"
        )
    }

    #[test]
    fn wasm_table_requires_wasm_transport() {
        let err = ProxyConfig::parse(&wasm_config(
            "transport = 'stdio'\ncommand = 'echo'\n[backends.wasm]\ndir = 'guests'\n",
        ))
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("requires transport = \"wasm\""),
            "{err:#}"
        );
    }

    #[test]
    fn wasm_config_defaults_and_relative_paths() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy.toml");
        std::fs::write(
            &path,
            wasm_config(
                "transport = 'wasm'\n[backends.wasm]\ndir = 'guests'\njs_runtime = 'rt.wasm'\n",
            ),
        )
        .unwrap();
        let result = ProxyConfig::load(&path);
        if !cfg!(feature = "wasm") {
            let err = result.unwrap_err();
            assert!(format!("{err:#}").contains("'wasm' feature"), "{err:#}");
            return;
        }
        let config = result.unwrap();
        let wasm = config.backends[0].wasm.as_ref().unwrap();
        assert_eq!(wasm.dir, dir.path().join("guests"));
        assert_eq!(
            wasm.js_runtime.as_deref(),
            Some(dir.path().join("rt.wasm").as_path())
        );
        assert!(!wasm.watch);
        assert_eq!(wasm.memory_mb, 64);
        assert_eq!(wasm.cpu_ms, 5_000);
    }

    #[cfg(feature = "wasm")]
    #[test]
    fn empty_wasm_dir_is_rejected() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy.toml");
        std::fs::write(
            &path,
            wasm_config("transport = 'wasm'\n[backends.wasm]\ndir = ''\n"),
        )
        .unwrap();
        let err = ProxyConfig::load(&path)
            .and_then(|mut config| config.prepare())
            .unwrap_err();
        assert!(format!("{err:#}").contains("must not be empty"), "{err:#}");
    }

    #[cfg(feature = "wasm")]
    #[test]
    fn wasm_transport_requires_its_table_and_no_command() {
        let err = ProxyConfig::parse(&wasm_config("transport = 'wasm'\n")).unwrap_err();
        assert!(format!("{err:#}").contains("[backends.wasm]"), "{err:#}");
        let err = ProxyConfig::parse(&wasm_config(
            "transport = 'wasm'\ncommand = 'echo'\n[backends.wasm]\ndir = 'guests'\n",
        ))
        .unwrap_err();
        assert!(
            format!("{err:#}").contains("neither 'command' nor 'url'"),
            "{err:#}"
        );
    }

    #[test]
    fn reject_invalid_resilience_builder_config() {
        let base = "[proxy]\nname = 'test'\n[proxy.listen]\n[[backends]]\nname = 'api'\ntransport = 'http'\nurl = 'http://localhost:1'\n";
        for extra in [
            "[backends.circuit_breaker]\nminimum_calls = 0",
            "[backends.circuit_breaker]\nfailure_rate_threshold = nan",
            "[backends.rate_limit]\nrequests = 1\nperiod_seconds = 0",
        ] {
            assert!(ProxyConfig::parse(&format!("{base}{extra}")).is_err());
        }
    }

    #[test]
    fn test_parse_minimal_config() {
        let config = ProxyConfig::parse(minimal_config()).unwrap();
        assert_eq!(config.proxy.name, "test");
        assert_eq!(config.proxy.version, "0.1.0"); // default
        assert_eq!(config.proxy.separator, "/"); // default
        assert_eq!(config.proxy.listen.host, "127.0.0.1"); // default
        assert_eq!(config.proxy.listen.port, 8080); // default
        assert_eq!(config.proxy.shutdown_timeout_seconds, 30); // default
        assert!(!config.proxy.hot_reload); // default false
        assert_eq!(config.backends.len(), 1);
        assert_eq!(config.backends[0].name, "echo");
        assert!(config.auth.is_none());
        assert!(!config.observability.audit);
        assert!(!config.observability.metrics.enabled);
    }

    #[cfg(all(feature = "otel", feature = "metrics"))]
    #[test]
    fn test_parse_full_config() {
        let toml = r#"
        [proxy]
        name = "full-gw"
        version = "2.0.0"
        separator = "."
        shutdown_timeout_seconds = 60
        hot_reload = true
        instructions = "A test proxy"
        [proxy.listen]
        host = "0.0.0.0"
        port = 9090

        [[backends]]
        name = "files"
        transport = "stdio"
        command = "file-server"
        args = ["--root", "/tmp"]
        expose_tools = ["read_file"]

        [backends.env]
        LOG_LEVEL = "debug"

        [backends.timeout]
        seconds = 30

        [backends.concurrency]
        max_concurrent = 5

        [backends.rate_limit]
        requests = 100
        period_seconds = 10

        [backends.circuit_breaker]
        failure_rate_threshold = 0.5
        minimum_calls = 10
        wait_duration_seconds = 60
        permitted_calls_in_half_open = 2

        [backends.cache]
        resource_ttl_seconds = 300
        tool_ttl_seconds = 60
        max_entries = 500

        [[backends.aliases]]
        from = "read_file"
        to = "read"

        [[backends]]
        name = "remote"
        transport = "http"
        url = "http://localhost:3000"

        [observability]
        audit = true
        log_level = "debug"
        json_logs = true

        [observability.metrics]
        enabled = true

        [observability.tracing]
        enabled = true
        endpoint = "http://jaeger:4318/v1/traces"
        service_name = "test-gw"

        [performance]
        coalesce_requests = true

        [security]
        max_argument_size = 1048576
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(config.proxy.name, "full-gw");
        assert_eq!(config.proxy.version, "2.0.0");
        assert_eq!(config.proxy.separator, ".");
        assert_eq!(config.proxy.shutdown_timeout_seconds, 60);
        assert!(config.proxy.hot_reload);
        assert_eq!(config.proxy.instructions.as_deref(), Some("A test proxy"));
        assert_eq!(config.proxy.listen.host, "0.0.0.0");
        assert_eq!(config.proxy.listen.port, 9090);

        assert_eq!(config.backends.len(), 2);

        let files = &config.backends[0];
        assert_eq!(files.command.as_deref(), Some("file-server"));
        assert_eq!(files.args, vec!["--root", "/tmp"]);
        assert_eq!(files.expose_tools, vec!["read_file"]);
        assert_eq!(files.env.get("LOG_LEVEL").unwrap(), "debug");
        assert_eq!(files.timeout.as_ref().unwrap().seconds, 30);
        assert_eq!(files.concurrency.as_ref().unwrap().max_concurrent, 5);
        assert_eq!(files.rate_limit.as_ref().unwrap().requests, 100);
        assert_eq!(files.cache.as_ref().unwrap().resource_ttl_seconds, 300);
        assert_eq!(files.cache.as_ref().unwrap().tool_ttl_seconds, 60);
        assert_eq!(files.cache.as_ref().unwrap().max_entries, 500);
        assert_eq!(files.aliases.len(), 1);
        assert_eq!(files.aliases[0].from, "read_file");
        assert_eq!(files.aliases[0].to, "read");

        let cb = files.circuit_breaker.as_ref().unwrap();
        assert_eq!(cb.failure_rate_threshold, 0.5);
        assert_eq!(cb.minimum_calls, 10);
        assert_eq!(cb.wait_duration_seconds, 60);
        assert_eq!(cb.permitted_calls_in_half_open, 2);

        let remote = &config.backends[1];
        assert_eq!(remote.url.as_deref(), Some("http://localhost:3000"));

        assert!(config.observability.audit);
        assert_eq!(config.observability.log_level, "debug");
        assert!(config.observability.json_logs);
        assert!(config.observability.metrics.enabled);
        assert!(config.observability.tracing.enabled);
        assert_eq!(
            config.observability.tracing.endpoint,
            "http://jaeger:4318/v1/traces"
        );

        assert!(config.performance.coalesce_requests);
        assert_eq!(config.security.max_argument_size, Some(1048576));
    }

    #[test]
    fn test_parse_bearer_auth() {
        let toml = r#"
        [proxy]
        name = "auth-gw"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "bearer"
        tokens = ["token-1", "token-2"]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::Bearer { tokens, .. }) => {
                assert_eq!(tokens, &["token-1", "token-2"]);
            }
            other => panic!("expected Bearer auth, got: {:?}", other),
        }
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_parse_jwt_auth_with_rbac() {
        let toml = r#"
        [proxy]
        name = "jwt-gw"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "jwt"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        jwks_uri = "https://auth.example.com/.well-known/jwks.json"

        [[auth.roles]]
        name = "reader"
        allow_tools = ["echo/read"]

        [[auth.roles]]
        name = "admin"

        [auth.role_mapping]
        claim = "scope"
        mapping = { "mcp:read" = "reader", "mcp:admin" = "admin" }

        [security]
        admin_token = "admin-secret"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::Jwt {
                issuer,
                audience,
                jwks_uri,
                roles,
                role_mapping,
            }) => {
                assert_eq!(issuer, "https://auth.example.com");
                assert_eq!(audience, "https://mcp.example.com/mcp");
                assert_eq!(jwks_uri, "https://auth.example.com/.well-known/jwks.json");
                assert_eq!(roles.len(), 2);
                assert_eq!(roles[0].name, "reader");
                assert_eq!(roles[0].allow_tools, vec!["echo/read"]);
                let mapping = role_mapping.as_ref().unwrap();
                assert_eq!(mapping.claim, "scope");
                assert_eq!(mapping.mapping.get("mcp:read").unwrap(), "reader");
            }
            other => panic!("expected Jwt auth, got: {:?}", other),
        }
    }

    // ========================================================================
    // Validation errors
    // ========================================================================

    #[test]
    fn test_reject_no_backends() {
        let toml = r#"
        [proxy]
        name = "empty"
        [proxy.listen]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("at least one backend"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_stdio_without_command() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "broken"
        transport = "stdio"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("stdio transport requires 'command'"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_http_without_url() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "broken"
        transport = "http"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("http transport requires 'url'"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_invalid_circuit_breaker_threshold() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"

        [backends.circuit_breaker]
        failure_rate_threshold = 1.5
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("failure_rate_threshold must be in (0.0, 1.0]"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_zero_rate_limit() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"

        [backends.rate_limit]
        requests = 0
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("rate_limit.requests must be > 0"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_zero_concurrency() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"

        [backends.concurrency]
        max_concurrent = 0
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("concurrency.max_concurrent must be > 0"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_expose_and_hide_tools() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        expose_tools = ["read"]
        hide_tools = ["write"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("cannot specify both expose_tools and hide_tools"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_expose_and_hide_resources() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        expose_resources = ["file:///a"]
        hide_resources = ["file:///b"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("cannot specify both expose_resources and hide_resources"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_expose_and_hide_prompts() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        expose_prompts = ["help"]
        hide_prompts = ["admin"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("cannot specify both expose_prompts and hide_prompts"),
            "unexpected error: {err}"
        );
    }

    // ========================================================================
    // Env var resolution
    // ========================================================================

    #[test]
    fn test_resolve_env_vars() {
        // SAFETY: test runs single-threaded, no other threads reading this var
        unsafe { std::env::set_var("MCP_GW_TEST_TOKEN", "secret-123") };

        let toml = r#"
        [proxy]
        name = "env-test"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"

        [backends.env]
        API_TOKEN = "${MCP_GW_TEST_TOKEN}"
        STATIC_VAL = "unchanged"
        "#;

        let mut config = ProxyConfig::parse(toml).unwrap();
        config.resolve_env_vars().unwrap();

        assert_eq!(
            config.backends[0].env.get("API_TOKEN").unwrap(),
            "secret-123"
        );
        assert_eq!(
            config.backends[0].env.get("STATIC_VAL").unwrap(),
            "unchanged"
        );

        // SAFETY: same as above
        unsafe { std::env::remove_var("MCP_GW_TEST_TOKEN") };
    }

    #[test]
    fn reject_invalid_or_unsupported_headers() {
        let base = "[proxy]\nname = 'test'\n[proxy.listen]\n[[backends]]\nname = 'api'\ntransport = 'http'\nurl = 'http://localhost:1'\n";
        for extra in [
            "headres = {}",
            "[backends.headers]\n'bad name' = 'value'",
            "[backends.headers]\nX = 'value'\nx = 'other'",
            "[backends.headers]\nX = \"line\\nvalue\"",
        ] {
            assert!(
                ProxyConfig::parse(&format!("{base}{extra}")).is_err(),
                "accepted: {extra}"
            );
        }
        let stdio = "[proxy]\nname = 'test'\n[proxy.listen]\n[[backends]]\nname = 'local'\ntransport = 'stdio'\ncommand = 'echo'\nheaders = { X = 'value' }";
        assert!(ProxyConfig::parse(stdio).is_err());
    }

    #[test]
    fn test_parse_backend_headers() {
        let toml = r#"
        [proxy]
        name = "hdr-gw"
        [proxy.listen]

        [[backends]]
        name = "signoz"
        transport = "http"
        url = "http://localhost:3000"
        bearer_token = "tok"

        [backends.headers]
        "X-API-Key" = "key123"
        "X-Tenant" = "acme"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let headers = &config.backends[0].headers;
        assert_eq!(headers.get("X-API-Key").map(String::as_str), Some("key123"));
        assert_eq!(headers.get("X-Tenant").map(String::as_str), Some("acme"));
        assert!(config.backends[0].bearer_token.is_some());
        // backends without a headers block default to empty
        let empty = ProxyConfig::parse(
            r#"
        [proxy]
        name = "g"
        [proxy.listen]

        [[backends]]
        name = "db"
        transport = "http"
        url = "http://localhost:1"
        "#,
        )
        .unwrap();
        assert!(empty.backends[0].headers.is_empty());
    }

    #[test]
    fn test_resolve_headers_env_var() {
        unsafe { std::env::set_var("MCP_GW_TEST_HEADER", "resolved-value") };
        let toml = r#"
        [proxy]
        name = "hdr-env-gw"
        [proxy.listen]

        [[backends]]
        name = "signoz"
        transport = "http"
        url = "http://localhost:3000"

        [backends.headers]
        "X-API-Key" = "${MCP_GW_TEST_HEADER}"
        "X-Literal" = "plain"
        "#;
        let mut config = ProxyConfig::parse(toml).unwrap();
        config.resolve_env_vars().unwrap();
        unsafe { std::env::remove_var("MCP_GW_TEST_HEADER") };
        let headers = &config.backends[0].headers;
        assert_eq!(
            headers.get("X-API-Key").map(String::as_str),
            Some("resolved-value")
        );
        assert_eq!(headers.get("X-Literal").map(String::as_str), Some("plain"));
    }

    #[test]
    fn test_parse_bearer_token_with_forwarding_disabled() {
        let toml = r#"
        [proxy]
        name = "token-gw"
        [proxy.listen]

        [[backends]]
        name = "github"
        transport = "http"
        url = "http://localhost:3000"
        bearer_token = "ghp_abc123"
        forward_auth = false

        [[backends]]
        name = "db"
        transport = "http"
        url = "http://localhost:5432"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(
            config.backends[0].bearer_token.as_deref(),
            Some("ghp_abc123")
        );
        assert!(!config.backends[0].forward_auth);
        assert!(config.backends[1].bearer_token.is_none());
        assert!(!config.backends[1].forward_auth);
    }

    #[test]
    fn test_resolve_bearer_token_env_var() {
        unsafe { std::env::set_var("MCP_GW_TEST_BEARER", "resolved-token") };

        let toml = r#"
        [proxy]
        name = "env-token"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "http"
        url = "http://localhost:3000"
        bearer_token = "${MCP_GW_TEST_BEARER}"
        "#;

        let mut config = ProxyConfig::parse(toml).unwrap();
        config.resolve_env_vars().unwrap();

        assert_eq!(
            config.backends[0].bearer_token.as_deref(),
            Some("resolved-token")
        );

        unsafe { std::env::remove_var("MCP_GW_TEST_BEARER") };
    }

    #[test]
    fn test_parse_outlier_detection() {
        let toml = r#"
        [proxy]
        name = "od-gw"
        [proxy.listen]

        [[backends]]
        name = "flaky"
        transport = "http"
        url = "http://localhost:8080"

        [backends.outlier_detection]
        consecutive_errors = 3
        interval_seconds = 5
        base_ejection_seconds = 60
        max_ejection_percent = 25
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let od = config.backends[0]
            .outlier_detection
            .as_ref()
            .expect("should have outlier_detection");
        assert_eq!(od.consecutive_errors, 3);
        assert_eq!(od.interval_seconds, 5);
        assert_eq!(od.base_ejection_seconds, 60);
        assert_eq!(od.max_ejection_percent, 25);
    }

    #[test]
    fn test_parse_outlier_detection_defaults() {
        let toml = r#"
        [proxy]
        name = "od-gw"
        [proxy.listen]

        [[backends]]
        name = "flaky"
        transport = "http"
        url = "http://localhost:8080"

        [backends.outlier_detection]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let od = config.backends[0]
            .outlier_detection
            .as_ref()
            .expect("should have outlier_detection");
        assert_eq!(od.consecutive_errors, 5);
        assert_eq!(od.interval_seconds, 10);
        assert_eq!(od.base_ejection_seconds, 30);
        assert_eq!(od.max_ejection_percent, 50);
    }

    #[test]
    fn test_parse_mirror_config() {
        let toml = r#"
        [proxy]
        name = "mirror-gw"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "http"
        url = "http://localhost:8080"

        [[backends]]
        name = "api-v2"
        transport = "http"
        url = "http://localhost:8081"
        mirror_of = "api"
        mirror_percent = 10
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert!(config.backends[0].mirror_of.is_none());
        assert_eq!(config.backends[1].mirror_of.as_deref(), Some("api"));
        assert_eq!(config.backends[1].mirror_percent, 10);
    }

    #[test]
    fn test_mirror_percent_defaults_to_100() {
        let toml = r#"
        [proxy]
        name = "mirror-gw"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "http"
        url = "http://localhost:8080"

        [[backends]]
        name = "api-v2"
        transport = "http"
        url = "http://localhost:8081"
        mirror_of = "api"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(config.backends[1].mirror_percent, 100);
    }

    #[test]
    fn test_reject_mirror_unknown_backend() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "api-v2"
        transport = "http"
        url = "http://localhost:8081"
        mirror_of = "nonexistent"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("mirror_of references unknown backend"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_mirror_percent_over_100() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "primary"
        transport = "stdio"
        command = "echo"

        [[backends]]
        name = "mirror"
        transport = "stdio"
        command = "echo"
        mirror_of = "primary"
        mirror_percent = 101
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("mirror_percent must be 0-100"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_canary_weight_over_100() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "primary"
        transport = "stdio"
        command = "echo"

        [[backends]]
        name = "canary"
        transport = "stdio"
        command = "echo"
        canary_of = "primary"
        weight = 101
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("weight must be 1-100"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_mirror_self() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "http"
        url = "http://localhost:8080"
        mirror_of = "api"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("mirror_of cannot reference itself"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_parse_hedging_config() {
        let toml = r#"
        [proxy]
        name = "hedge-gw"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "http"
        url = "http://localhost:8080"

        [backends.hedging]
        delay_ms = 150
        max_hedges = 2
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let hedge = config.backends[0]
            .hedging
            .as_ref()
            .expect("should have hedging");
        assert_eq!(hedge.delay_ms, 150);
        assert_eq!(hedge.max_hedges, 2);
    }

    #[test]
    fn test_parse_hedging_defaults() {
        let toml = r#"
        [proxy]
        name = "hedge-gw"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "http"
        url = "http://localhost:8080"

        [backends.hedging]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let hedge = config.backends[0]
            .hedging
            .as_ref()
            .expect("should have hedging");
        assert_eq!(hedge.delay_ms, 200);
        assert_eq!(hedge.max_hedges, 1);
    }

    // ========================================================================
    // Capability filter building
    // ========================================================================

    #[test]
    fn test_build_filter_allowlist() {
        let toml = r#"
        [proxy]
        name = "filter"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        expose_tools = ["read", "list"]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let filter = config.backends[0]
            .build_filter(&config.proxy.separator)
            .unwrap()
            .expect("should have filter");
        assert_eq!(filter.namespace, "svc/");
        assert!(filter.tool_filter.allows("read"));
        assert!(filter.tool_filter.allows("list"));
        assert!(!filter.tool_filter.allows("delete"));
    }

    #[test]
    fn test_build_filter_denylist() {
        let toml = r#"
        [proxy]
        name = "filter"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        hide_tools = ["delete", "write"]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let filter = config.backends[0]
            .build_filter(&config.proxy.separator)
            .unwrap()
            .expect("should have filter");
        assert!(filter.tool_filter.allows("read"));
        assert!(!filter.tool_filter.allows("delete"));
        assert!(!filter.tool_filter.allows("write"));
    }

    #[test]
    fn test_parse_inject_args() {
        let toml = r#"
        [proxy]
        name = "inject-gw"
        [proxy.listen]

        [[backends]]
        name = "db"
        transport = "http"
        url = "http://localhost:8080"

        [backends.default_args]
        timeout = 30

        [[backends.inject_args]]
        tool = "query"
        args = { read_only = true, max_rows = 1000 }

        [[backends.inject_args]]
        tool = "dangerous_op"
        args = { dry_run = true }
        overwrite = true
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let backend = &config.backends[0];

        assert_eq!(backend.default_args.len(), 1);
        assert_eq!(backend.default_args["timeout"], 30);

        assert_eq!(backend.inject_args.len(), 2);
        assert_eq!(backend.inject_args[0].tool, "query");
        assert_eq!(backend.inject_args[0].args["read_only"], true);
        assert_eq!(backend.inject_args[0].args["max_rows"], 1000);
        assert!(!backend.inject_args[0].overwrite);

        assert_eq!(backend.inject_args[1].tool, "dangerous_op");
        assert_eq!(backend.inject_args[1].args["dry_run"], true);
        assert!(backend.inject_args[1].overwrite);
    }

    #[test]
    fn test_parse_inject_args_defaults_to_empty() {
        let config = ProxyConfig::parse(minimal_config()).unwrap();
        assert!(config.backends[0].default_args.is_empty());
        assert!(config.backends[0].inject_args.is_empty());
    }

    #[test]
    fn test_build_filter_none_when_no_filtering() {
        let config = ProxyConfig::parse(minimal_config()).unwrap();
        assert!(
            config.backends[0]
                .build_filter(&config.proxy.separator)
                .unwrap()
                .is_none()
        );
    }

    #[test]
    fn test_validate_rejects_duplicate_backend_names() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "cat"
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("duplicate backend name"),
            "expected duplicate error, got: {}",
            err
        );
    }

    #[test]
    fn test_validate_global_rate_limit_zero_requests() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]
        [proxy.rate_limit]
        requests = 0

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(err.to_string().contains("requests must be > 0"));
    }

    #[test]
    fn test_validate_jwt_requires_admin_token() {
        // JWT auth without security.admin_token must be rejected: the admin
        // credential requirement for JWT/OAuth remains explicit.
        let toml = r#"
        [proxy]
        name = "jwt-gw"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "jwt"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        jwks_uri = "https://auth.example.com/.well-known/jwks.json"
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("admin_token"),
            "expected admin_token error, got: {err}"
        );
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_validate_jwt_with_admin_token_ok() {
        // Same config with an explicit admin_token validates successfully.
        let toml = r#"
        [proxy]
        name = "jwt-gw"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "jwt"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        jwks_uri = "https://auth.example.com/.well-known/jwks.json"

        [security]
        admin_token = "admin-secret"
        "#;
        assert!(ProxyConfig::parse(toml).is_ok());
    }

    #[test]
    fn test_validate_oauth_requires_admin_token() {
        // OAuth (JWT-validation strategy, so credentials aren't required) without
        // admin_token must also be rejected.
        let toml = r#"
        [proxy]
        name = "oauth-gw"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "oauth"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("admin_token"),
            "expected admin_token error, got: {err}"
        );
    }

    #[test]
    fn test_parse_global_rate_limit() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]
        [proxy.rate_limit]
        requests = 500
        period_seconds = 1

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;
        let config = ProxyConfig::parse(toml).unwrap();
        let rl = config.proxy.rate_limit.unwrap();
        assert_eq!(rl.requests, 500);
        assert_eq!(rl.period_seconds, 1);
    }

    #[test]
    fn name_filter_wildcards_cross_slashes_so_hides_cover_nested_names() {
        let filter = NameFilter::deny_list(["query/*".to_string(), "admin_*".to_string()]).unwrap();
        assert!(!filter.allows("query/nested/deep"));
        assert!(!filter.allows("admin_x/y"));
        assert!(filter.allows("search"));
        let filter = NameFilter::allow_list(["read_{file,dir}".to_string()]).unwrap();
        assert!(filter.allows("read_dir"));
        assert!(!filter.allows("read_link"));
        assert!(NameFilter::deny_list(["broken[".to_string()]).is_err());
    }

    #[test]
    fn test_name_filter_glob_wildcard() {
        let filter = NameFilter::allow_list(["*_file".to_string()]).unwrap();
        assert!(filter.allows("read_file"));
        assert!(filter.allows("write_file"));
        assert!(!filter.allows("query"));
        assert!(!filter.allows("file_read"));
    }

    #[test]
    fn test_name_filter_glob_prefix() {
        let filter = NameFilter::allow_list(["list_*".to_string()]).unwrap();
        assert!(filter.allows("list_files"));
        assert!(filter.allows("list_users"));
        assert!(!filter.allows("get_files"));
    }

    #[test]
    fn test_name_filter_glob_question_mark() {
        let filter = NameFilter::allow_list(["get_?".to_string()]).unwrap();
        assert!(filter.allows("get_a"));
        assert!(filter.allows("get_1"));
        assert!(!filter.allows("get_ab"));
        assert!(!filter.allows("get_"));
    }

    #[test]
    fn test_name_filter_glob_deny_list() {
        let filter = NameFilter::deny_list(["*_delete*".to_string()]).unwrap();
        assert!(filter.allows("read_file"));
        assert!(filter.allows("create_issue"));
        assert!(!filter.allows("force_delete_all"));
        assert!(!filter.allows("soft_delete"));
    }

    #[test]
    fn test_name_filter_glob_exact_match_still_works() {
        let filter = NameFilter::allow_list(["read_file".to_string()]).unwrap();
        assert!(filter.allows("read_file"));
        assert!(!filter.allows("write_file"));
    }

    #[test]
    fn test_name_filter_glob_multiple_patterns() {
        let filter = NameFilter::allow_list(["read_*".to_string(), "list_*".to_string()]).unwrap();
        assert!(filter.allows("read_file"));
        assert!(filter.allows("list_users"));
        assert!(!filter.allows("delete_file"));
    }

    #[test]
    fn test_name_filter_regex_allow_list() {
        let filter =
            NameFilter::allow_list(["re:^list_.*$".to_string(), "re:^get_\\w+$".to_string()])
                .unwrap();
        assert!(filter.allows("list_files"));
        assert!(filter.allows("list_users"));
        assert!(filter.allows("get_item"));
        assert!(!filter.allows("delete_file"));
        assert!(!filter.allows("create_issue"));
    }

    #[test]
    fn test_name_filter_regex_deny_list() {
        let filter = NameFilter::deny_list(["re:^delete_".to_string()]).unwrap();
        assert!(filter.allows("read_file"));
        assert!(filter.allows("list_users"));
        assert!(!filter.allows("delete_file"));
        assert!(!filter.allows("delete_all"));
    }

    #[test]
    fn test_name_filter_mixed_glob_and_regex() {
        let filter =
            NameFilter::allow_list(["read_*".to_string(), "re:^list_\\w+$".to_string()]).unwrap();
        assert!(filter.allows("read_file"));
        assert!(filter.allows("read_dir"));
        assert!(filter.allows("list_users"));
        assert!(!filter.allows("delete_file"));
    }

    #[test]
    fn test_name_filter_regex_invalid_pattern() {
        let result = NameFilter::allow_list(["re:[invalid".to_string()]);
        assert!(result.is_err(), "invalid regex should produce an error");
    }

    #[test]
    fn test_name_filter_regex_partial_match() {
        // Regex without anchors matches substrings
        let filter = NameFilter::allow_list(["re:list".to_string()]).unwrap();
        assert!(filter.allows("list_files"));
        assert!(filter.allows("my_list_tool"));
        assert!(!filter.allows("read_file"));
    }

    #[test]
    fn test_config_parse_regex_filter() {
        let toml = r#"
        [proxy]
        name = "regex-gw"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        expose_tools = ["*_issue", "re:^list_.*$"]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let filter = config.backends[0]
            .build_filter(&config.proxy.separator)
            .unwrap()
            .expect("should have filter");
        assert!(filter.tool_filter.allows("create_issue"));
        assert!(filter.tool_filter.allows("list_files"));
        assert!(filter.tool_filter.allows("list_users"));
        assert!(!filter.tool_filter.allows("delete_file"));
    }

    #[test]
    fn test_parse_param_overrides() {
        let toml = r#"
        [proxy]
        name = "override-gw"
        [proxy.listen]

        [[backends]]
        name = "fs"
        transport = "http"
        url = "http://localhost:8080"

        [[backends.param_overrides]]
        tool = "list_directory"
        hide = ["path"]
        rename = { recursive = "deep_search" }

        [backends.param_overrides.defaults]
        path = "/home/docs"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(config.backends[0].param_overrides.len(), 1);
        let po = &config.backends[0].param_overrides[0];
        assert_eq!(po.tool, "list_directory");
        assert_eq!(po.hide, vec!["path"]);
        assert_eq!(po.defaults.get("path").unwrap(), "/home/docs");
        assert_eq!(po.rename.get("recursive").unwrap(), "deep_search");
    }

    fn locked_config(extra: &str) -> anyhow::Result<ProxyConfig> {
        ProxyConfig::parse(&format!(
            r#"
            [proxy]
            name = "locks"
            [proxy.listen]

            [[backends]]
            name = "db"
            transport = "http"
            url = "http://localhost:8080"
            {extra}
            "#
        ))
    }

    fn assert_locked_rejects(extra: &str, expected: &str) {
        let err = locked_config(extra).unwrap_err();
        assert!(
            format!("{err:#}").contains(expected),
            "expected {expected:?}, got: {err:#}"
        );
        assert!(
            !format!("{err:#}").contains("acme"),
            "value leaked: {err:#}"
        );
    }

    #[test]
    fn test_parse_locked_args() {
        let config = locked_config(
            r#"
            [[backends.locked_args]]
            args = { tenant = "acme" }

            [[backends.locked_args]]
            tools = ["query"]
            args = { read_only = true }
            on_conflict = "replace"
            "#,
        )
        .unwrap();
        let locks = &config.backends[0].locked_args;
        assert_eq!(locks.len(), 2);
        assert!(locks[0].tools.is_none());
        assert_eq!(locks[0].on_conflict, OnConflict::Reject);
        assert_eq!(locks[1].tools.as_deref(), Some(&["query".to_string()][..]));
        assert_eq!(locks[1].on_conflict, OnConflict::Replace);
        assert!(
            locked_config("").unwrap().backends[0]
                .locked_args
                .is_empty()
        );
    }

    #[test]
    fn test_reject_locked_args_unknown_fields_and_modes() {
        assert!(locked_config("[[backends.locked_args]]\nargs = { a = 1 }\ntool = \"q\"").is_err());
        assert!(
            locked_config("[[backends.locked_args]]\nargs = { a = 1 }\non_conflict = \"ignore\"")
                .is_err()
        );
    }

    #[test]
    fn test_reject_locked_args_shapes() {
        assert_locked_rejects(
            "[[backends.locked_args]]\nargs = {}",
            "locked_args.args must not be empty",
        );
        assert_locked_rejects(
            "[[backends.locked_args]]\ntools = []\nargs = { tenant = \"acme\" }",
            "locked_args.tools must not be empty",
        );
        assert_locked_rejects(
            "[[backends.locked_args]]\ntools = [\"q\", \"q\"]\nargs = { tenant = \"acme\" }",
            "must not repeat a tool",
        );
        assert_locked_rejects(
            "[[backends.locked_args]]\ntools = [\"db/q\"]\nargs = { tenant = \"acme\" }",
            "locked_args.tools must not contain the namespace separator",
        );
    }

    #[test]
    fn test_reject_locked_args_conflicting_values() {
        assert_locked_rejects(
            r#"
            [[backends.locked_args]]
            args = { tenant = "acme" }
            [[backends.locked_args]]
            tools = ["q"]
            args = { tenant = "other" }
            "#,
            "locks 'tenant' to different values",
        );
        // Disjoint tool lists and equal values are fine.
        locked_config(
            r#"
            [[backends.locked_args]]
            tools = ["a"]
            args = { tenant = "acme" }
            [[backends.locked_args]]
            tools = ["b"]
            args = { tenant = "other" }
            [[backends.locked_args]]
            args = { region = "eu" }
            [[backends.locked_args]]
            tools = ["a"]
            args = { region = "eu" }
            "#,
        )
        .unwrap();
    }

    #[test]
    fn test_reject_locked_args_dead_injection() {
        assert_locked_rejects(
            "[backends.default_args]\ntenant = \"x\"\n[[backends.locked_args]]\nargs = { tenant = \"acme\" }",
            "default_args sets 'tenant'",
        );
        // A default for tools the lock does not cover is still meaningful.
        locked_config(
            "[backends.default_args]\ntenant = \"x\"\n[[backends.locked_args]]\ntools = [\"q\"]\nargs = { tenant = \"acme\" }",
        )
        .unwrap();
        assert_locked_rejects(
            "[[backends.inject_args]]\ntool = \"q\"\nargs = { tenant = \"x\" }\n[[backends.locked_args]]\nargs = { tenant = \"acme\" }",
            "inject_args sets 'tenant' for tool 'q'",
        );
        assert_locked_rejects(
            "[[backends.param_overrides]]\ntool = \"q\"\nhide = [\"tenant\"]\ndefaults = { tenant = \"x\" }\n[[backends.locked_args]]\nargs = { tenant = \"acme\" }",
            "param_overrides.defaults sets 'tenant' for tool 'q'",
        );
        assert_locked_rejects(
            "[[backends.param_overrides]]\ntool = \"q\"\nrename = { org = \"tenant\" }\n[[backends.locked_args]]\ntools = [\"q\"]\nargs = { tenant = \"acme\" }",
            "is a param_overrides.rename target",
        );
    }

    #[test]
    fn test_reject_locked_args_inherited_conflict() {
        assert_locked_rejects(
            r#"
            [[backends.locked_args]]
            args = { tenant = "acme" }

            [[backends]]
            name = "db-canary"
            transport = "http"
            url = "http://localhost:8081"
            canary_of = "db"
            [[backends.locked_args]]
            args = { tenant = "other" }
            "#,
            "including locks inherited",
        );
        assert_locked_rejects(
            r#"
            [[backends.locked_args]]
            args = { tenant = "acme" }

            [[backends]]
            name = "db-backup"
            transport = "http"
            url = "http://localhost:8081"
            failover_for = "db"
            [[backends.inject_args]]
            tool = "q"
            args = { tenant = "x" }
            "#,
            "inject_args sets 'tenant'",
        );
    }

    #[test]
    fn test_reject_param_override_empty_tool() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "fs"
        transport = "http"
        url = "http://localhost:8080"

        [[backends.param_overrides]]
        tool = ""
        hide = ["path"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("tool must not be empty"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_param_override_duplicate_tool() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "fs"
        transport = "http"
        url = "http://localhost:8080"

        [[backends.param_overrides]]
        tool = "list_directory"
        hide = ["path"]

        [[backends.param_overrides]]
        tool = "list_directory"
        hide = ["pattern"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("duplicate param_overrides"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_param_override_hide_and_rename_same_param() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "fs"
        transport = "http"
        url = "http://localhost:8080"

        [[backends.param_overrides]]
        tool = "list_directory"
        hide = ["path"]
        rename = { path = "dir" }
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("cannot be both hidden and renamed"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_reject_param_override_duplicate_rename_target() {
        let toml = r#"
        [proxy]
        name = "bad"
        [proxy.listen]

        [[backends]]
        name = "fs"
        transport = "http"
        url = "http://localhost:8080"

        [[backends.param_overrides]]
        tool = "list_directory"
        rename = { path = "location", dir = "location" }
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            format!("{err}").contains("duplicate rename target"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn retry_limits_reject_invalid_percentages_attempts_and_planned_wait() {
        let base = "[proxy]\nname='retry-validation'\n[proxy.listen]\n[[backends]]\nname='api'\ntransport='stdio'\ncommand='echo'\n[backends.retry]\n";
        for (values, message) in [
            ("budget_percent=nan", "budget_percent"),
            ("budget_percent=inf", "budget_percent"),
            ("budget_percent=-0.1", "budget_percent"),
            ("budget_percent=100.1", "budget_percent"),
            ("max_retries=4294967295", "max_retries"),
            ("max_retries=1001", "max_retries"),
            (
                "max_retries=2\ninitial_backoff_ms=300000\nmax_backoff_ms=300000",
                "planned backoff",
            ),
            (
                "max_retries=1\ninitial_backoff_ms=18446744073709551615\nmax_backoff_ms=18446744073709551615",
                "planned backoff",
            ),
        ] {
            assert!(
                ProxyConfig::parse(&format!("{base}{values}"))
                    .unwrap_err()
                    .to_string()
                    .contains(message),
                "{values}"
            );
        }
        for values in [
            "max_retries=0\nbudget_percent=0.0",
            "max_retries=1000\ninitial_backoff_ms=0\nbudget_percent=100.0",
            "max_retries=1\ninitial_backoff_ms=300000\nmax_backoff_ms=300000",
            "max_retries=2\ninitial_backoff_ms=999999\nmax_backoff_ms=5",
        ] {
            ProxyConfig::parse(&format!("{base}{values}")).unwrap();
        }
    }

    #[test]
    fn cache_capacity_and_explicit_generation_must_be_valid() {
        let base = "[proxy]\nname='cache-validation'\n[proxy.listen]\n[[backends]]\nname='api'\ntransport='stdio'\ncommand='echo'\n";
        assert!(
            ProxyConfig::parse(&format!("{base}[backends.cache]\nmax_entries=0"))
                .unwrap_err()
                .to_string()
                .contains("max_entries")
        );
        assert!(
            ProxyConfig::parse(&format!("[cache]\ngeneration='   '\n{base}"))
                .unwrap_err()
                .to_string()
                .contains("generation")
        );
        let parsed =
            ProxyConfig::parse(&format!("[cache]\ngeneration='deploy-v2'\n{base}")).unwrap();
        assert_eq!(parsed.cache.generation.as_deref(), Some("deploy-v2"));
    }

    #[test]
    fn test_cache_backend_defaults_to_memory() {
        let config = ProxyConfig::parse(minimal_config()).unwrap();
        assert_eq!(config.cache.backend, "memory");
        assert!(config.cache.url.is_none());
    }

    #[test]
    fn test_cache_backend_redis_requires_url() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]
        [cache]
        backend = "redis"

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(err.to_string().contains("cache.url is required"));
    }

    #[test]
    fn test_cache_backend_unknown_rejected() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]
        [cache]
        backend = "memcached"

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;
        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(err.to_string().contains("unknown cache backend"));
    }

    const REDIS_CACHE_CONFIG: &str = r#"
        [proxy]
        name = "test"
        [proxy.listen]
        [cache]
        backend = "redis"
        url = "redis://localhost:6379"
        prefix = "myapp:"

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;

    #[cfg(feature = "redis-cache")]
    #[test]
    fn test_cache_backend_redis_with_url() {
        let config = ProxyConfig::parse(REDIS_CACHE_CONFIG).unwrap();
        assert_eq!(config.cache.backend, "redis");
        assert_eq!(config.cache.url.as_deref(), Some("redis://localhost:6379"));
        assert_eq!(config.cache.prefix, "myapp:");
    }

    #[cfg(not(feature = "redis-cache"))]
    #[test]
    fn test_cache_backend_redis_rejected_without_feature() {
        let err = ProxyConfig::parse(REDIS_CACHE_CONFIG).unwrap_err();
        assert!(
            err.to_string()
                .contains("requires the 'redis-cache' feature")
        );
    }

    const SQLITE_CACHE_CONFIG: &str = r#"
        [proxy]
        name = "test"
        [proxy.listen]
        [cache]
        backend = "sqlite"
        url = "cache.db"

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;

    #[cfg(feature = "sqlite-cache")]
    #[test]
    fn test_cache_backend_sqlite_with_url() {
        let config = ProxyConfig::parse(SQLITE_CACHE_CONFIG).unwrap();
        assert_eq!(config.cache.backend, "sqlite");
        assert_eq!(config.cache.url.as_deref(), Some("cache.db"));
    }

    #[cfg(not(feature = "sqlite-cache"))]
    #[test]
    fn test_cache_backend_sqlite_rejected_without_feature() {
        let err = ProxyConfig::parse(SQLITE_CACHE_CONFIG).unwrap_err();
        assert!(
            err.to_string()
                .contains("requires the 'sqlite-cache' feature")
        );
    }

    #[cfg(not(feature = "websocket"))]
    const WEBSOCKET_BACKEND_CONFIG: &str = r#"
        [proxy]
        name = "test"
        [proxy.listen]

        [[backends]]
        name = "ws"
        transport = "websocket"
        url = "ws://localhost:9000"
        "#;

    #[cfg(not(feature = "websocket"))]
    #[test]
    fn test_websocket_transport_rejected_without_feature() {
        let err = ProxyConfig::parse(WEBSOCKET_BACKEND_CONFIG).unwrap_err();
        assert!(err.to_string().contains("requires the 'websocket' feature"));
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_parse_bearer_scoped_tokens() {
        let toml = r#"
        [proxy]
        name = "scoped"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "bearer"

        [[auth.scoped_tokens]]
        token = "frontend-token"
        allow_tools = ["echo/read_file"]

        [[auth.scoped_tokens]]
        token = "admin-token"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::Bearer {
                tokens,
                scoped_tokens,
            }) => {
                assert!(tokens.is_empty());
                assert_eq!(scoped_tokens.len(), 2);
                assert_eq!(scoped_tokens[0].token, "frontend-token");
                assert_eq!(scoped_tokens[0].allow_tools, vec!["echo/read_file"]);
                assert!(scoped_tokens[1].allow_tools.is_empty());
            }
            other => panic!("expected Bearer auth, got: {other:?}"),
        }
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn scoped_token_regex_entries_are_rejected() {
        for field in ["allow_tools", "deny_tools"] {
            let toml = format!(
                "[proxy]\nname = \"scoped\"\n[proxy.listen]\n\n[[backends]]\nname = \"echo\"\ntransport = \"stdio\"\ncommand = \"echo\"\n\n[auth]\ntype = \"bearer\"\n[[auth.scoped_tokens]]\ntoken = \"t\"\n{field} = [\"re:^echo/.*\"]\n"
            );
            let err = ProxyConfig::parse(&toml).unwrap_err();
            assert!(
                err.to_string().contains("regex entries are not supported"),
                "{err}"
            );
        }
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_parse_bearer_mixed_tokens() {
        let toml = r#"
        [proxy]
        name = "mixed"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "bearer"
        tokens = ["simple-token"]

        [[auth.scoped_tokens]]
        token = "scoped-token"
        deny_tools = ["echo/delete"]
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::Bearer {
                tokens,
                scoped_tokens,
            }) => {
                assert_eq!(tokens, &["simple-token"]);
                assert_eq!(scoped_tokens.len(), 1);
                assert_eq!(scoped_tokens[0].deny_tools, vec!["echo/delete"]);
            }
            other => panic!("expected Bearer auth, got: {other:?}"),
        }
    }

    #[test]
    fn test_bearer_empty_tokens_rejected() {
        let toml = r#"
        [proxy]
        name = "empty"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "bearer"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("at least one token"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_bearer_duplicate_across_lists_rejected() {
        let toml = r#"
        [proxy]
        name = "dup"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "bearer"
        tokens = ["shared-token"]

        [[auth.scoped_tokens]]
        token = "shared-token"
        allow_tools = ["echo/read"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("duplicate bearer token"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn test_bearer_allow_and_deny_rejected() {
        let toml = r#"
        [proxy]
        name = "both"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "bearer"

        [[auth.scoped_tokens]]
        token = "conflict"
        allow_tools = ["echo/read"]
        deny_tools = ["echo/write"]
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("cannot specify both"),
            "unexpected error: {err}"
        );
    }

    #[cfg(feature = "websocket")]
    #[test]
    fn test_parse_websocket_transport() {
        let toml = r#"
        [proxy]
        name = "ws-proxy"
        [proxy.listen]

        [[backends]]
        name = "ws-backend"
        transport = "websocket"
        url = "ws://localhost:9090/ws"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert!(matches!(
            config.backends[0].transport,
            TransportType::Websocket
        ));
        assert_eq!(
            config.backends[0].url.as_deref(),
            Some("ws://localhost:9090/ws")
        );
    }

    #[test]
    fn test_websocket_transport_requires_url() {
        let toml = r#"
        [proxy]
        name = "ws-proxy"
        [proxy.listen]

        [[backends]]
        name = "ws-backend"
        transport = "websocket"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string()
                .contains("websocket transport requires 'url'"),
            "unexpected error: {err}"
        );
    }

    #[cfg(feature = "websocket")]
    #[test]
    fn test_websocket_with_bearer_token() {
        let toml = r#"
        [proxy]
        name = "ws-proxy"
        [proxy.listen]

        [[backends]]
        name = "ws-backend"
        transport = "websocket"
        url = "wss://secure.example.com/mcp"
        bearer_token = "my-secret"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(
            config.backends[0].bearer_token.as_deref(),
            Some("my-secret")
        );
    }

    #[test]
    fn test_tool_discovery_defaults_false() {
        let config = ProxyConfig::parse(minimal_config()).unwrap();
        assert!(!config.proxy.tool_discovery);
    }

    #[cfg(feature = "discovery")]
    #[test]
    fn test_tool_discovery_enabled() {
        let toml = r#"
        [proxy]
        name = "discovery"
        tool_discovery = true
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert!(config.proxy.tool_discovery);
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_parse_oauth_config() {
        let toml = r#"
        [proxy]
        name = "oauth-proxy"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "oauth"
        issuer = "https://accounts.google.com"
        audience = "https://mcp.example.com/mcp"

        [security]
        admin_token = "admin-secret"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::OAuth {
                issuer,
                audience,
                token_validation,
                ..
            }) => {
                assert_eq!(issuer, "https://accounts.google.com");
                assert_eq!(audience, "https://mcp.example.com/mcp");
                assert_eq!(token_validation, &TokenValidationStrategy::Jwt);
            }
            other => panic!("expected OAuth auth, got: {other:?}"),
        }
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_parse_oauth_with_introspection() {
        let toml = r#"
        [proxy]
        name = "oauth-proxy"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "oauth"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        client_id = "my-client"
        client_secret = "my-secret"
        token_validation = "introspection"

        [security]
        admin_token = "admin-secret"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::OAuth {
                token_validation,
                client_id,
                client_secret,
                ..
            }) => {
                assert_eq!(token_validation, &TokenValidationStrategy::Introspection);
                assert_eq!(client_id.as_deref(), Some("my-client"));
                assert_eq!(client_secret.as_deref(), Some("my-secret"));
            }
            other => panic!("expected OAuth auth, got: {other:?}"),
        }
    }

    #[test]
    fn test_oauth_introspection_requires_credentials() {
        let toml = r#"
        [proxy]
        name = "oauth-proxy"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "oauth"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        token_validation = "introspection"
        "#;

        let err = ProxyConfig::parse(toml).unwrap_err();
        assert!(
            err.to_string().contains("client_id"),
            "unexpected error: {err}"
        );
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_parse_oauth_with_overrides() {
        let toml = r#"
        [proxy]
        name = "oauth-proxy"
        [proxy.listen]

        [[backends]]
        name = "echo"
        transport = "stdio"
        command = "echo"

        [auth]
        type = "oauth"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        jwks_uri = "https://auth.example.com/custom/jwks"
        introspection_endpoint = "https://auth.example.com/custom/introspect"
        client_id = "my-client"
        client_secret = "my-secret"
        token_validation = "both"
        required_scopes = ["read", "write"]

        [security]
        admin_token = "admin-secret"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        match &config.auth {
            Some(AuthConfig::OAuth {
                jwks_uri,
                introspection_endpoint,
                token_validation,
                required_scopes,
                ..
            }) => {
                assert_eq!(
                    jwks_uri.as_deref(),
                    Some("https://auth.example.com/custom/jwks")
                );
                assert_eq!(
                    introspection_endpoint.as_deref(),
                    Some("https://auth.example.com/custom/introspect")
                );
                assert_eq!(token_validation, &TokenValidationStrategy::Both);
                assert_eq!(required_scopes, &["read", "write"]);
            }
            other => panic!("expected OAuth auth, got: {other:?}"),
        }
    }

    #[test]
    fn test_check_env_vars_warns_on_unset() {
        let toml = r#"
        [proxy]
        name = "env-check"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        bearer_token = "${TOTALLY_UNSET_VAR_1}"

        [backends.env]
        API_KEY = "${TOTALLY_UNSET_VAR_2}"
        STATIC = "plain-value"

        [auth]
        type = "bearer"
        tokens = ["${TOTALLY_UNSET_VAR_3}", "literal-token"]

        [[auth.scoped_tokens]]
        token = "${TOTALLY_UNSET_VAR_4}"
        allow_tools = ["svc/echo"]
        "#;

        let config = ProxyConfig::deserialize_toml(toml).unwrap();
        let warnings = config.check_env_vars();

        assert_eq!(warnings.len(), 4, "warnings: {warnings:?}");
        assert!(warnings[0].contains("TOTALLY_UNSET_VAR_1"));
        assert!(warnings[0].contains("bearer_token"));
        assert!(warnings[1].contains("TOTALLY_UNSET_VAR_2"));
        assert!(warnings[1].contains("env.API_KEY"));
        assert!(warnings[2].contains("TOTALLY_UNSET_VAR_3"));
        assert!(warnings[2].contains("tokens[0]"));
        assert!(warnings[3].contains("TOTALLY_UNSET_VAR_4"));
        assert!(warnings[3].contains("scoped_tokens[0]"));
    }

    #[test]
    fn test_check_env_vars_no_warnings_when_set() {
        // SAFETY: test runs single-threaded
        unsafe { std::env::set_var("MCP_CHECK_TEST_VAR", "value") };

        let toml = r#"
        [proxy]
        name = "env-check"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        bearer_token = "${MCP_CHECK_TEST_VAR}"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let warnings = config.check_env_vars();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");

        // SAFETY: same as above
        unsafe { std::env::remove_var("MCP_CHECK_TEST_VAR") };
    }

    #[test]
    fn test_check_env_vars_no_warnings_for_literals() {
        let toml = r#"
        [proxy]
        name = "env-check"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "stdio"
        command = "echo"
        bearer_token = "literal-token"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let warnings = config.check_env_vars();
        assert!(warnings.is_empty(), "unexpected warnings: {warnings:?}");
    }

    #[cfg(feature = "oauth")]
    #[test]
    fn test_check_env_vars_oauth_client_secret() {
        let toml = r#"
        [proxy]
        name = "oauth-check"
        [proxy.listen]

        [[backends]]
        name = "svc"
        transport = "http"
        url = "http://localhost:3000"

        [auth]
        type = "oauth"
        issuer = "https://auth.example.com"
        audience = "https://mcp.example.com/mcp"
        client_id = "my-client"
        client_secret = "${TOTALLY_UNSET_OAUTH_SECRET}"
        token_validation = "introspection"

        [security]
        admin_token = "admin-secret"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        let warnings = config.check_env_vars();
        assert_eq!(warnings.len(), 1, "warnings: {warnings:?}");
        assert!(warnings[0].contains("TOTALLY_UNSET_OAUTH_SECRET"));
        assert!(warnings[0].contains("client_secret"));
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn test_parse_yaml_config() {
        let yaml = r#"
proxy:
  name: yaml-proxy
  listen:
    host: "127.0.0.1"
    port: 8080
backends:
  - name: echo
    transport: stdio
    command: echo
"#;
        let config = ProxyConfig::parse_yaml(yaml).unwrap();
        assert_eq!(config.proxy.name, "yaml-proxy");
        assert_eq!(config.backends.len(), 1);
        assert_eq!(config.backends[0].name, "echo");
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn test_parse_yaml_with_auth() {
        let yaml = r#"
proxy:
  name: auth-proxy
  listen:
    host: "127.0.0.1"
    port: 9090
backends:
  - name: api
    transport: stdio
    command: echo
auth:
  type: bearer
  tokens:
    - token-1
    - token-2
"#;
        let config = ProxyConfig::parse_yaml(yaml).unwrap();
        match &config.auth {
            Some(AuthConfig::Bearer { tokens, .. }) => {
                assert_eq!(tokens, &["token-1", "token-2"]);
            }
            other => panic!("expected Bearer auth, got: {other:?}"),
        }
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn test_parse_yaml_with_middleware() {
        let yaml = r#"
proxy:
  name: mw-proxy
  listen:
    host: "127.0.0.1"
    port: 8080
backends:
  - name: api
    transport: stdio
    command: echo
    timeout:
      seconds: 30
    rate_limit:
      requests: 100
      period_seconds: 1
    expose_tools:
      - read_file
      - list_directory
"#;
        let config = ProxyConfig::parse_yaml(yaml).unwrap();
        assert_eq!(config.backends[0].timeout.as_ref().unwrap().seconds, 30);
        assert_eq!(
            config.backends[0].rate_limit.as_ref().unwrap().requests,
            100
        );
        assert_eq!(
            config.backends[0].expose_tools,
            vec!["read_file", "list_directory"]
        );
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn yaml_round_trip_preserves_auth_headers_and_middleware() {
        let original = ProxyConfig::parse_yaml(
            r#"
proxy:
  name: yaml-round-trip
  listen: {}
auth:
  type: bearer
  tokens: [test-token]
backends:
  - name: api
    transport: http
    url: https://example.com/mcp
    headers:
      X-API-Key: "${API_KEY}"
      Authorization: "ApiKey literal"
    timeout:
      seconds: 90
    rate_limit:
      requests: 5
      period_seconds: 2
"#,
        )
        .unwrap();
        let serialized = yaml_serde::to_string(&original).unwrap();
        let restored = ProxyConfig::parse_yaml(&serialized).unwrap();
        assert_eq!(
            serde_json::to_value(&original).unwrap(),
            serde_json::to_value(&restored).unwrap()
        );
        assert_eq!(restored.backends[0].headers["X-API-Key"], "${API_KEY}");
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn yaml_file_extensions_load_through_the_config_loader() {
        let dir = tempfile::tempdir().unwrap();
        let content = "proxy: {name: yaml-file, listen: {}}\nbackends:\n  - {name: api, transport: http, url: 'http://localhost:8080'}\n";
        for extension in ["yaml", "yml"] {
            let path = dir.path().join(format!("proxy.{extension}"));
            std::fs::write(&path, content).unwrap();
            let config = ProxyConfig::load(&path).unwrap();
            assert_eq!(config.proxy.name, "yaml-file");
            assert_eq!(config.source_path.as_ref(), Some(&path));
            assert_eq!(
                config.backends[0].url.as_deref(),
                Some("http://localhost:8080")
            );
        }
    }

    #[cfg(feature = "yaml")]
    #[test]
    fn yaml_rejects_malformed_duplicate_and_unknown_backend_fields() {
        let malformed = ProxyConfig::parse_yaml("proxy: [unterminated").unwrap_err();
        assert!(format!("{malformed:#}").contains("parsing YAML config"));
        let prefix = "proxy: {name: invalid-yaml, listen: {}}\nbackends:\n  - name: api\n    transport: http\n    url: 'http://localhost:8080'\n";
        for (suffix, expected) in [
            ("    name: duplicate\n", "duplicate field"),
            ("    typo: value\n", "unknown field"),
        ] {
            let error = ProxyConfig::parse_yaml(&format!("{prefix}{suffix}")).unwrap_err();
            assert!(format!("{error:#}").contains(expected), "{error:#}");
        }
    }

    #[test]
    fn test_from_mcp_json() {
        let dir = std::env::temp_dir().join("mcp_proxy_test_from_mcp_json");
        let project_dir = dir.join("my-project");
        std::fs::create_dir_all(&project_dir).unwrap();

        let mcp_json_path = project_dir.join(".mcp.json");
        std::fs::write(
            &mcp_json_path,
            r#"{
                "mcpServers": {
                    "github": {
                        "command": "npx",
                        "args": ["-y", "@modelcontextprotocol/server-github"]
                    },
                    "api": {
                        "url": "http://localhost:9000"
                    }
                }
            }"#,
        )
        .unwrap();

        let config = ProxyConfig::from_mcp_json(&mcp_json_path).unwrap();

        // Name derived from parent directory
        assert_eq!(config.proxy.name, "my-project");
        // Sensible defaults
        assert_eq!(config.proxy.listen.host, "127.0.0.1");
        assert_eq!(config.proxy.listen.port, 8080);
        assert_eq!(config.proxy.version, "0.1.0");
        assert_eq!(config.proxy.separator, "/");
        // No auth or middleware
        assert!(config.auth.is_none());
        assert!(config.composite_tools.is_empty());
        // Backends imported
        assert_eq!(config.backends.len(), 2);
        assert_eq!(config.backends[0].name, "api");
        assert_eq!(config.backends[1].name, "github");

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_from_mcp_json_empty_rejects() {
        let dir = std::env::temp_dir().join("mcp_proxy_test_from_mcp_json_empty");
        std::fs::create_dir_all(&dir).unwrap();

        let mcp_json_path = dir.join(".mcp.json");
        std::fs::write(&mcp_json_path, r#"{ "mcpServers": {} }"#).unwrap();

        let err = ProxyConfig::from_mcp_json(&mcp_json_path).unwrap_err();
        assert!(
            err.to_string().contains("at least one backend"),
            "unexpected error: {err}"
        );

        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn test_priority_defaults_to_zero() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "stdio"
        command = "echo"
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(config.backends[0].priority, 0);
    }

    #[test]
    fn test_priority_parsed_from_config() {
        let toml = r#"
        [proxy]
        name = "test"
        [proxy.listen]

        [[backends]]
        name = "api"
        transport = "stdio"
        command = "echo"

        [[backends]]
        name = "api-backup-1"
        transport = "stdio"
        command = "echo"
        failover_for = "api"
        priority = 10

        [[backends]]
        name = "api-backup-2"
        transport = "stdio"
        command = "echo"
        failover_for = "api"
        priority = 5
        "#;

        let config = ProxyConfig::parse(toml).unwrap();
        assert_eq!(config.backends[0].priority, 0);
        assert_eq!(config.backends[1].priority, 10);
        assert_eq!(config.backends[2].priority, 5);
    }
}
