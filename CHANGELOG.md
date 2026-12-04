# Changelog

All notable changes to this project will be documented in this file.

## [0.10.1] - 2026-12-04

### Bug Fixes

- **release:** Build the Apple Silicon artifact on macos-15 ([#401](https://github.com/joshrotenberg/mcp-proxy/pull/401))



## [0.10.0] - 2026-12-04

### Features

- Effective-config and reload diagnostics (closes #302) ([#388](https://github.com/joshrotenberg/mcp-proxy/pull/388))
- Backend-aware call diagnostics (closes #305) ([#390](https://github.com/joshrotenberg/mcp-proxy/pull/390))
- Wasm backend transport for sandboxed tools and scripts ([#393](https://github.com/joshrotenberg/mcp-proxy/pull/393))
- **wasm:** Add a GitHub guest ([#396](https://github.com/joshrotenberg/mcp-proxy/pull/396))
- **wasm:** Add a Rust docs guest ([#398](https://github.com/joshrotenberg/mcp-proxy/pull/398))



## [0.9.0] - 2026-11-27

### Bug Fixes

- One wildcard syntax for filters and scoped token and RBAC tool lists (closes #376) ([#377](https://github.com/joshrotenberg/mcp-proxy/pull/377))
- **deps:** Update url to 2.5.9 for RUSTSEC-2026-0592 ([#384](https://github.com/joshrotenberg/mcp-proxy/pull/384))

### Features

- Isolate request identity in sessions, cache and coalescing (closes #301) ([#378](https://github.com/joshrotenberg/mcp-proxy/pull/378))
- Per-tool execution policy for retry, hedging, mirror, failover, cache and coalescing (closes #298) ([#381](https://github.com/joshrotenberg/mcp-proxy/pull/381))



## [0.8.0] - 2026-11-18

### Bug Fixes

- Inject defaults when tool call arguments are missing or null (closes #358) ([#359](https://github.com/joshrotenberg/mcp-proxy/pull/359))
- Apply argument rules and request extensions to canary, failover, and mirror traffic (closes #364) ([#366](https://github.com/joshrotenberg/mcp-proxy/pull/366))
- Stage backend replacements and retain the last working backend ([#367](https://github.com/joshrotenberg/mcp-proxy/pull/367))
- Keep discovery authorized, transformed, and current after backend changes (closes #289) ([#374](https://github.com/joshrotenberg/mcp-proxy/pull/374))

### Features

- Run the image and chart non-root with a restricted profile ([#355](https://github.com/joshrotenberg/mcp-proxy/pull/355))
- Enforce locked argument values on tool calls (closes #300) ([#363](https://github.com/joshrotenberg/mcp-proxy/pull/363))

### Testing

- Correct criterion benchmark composition and verify responses ([#354](https://github.com/joshrotenberg/mcp-proxy/pull/354))



## [0.7.0] - 2026-11-15

### Bug Fixes

- Redact credentials from configuration diagnostics ([#308](https://github.com/joshrotenberg/mcp-proxy/pull/308))
- Require explicit management authority across HTTP and MCP ([#310](https://github.com/joshrotenberg/mcp-proxy/pull/310))
- Enforce target policies for search-mode invocations ([#311](https://github.com/joshrotenberg/mcp-proxy/pull/311))
- Reject unresolved and invalid runtime secrets ([#312](https://github.com/joshrotenberg/mcp-proxy/pull/312))
- Align OAuth validation with public resource identity ([#313](https://github.com/joshrotenberg/mcp-proxy/pull/313))
- Validate RBAC mappings and combine roles deterministically ([#315](https://github.com/joshrotenberg/mcp-proxy/pull/315))
- Own reload watchers and keep backend drivers progressing ([#316](https://github.com/joshrotenberg/mcp-proxy/pull/316))
- Enforce the supported live-reload policy contract ([#317](https://github.com/joshrotenberg/mcp-proxy/pull/317))
- Bound request coalescing and clean up cancelled leaders ([#318](https://github.com/joshrotenberg/mcp-proxy/pull/318))
- Emit enabled CLI request logs without private error bodies ([#319](https://github.com/joshrotenberg/mcp-proxy/pull/319))
- Classify MCP outcomes consistently across middleware ([#320](https://github.com/joshrotenberg/mcp-proxy/pull/320))
- Bound shutdown and own proxy runtime resources ([#321](https://github.com/joshrotenberg/mcp-proxy/pull/321))
- Prevent HTTP startup stalls with Hyper 1.12 ([#326](https://github.com/joshrotenberg/mcp-proxy/pull/326))
- Isolate and bound persistent response caches ([#323](https://github.com/joshrotenberg/mcp-proxy/pull/323))
- Enforce retry backoff and request-volume budgets ([#324](https://github.com/joshrotenberg/mcp-proxy/pull/324))
- Serialize outlier ejection and lifecycle accounting ([#329](https://github.com/joshrotenberg/mcp-proxy/pull/329))
- Prepare configuration before backend side effects ([#330](https://github.com/joshrotenberg/mcp-proxy/pull/330))
- Reject unsupported backend credential forwarding ([#331](https://github.com/joshrotenberg/mcp-proxy/pull/331))
- Produce request spans and scope telemetry ownership ([#333](https://github.com/joshrotenberg/mcp-proxy/pull/333))
- Separate Helm application ports and secret rollouts ([#334](https://github.com/joshrotenberg/mcp-proxy/pull/334))
- Support and document replica session affinity ([#335](https://github.com/joshrotenberg/mcp-proxy/pull/335))
- Generate complete admin OpenAPI contracts ([#336](https://github.com/joshrotenberg/mcp-proxy/pull/336))
- **deps:** Refresh vulnerable TLS and fuzz dependencies ([#347](https://github.com/joshrotenberg/mcp-proxy/pull/347))
- **deps:** Refresh quinn and rustix for new security advisories ([#352](https://github.com/joshrotenberg/mcp-proxy/pull/352))

### Documentation

- Verify production guidance and review documentation strategy ([#337](https://github.com/joshrotenberg/mcp-proxy/pull/337))
- Verify module configuration fragments and documentation links ([#345](https://github.com/joshrotenberg/mcp-proxy/pull/345))

### Miscellaneous Tasks

- Depend on published tower-mcp 0.26.0 instead of the Git pin ([#350](https://github.com/joshrotenberg/mcp-proxy/pull/350))
- Sync README, chart and fuzz lockfile versions on release PRs ([#351](https://github.com/joshrotenberg/mcp-proxy/pull/351))

### Testing

- Verify configured application MCP sessions end to end ([#322](https://github.com/joshrotenberg/mcp-proxy/pull/322))
- Isolate SQLite cache contracts from disk sync latency ([#328](https://github.com/joshrotenberg/mcp-proxy/pull/328))
- Expand invariant, protocol, and fuzz coverage ([#340](https://github.com/joshrotenberg/mcp-proxy/pull/340))
- Run the hedge and retry composition chaos test on a paused clock ([#349](https://github.com/joshrotenberg/mcp-proxy/pull/349))



## [0.6.0] - 2026-10-03

### Migration

- Library applications that exchange tower-mcp types with mcp-proxy must use
  tower-mcp/tower-mcp-types 0.23. The transport dependency upgrade changes type
  compatibility even though the proxy's own configuration API is preserved.
- HTTP backends now follow same-origin redirects only and reject HTTPS-to-HTTP
  downgrades. Configure the final backend URL directly when a deployment
  previously relied on cross-origin redirects. JWT/OAuth HTTP sessions carrying
  a `sub` claim are bound to that subject.

### Deployment fixes

- Add credential-free `/livez` and `/readyz` process probes while preserving
  authentication on MCP and admin routes. Kubernetes and Docker healthchecks
  now work with admin authentication enabled ([#259](https://github.com/joshrotenberg/mcp-proxy/pull/259)).
- Update the Helm image default to this release and validate default and
  authenticated chart rendering in CI. Chart version is 0.2.1.
- Correct standalone client URLs to `/`, distinguishing upstream `/mcp` paths
  from the proxy endpoint ([#267](https://github.com/joshrotenberg/mcp-proxy/pull/267)).

### Dependencies

- Upgrade tower-mcp/types to 0.23.2, tokio to 1.53.2, uuid to 1.27.0, and the
  development chaos middleware to 0.14.0; add redirect policy regressions
  ([#265](https://github.com/joshrotenberg/mcp-proxy/pull/265)).
- Replace deprecated serde_yaml with the YAML organization's maintained
  yaml_serde 0.10.7 fork and add configuration compatibility tests
  ([#266](https://github.com/joshrotenberg/mcp-proxy/pull/266)).

### Testing and documentation

- Redis startup/readiness failures now fail integration tests; all chaos
  regressions and Rust examples run in the checked suite
  ([#260](https://github.com/joshrotenberg/mcp-proxy/pull/260)).
- Publish LCOV, HTML, and text coverage artifacts; verify default/all/no-default
  features on Rust 1.90 ([#262](https://github.com/joshrotenberg/mcp-proxy/pull/262)).
- Enforce public API documentation and refresh contributor and discovery
  guidance ([#263](https://github.com/joshrotenberg/mcp-proxy/pull/263)).

## [0.5.0] - 2026-10-03

### Bug Fixes

- Update vulnerable dependencies and keep Rust checks compatible ([#248](https://github.com/joshrotenberg/mcp-proxy/pull/248))
- Pass the configured backend timeout to the HTTP transport ([#246](https://github.com/joshrotenberg/mcp-proxy/pull/246))

### Documentation

- Explain external tool gates and version 0.5 workflows ([#251](https://github.com/joshrotenberg/mcp-proxy/pull/251))

### Features

- **discovery:** Retrieve full tool schemas without breaking existing APIs ([#250](https://github.com/joshrotenberg/mcp-proxy/pull/250))
- Validate custom outbound headers for HTTP and WebSocket backends ([#249](https://github.com/joshrotenberg/mcp-proxy/pull/249))

### Miscellaneous Tasks

- Bump tower-mcp and tower-mcp-types to 0.22.0 ([#233](https://github.com/joshrotenberg/mcp-proxy/pull/233))



## [0.4.3] - 2026-08-05

### Bug Fixes

- Reject websocket transport at parse time without the feature ([#230](https://github.com/joshrotenberg/mcp-proxy/pull/230))



## [0.4.2] - 2026-08-04

### Bug Fixes

- Compose per-backend middleware into one layer stack ([#219](https://github.com/joshrotenberg/mcp-proxy/pull/219))
- Align breaker sliding window with minimum_calls ([#221](https://github.com/joshrotenberg/mcp-proxy/pull/221))
- Reject weight and mirror_percent above 100 ([#227](https://github.com/joshrotenberg/mcp-proxy/pull/227))

### Documentation

- Lead with the MCP traffic-plane positioning ([#198](https://github.com/joshrotenberg/mcp-proxy/pull/198))
- Add a fit-and-alternatives comparison ([#199](https://github.com/joshrotenberg/mcp-proxy/pull/199))
- Add a production gateway showcase ([#201](https://github.com/joshrotenberg/mcp-proxy/pull/201))

### Miscellaneous Tasks

- Test default and no-default-features builds ([#215](https://github.com/joshrotenberg/mcp-proxy/pull/215))

### Testing

- Gate feature-dependent tests behind their features ([#214](https://github.com/joshrotenberg/mcp-proxy/pull/214))
- Validate example configs and fix schema drift ([#216](https://github.com/joshrotenberg/mcp-proxy/pull/216))
- Circuit breaker lifecycle under injected faults ([#217](https://github.com/joshrotenberg/mcp-proxy/pull/217))
- Retry budget enforcement under sustained backend failure ([#222](https://github.com/joshrotenberg/mcp-proxy/pull/222))
- Outlier detection ejection and recovery ([#223](https://github.com/joshrotenberg/mcp-proxy/pull/223))
- Hedging under latency injection and composition with retry ([#224](https://github.com/joshrotenberg/mcp-proxy/pull/224))
- Property tests for config parse and validation ([#225](https://github.com/joshrotenberg/mcp-proxy/pull/225))

### Bench

- Add an end-to-end HTTP overhead benchmark with a documented baseline ([#228](https://github.com/joshrotenberg/mcp-proxy/pull/228))



## [0.4.1] - 2026-08-04

### Bug Fixes

- Prepare v0.4.1 release automation ([#194](https://github.com/joshrotenberg/mcp-proxy/pull/194))

### Features

- Refresh protocol and maintenance baseline ([#191](https://github.com/joshrotenberg/mcp-proxy/pull/191))



## [0.4.0] - 2026-06-10

### Bug Fixes

- Require admin_token when auth is jwt or oauth ([#174](https://github.com/joshrotenberg/mcp-proxy/pull/174))
- Patch TLS cert-validation advisories + compatible dep bumps ([#173](https://github.com/joshrotenberg/mcp-proxy/pull/173))
- Reject introspection tokens with missing aud when audience configured (closes #177) ([#180](https://github.com/joshrotenberg/mcp-proxy/pull/180))
- Enforce required_scopes in oauth auth (closes #175) ([#182](https://github.com/joshrotenberg/mcp-proxy/pull/182))

### Features

- Add rbac default_deny for unmapped scopes (closes #176) ([#181](https://github.com/joshrotenberg/mcp-proxy/pull/181))

### Miscellaneous Tasks

- Upgrade tower-mcp 0.9.2 -> 0.12.0 ([#184](https://github.com/joshrotenberg/mcp-proxy/pull/184))
- Upgrade opentelemetry stack 0.29 -> 0.32 ([#185](https://github.com/joshrotenberg/mcp-proxy/pull/185))
- Bump remaining dependencies to latest ([#186](https://github.com/joshrotenberg/mcp-proxy/pull/186))

### Testing

- Add http-level negative auth tests (closes #178) ([#183](https://github.com/joshrotenberg/mcp-proxy/pull/183))



## [0.3.1] - 2026-03-18

### Testing

- Add examples for library and config scenarios ([#170](https://github.com/joshrotenberg/mcp-proxy/pull/170))
- Add unit tests for admin_tools, coalesce, and reload modules ([#172](https://github.com/joshrotenberg/mcp-proxy/pull/172))
- Add unit tests for ws_transport, discovery, and skills modules ([#171](https://github.com/joshrotenberg/mcp-proxy/pull/171))



## [0.3.0] - 2026-03-18

### Bug Fixes

- Add PUT /admin/config endpoint for config updates ([#162](https://github.com/joshrotenberg/mcp-proxy/pull/162))

### Features

- Helm chart for Kubernetes deployment ([#158](https://github.com/joshrotenberg/mcp-proxy/pull/158))
- Agentskills.io compliant skills for proxy management ([#159](https://github.com/joshrotenberg/mcp-proxy/pull/159))
- Admin API auth protection ([#164](https://github.com/joshrotenberg/mcp-proxy/pull/164))
- Expose circuit breaker states via admin API ([#166](https://github.com/joshrotenberg/mcp-proxy/pull/166))

### Testing

- Add unit tests for session admin endpoints ([#160](https://github.com/joshrotenberg/mcp-proxy/pull/160))

### Research

- Benchmark proxy overhead with criterion ([#165](https://github.com/joshrotenberg/mcp-proxy/pull/165))



## [0.2.0] - 2026-03-17

### Bug Fixes

- Access log includes backend name in structured output ([#144](https://github.com/joshrotenberg/mcp-proxy/pull/144))
- --check warns about unset environment variables ([#145](https://github.com/joshrotenberg/mcp-proxy/pull/145))
- Add missing REST API endpoints ([#150](https://github.com/joshrotenberg/mcp-proxy/pull/150))
- Failover supports priority field for backend ordering ([#153](https://github.com/joshrotenberg/mcp-proxy/pull/153))
- Add remaining REST API endpoints ([#155](https://github.com/joshrotenberg/mcp-proxy/pull/155))

### Documentation

- Add runnable examples for library embedding ([#127](https://github.com/joshrotenberg/mcp-proxy/pull/127))
- Comprehensive config.example.toml with all options documented ([#142](https://github.com/joshrotenberg/mcp-proxy/pull/142))

### Features

- Add --check config validation flag ([#89](https://github.com/joshrotenberg/mcp-proxy/pull/89))
- Add structured access logging middleware ([#91](https://github.com/joshrotenberg/mcp-proxy/pull/91))
- Add glob pattern support for tool filtering ([#90](https://github.com/joshrotenberg/mcp-proxy/pull/90))
- Expose middleware as composable tower::Layer implementations ([#98](https://github.com/joshrotenberg/mcp-proxy/pull/98))
- Add backend failover routing ([#99](https://github.com/joshrotenberg/mcp-proxy/pull/99))
- Add global rate limiting across all backends ([#108](https://github.com/joshrotenberg/mcp-proxy/pull/108))
- Support .mcp.json as a backend config source ([#109](https://github.com/joshrotenberg/mcp-proxy/pull/109))
- Complete hot reload with backend removal and modification ([#110](https://github.com/joshrotenberg/mcp-proxy/pull/110))
- Add ProxyBuilder for programmatic proxy construction ([#111](https://github.com/joshrotenberg/mcp-proxy/pull/111))
- Add REST management API for backend lifecycle ([#112](https://github.com/joshrotenberg/mcp-proxy/pull/112))
- Integrate utoipa for OpenAPI spec generation ([#128](https://github.com/joshrotenberg/mcp-proxy/pull/128))
- Add cache backend config and validation ([#133](https://github.com/joshrotenberg/mcp-proxy/pull/133))
- Add composite/parallel tool fan-out middleware ([#135](https://github.com/joshrotenberg/mcp-proxy/pull/135))
- Add parameter hiding and renaming for tool customization ([#134](https://github.com/joshrotenberg/mcp-proxy/pull/134))
- Annotation-aware tool filtering ([#137](https://github.com/joshrotenberg/mcp-proxy/pull/137))
- Add per-token tool scoping for bearer auth ([#138](https://github.com/joshrotenberg/mcp-proxy/pull/138))
- Add WebSocket backend transport support ([#139](https://github.com/joshrotenberg/mcp-proxy/pull/139))
- BM25-based tool discovery and search ([#140](https://github.com/joshrotenberg/mcp-proxy/pull/140))
- Add OAuth 2.1 authorization flow support ([#141](https://github.com/joshrotenberg/mcp-proxy/pull/141))
- Support YAML config format ([#146](https://github.com/joshrotenberg/mcp-proxy/pull/146))
- Ergonomic per-backend builder methods for ProxyBuilder ([#147](https://github.com/joshrotenberg/mcp-proxy/pull/147))
- Regex support for tool filtering (re: prefix) ([#149](https://github.com/joshrotenberg/mcp-proxy/pull/149))
- Pure .mcp.json mode (no TOML config needed) ([#148](https://github.com/joshrotenberg/mcp-proxy/pull/148))
- CacheLayer tower::Layer implementation ([#151](https://github.com/joshrotenberg/mcp-proxy/pull/151))
- Search-mode tool exposure for large tool sets ([#154](https://github.com/joshrotenberg/mcp-proxy/pull/154))
- Bump tower-mcp 0.8.8, add session and circuit breaker admin endpoints ([#156](https://github.com/joshrotenberg/mcp-proxy/pull/156))
- Implement Redis and SQLite cache backends ([#157](https://github.com/joshrotenberg/mcp-proxy/pull/157))

### Miscellaneous Tasks

- Move scratch config files to examples/ ([#143](https://github.com/joshrotenberg/mcp-proxy/pull/143))

### Testing

- Add comprehensive end-to-end integration test suite ([#94](https://github.com/joshrotenberg/mcp-proxy/pull/94))
- HTTP transport-level E2E tests ([#152](https://github.com/joshrotenberg/mcp-proxy/pull/152))



## [0.1.1] - 2026-03-08

### Documentation

- Add installation methods to README
- Add installation methods and optimize dist profile ([#71](https://github.com/joshrotenberg/mcp-proxy/pull/71))

### Miscellaneous Tasks

- Release v0.1.0



## [0.1.0] - 2026-03-08

### Bug Fixes

- Exclude examples/docker-compose/proxy.toml from gitignore
- Update CI workflows to use main branch

### Documentation

- Add README, LICENSE files, CI workflow
- Add architecture patterns research and module doc improvements
- Add missing doc comments across all public APIs
- Update README and config.example.toml for all features
- Add AGENTS.md for AI agent context

### Features

- Library mode, hot reload, and gateway refactor
- Middleware modules and example configs
- MCP admin tools under gateway/ namespace
- Enrich per-backend health with timestamps, failure tracking, and transport info
- Add health_check and add_backend MCP admin tools
- Apply per-backend middleware to hot-reloaded backends
- Add cache stats and clear endpoints to admin API
- Add per-backend retry with exponential backoff
- Token passthrough and per-backend static auth
- Retry budget to prevent retry storms
- Passive health checks via outlier detection
- Traffic mirroring / shadowing
- Request hedging via tower-resilience
- Argument injection for tool calls
- Add library mode example
- Add canary/weighted routing middleware

### Miscellaneous Tasks

- Add Dockerfile and .dockerignore
- Switch tower-resilience to published 0.9.1 and fix stale mcp-gateway refs

### Refactor

- Rename to mcp-proxy
- Migrate retry to tower-resilience RetryLayer
- Rename gateway to proxy across entire codebase

### Styling

- Fix rustfmt formatting in retry.rs

### Testing

- Add unit tests for all middleware modules (46 tests)
- Add integration tests with in-process MCP backends
- Add integration tests for admin tools, dynamic backends, and cache stats
- Add admin and metrics test coverage
- Integration tests for inject, mirror, coalesce, and full stack


