//! Per-guest grants.
//!
//! A guest gets nothing unless its policy file grants it. The policy for
//! `tools.wasm` is `tools.toml` in the same directory; a guest with no
//! policy file runs with the default limits and no grants.
//!
//! ```text
//! [limits]
//! memory_mb = 64
//! cpu_ms = 5000
//!
//! [http]
//! # Origins the guest may call: scheme://host[:port]. A bare host means
//! # https. `*.example.com` matches subdomains, not example.com itself.
//! allow = ["https://api.weather.gov", "http://127.0.0.1:8080"]
//! timeout_ms = 10000
//! # A host name in `allow` may not resolve to a loopback, private,
//! # link-local or other non-public address unless this is set. An IP
//! # literal in `allow` is always permitted, since it names the address.
//! allow_private_hosts = false
//! # Largest response body the host passes to the guest. Default 10 MiB.
//! max_response_bytes = 10485760
//!
//! # Headers the host adds to requests for an origin. The guest never sees
//! # the value, and cannot override it.
//! [[http.inject]]
//! origin = "https://api.example.com"
//! header = "authorization"
//! value = { from_env = "EXAMPLE_TOKEN", prefix = "Bearer " }
//!
//! [env]
//! UNITS = "metric"
//!
//! # Host directories the guest may read, relative to the policy file.
//! [[dirs]]
//! host = "data"
//! guest = "/data"
//! ```
//!
//! Raw sockets (`wasi:sockets`) and name lookup stay denied whatever the
//! policy says: a guest reaches the network only through `wasi:http`, where
//! each request is checked against `http.allow`, and its host name is
//! resolved once and checked before the host connects to that exact address
//! (see `egress.rs`).

use std::collections::BTreeMap;
use std::net::IpAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use http::{HeaderName, HeaderValue, Method, Uri};
use serde::Deserialize;
use serde_json::json;
use tower_mcp::RequestContext;
use tower_mcp::protocol::{LogLevel, LoggingMessageParams};
use wasmtime_wasi_http::{Error as HttpError, RequestOptions, WasiBody, WasiHttpHooks};

use super::egress::{self, ErrorFuture, OnOversize, Oversize};

use super::Limits;

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct PolicyFile {
    #[serde(default)]
    limits: LimitsFile,
    #[serde(default)]
    http: HttpFile,
    #[serde(default)]
    env: BTreeMap<String, Secret>,
    #[serde(default)]
    dirs: Vec<DirFile>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct LimitsFile {
    memory_mb: Option<usize>,
    cpu_ms: Option<u64>,
}

#[derive(Deserialize, Default)]
#[serde(deny_unknown_fields)]
struct HttpFile {
    #[serde(default)]
    allow: Vec<String>,
    timeout_ms: Option<u64>,
    #[serde(default)]
    allow_private_hosts: bool,
    max_response_bytes: Option<u64>,
    #[serde(default)]
    inject: Vec<InjectFile>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct InjectFile {
    origin: String,
    header: String,
    value: Secret,
}

/// A value given inline or read from the host's environment at load time.
#[derive(Deserialize)]
#[serde(untagged)]
enum Secret {
    Literal(String),
    FromEnv(FromEnv),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct FromEnv {
    from_env: String,
    /// Put before the variable's value, e.g. `"Bearer "`.
    #[serde(default)]
    prefix: String,
}

impl Secret {
    fn resolve(self) -> Result<String> {
        match self {
            Self::Literal(value) => Ok(value),
            Self::FromEnv(FromEnv { from_env, prefix }) => std::env::var(&from_env)
                .map(|value| prefix + &value)
                .with_context(|| format!("host environment variable {from_env} is not set")),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DirFile {
    host: PathBuf,
    guest: String,
}

/// What one guest may do.
#[derive(Debug, Default)]
pub struct Policy {
    pub limits: Limits,
    pub http: HttpPolicy,
    pub env: Vec<(String, String)>,
    /// Host directory, guest path. Always read-only.
    pub dirs: Vec<(PathBuf, String)>,
}

impl Policy {
    /// No grants, the given limits.
    pub fn deny_all(limits: Limits) -> Self {
        Self {
            limits,
            ..Self::default()
        }
    }

    /// The policy for the guest at `wasm`: its `.toml` sibling if there is
    /// one, otherwise [`deny_all`](Self::deny_all).
    pub fn for_guest(wasm: &Path, defaults: &Limits) -> Result<Self> {
        let path = wasm.with_extension("toml");
        match std::fs::read_to_string(&path) {
            Ok(text) => Self::parse(&text, path.parent().unwrap_or(Path::new(".")), defaults)
                .with_context(|| format!("policy {}", path.display())),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                Ok(Self::deny_all(defaults.clone()))
            }
            Err(e) => Err(e).with_context(|| format!("reading {}", path.display())),
        }
    }

    fn parse(text: &str, base: &Path, defaults: &Limits) -> Result<Self> {
        let file: PolicyFile = toml::from_str(text)?;
        let mut limits = defaults.clone();
        if let Some(mb) = file.limits.memory_mb {
            limits.memory_bytes = mb << 20;
        }
        if let Some(ms) = file.limits.cpu_ms {
            limits.cpu_ticks = ms;
        }
        let mut http = HttpPolicy {
            allow: file
                .http
                .allow
                .iter()
                .map(|s| Origin::parse(s))
                .collect::<Result<_>>()?,
            timeout: file.http.timeout_ms.map(Duration::from_millis),
            allow_private_hosts: file.http.allow_private_hosts,
            max_response_bytes: file
                .http
                .max_response_bytes
                .unwrap_or(DEFAULT_MAX_RESPONSE_BYTES),
            inject: Vec::new(),
        };
        for rule in file.http.inject {
            let origin = Origin::parse(&rule.origin)?;
            if !http.allow.iter().any(|a| a.covers(&origin)) {
                bail!("http.inject origin {} is not in http.allow", rule.origin);
            }
            let name = HeaderName::try_from(rule.header.as_str())
                .with_context(|| format!("header name {:?}", rule.header))?;
            let mut value =
                HeaderValue::try_from(rule.value.resolve()?).context("injected header value")?;
            value.set_sensitive(true);
            http.inject.push(Injection {
                origin,
                name,
                value,
            });
        }
        let env = file
            .env
            .into_iter()
            .map(|(k, v)| Ok((k.clone(), v.resolve().with_context(|| format!("env {k}"))?)))
            .collect::<Result<_>>()?;
        let dirs = file
            .dirs
            .into_iter()
            .map(|d| {
                let host = base.join(&d.host);
                let host = host
                    .canonicalize()
                    .with_context(|| format!("dir {}", host.display()))?;
                anyhow::ensure!(host.is_dir(), "{} is not a directory", host.display());
                Ok((host, d.guest))
            })
            .collect::<Result<_>>()?;
        Ok(Self {
            limits,
            http,
            env,
            dirs,
        })
    }

    /// One line per grant, with no secret values.
    pub fn describe(&self) -> Vec<String> {
        let mut lines = Vec::new();
        for origin in &self.http.allow {
            lines.push(format!("http {origin}"));
        }
        if !self.http.allow.is_empty() {
            lines.push(format!(
                "http responses up to {} bytes",
                self.http.max_response_bytes
            ));
        }
        if self.http.allow_private_hosts {
            lines.push("http host names may resolve to private addresses".into());
        }
        for i in &self.http.inject {
            lines.push(format!("inject {} for {}", i.name, i.origin));
        }
        for (key, _) in &self.env {
            lines.push(format!("env {key}"));
        }
        for (host, guest) in &self.dirs {
            lines.push(format!("read {guest} <- {}", host.display()));
        }
        lines
    }
}

/// Default response body cap.
pub const DEFAULT_MAX_RESPONSE_BYTES: u64 = 10 << 20;

#[derive(Debug)]
pub struct HttpPolicy {
    allow: Vec<Origin>,
    inject: Vec<Injection>,
    timeout: Option<Duration>,
    allow_private_hosts: bool,
    max_response_bytes: u64,
}

impl Default for HttpPolicy {
    fn default() -> Self {
        Self {
            allow: Vec::new(),
            inject: Vec::new(),
            timeout: None,
            allow_private_hosts: false,
            max_response_bytes: DEFAULT_MAX_RESPONSE_BYTES,
        }
    }
}

#[derive(Debug)]
struct Injection {
    origin: Origin,
    name: HeaderName,
    value: HeaderValue,
}

impl HttpPolicy {
    /// `None` if no origin allows `uri`. Otherwise whether the request may
    /// reach a non-public address: true when an IP-literal origin matched,
    /// or when private hosts are allowed.
    fn check(&self, uri: &Uri) -> Option<bool> {
        let mut matched = None;
        for origin in self.allow.iter().filter(|o| o.matches(uri)) {
            let private = self.allow_private_hosts || origin.is_ip_literal();
            matched = Some(matched.unwrap_or(false) || private);
        }
        matched
    }
}

#[derive(Debug, Clone, PartialEq)]
enum Host {
    Exact(String),
    /// `*.example.com`, stored as `.example.com`.
    Subdomains(String),
}

/// `scheme://host[:port]`.
#[derive(Debug, Clone, PartialEq)]
struct Origin {
    https: bool,
    host: Host,
    port: u16,
}

impl Origin {
    fn parse(s: &str) -> Result<Self> {
        let (https, rest) = match s.split_once("://") {
            Some(("https", rest)) => (true, rest),
            Some(("http", rest)) => (false, rest),
            Some((scheme, _)) => bail!("{s}: scheme {scheme} is not http or https"),
            None => (true, s),
        };
        let rest = rest.strip_suffix('/').unwrap_or(rest);
        if rest.contains(['/', '?', '#', '@', '[']) || rest.is_empty() {
            bail!("{s}: expected scheme://host[:port]");
        }
        let (host, port) = match rest.rsplit_once(':') {
            Some((host, port)) => (
                host,
                port.parse()
                    .with_context(|| format!("{s}: port {port:?}"))?,
            ),
            None => (rest, if https { 443 } else { 80 }),
        };
        let host = host.to_ascii_lowercase();
        let host = match host.strip_prefix("*.") {
            Some(domain) if !domain.is_empty() && !domain.contains('*') => {
                Host::Subdomains(format!(".{domain}"))
            }
            _ if host.contains('*') => bail!("{s}: only a leading *. wildcard is allowed"),
            _ => Host::Exact(host),
        };
        Ok(Self { https, host, port })
    }

    fn matches(&self, uri: &Uri) -> bool {
        let https = match uri.scheme_str() {
            Some("https") => true,
            Some("http") => false,
            _ => return false,
        };
        let Some(host) = uri.host() else { return false };
        let host = host.to_ascii_lowercase();
        let port = uri.port_u16().unwrap_or(if https { 443 } else { 80 });
        https == self.https
            && port == self.port
            && match &self.host {
                Host::Exact(exact) => host == *exact,
                Host::Subdomains(suffix) => host.ends_with(suffix.as_str()),
            }
    }

    fn is_ip_literal(&self) -> bool {
        matches!(&self.host, Host::Exact(h) if h.parse::<IpAddr>().is_ok())
    }

    /// Whether every request `other` matches is also matched by `self`.
    fn covers(&self, other: &Origin) -> bool {
        self.https == other.https
            && self.port == other.port
            && match (&self.host, &other.host) {
                (Host::Exact(a), Host::Exact(b)) => a == b,
                (Host::Subdomains(a), Host::Exact(b)) => b.ends_with(a.as_str()),
                (Host::Subdomains(a), Host::Subdomains(b)) => b.ends_with(a.as_str()),
                (Host::Exact(_), Host::Subdomains(_)) => false,
            }
    }
}

impl std::fmt::Display for Origin {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let scheme = if self.https { "https" } else { "http" };
        let host = match &self.host {
            Host::Exact(h) => h.clone(),
            Host::Subdomains(d) => format!("*{d}"),
        };
        write!(f, "{scheme}://{host}:{}", self.port)
    }
}

/// The `wasi:http` hooks for one call: every outgoing request is checked
/// against the guest's allowlist before anything leaves the host.
pub(crate) struct HttpHooks {
    pub(crate) guest: Arc<str>,
    pub(crate) policy: Arc<Policy>,
    /// The request the guest is serving, if any: denials are reported to
    /// its client as warning log notifications.
    pub(crate) ctx: Option<RequestContext>,
}

/// Why the host refused a guest's outgoing request.
enum Denial {
    NotAllowed,
    PrivateAddress { host: String, address: IpAddr },
    TooLarge { limit: u64, oversize: Oversize },
}

impl Denial {
    /// Tell the operator (the log) and the client (a `notifications/message`
    /// at warning level, logger `mcp-wasm-host/http`). The guest itself only
    /// sees a wasi:http error code, which a JS `fetch` turns into a generic
    /// `NetworkError`.
    fn report(&self, guest: &str, ctx: Option<&RequestContext>, method: &Method, uri: &Uri) {
        let (reason, extra) = match self {
            Self::NotAllowed => (
                "origin is not in http.allow".to_string(),
                json!({"kind": "not_allowed"}),
            ),
            Self::PrivateAddress { host, address } => (
                format!("{host} resolves to the non-public address {address}"),
                json!({"kind": "private_address", "address": address.to_string()}),
            ),
            Self::TooLarge { limit, oversize } => {
                let (reason, size) = match oversize {
                    Oversize::Declared(n) => (
                        format!("response declares {n} bytes, over the {limit}-byte cap"),
                        n,
                    ),
                    Oversize::Streamed(n) => (
                        format!("response passed the {limit}-byte cap at {n} bytes"),
                        n,
                    ),
                };
                (
                    reason,
                    json!({"kind": "response_too_large", "limit": limit, "size": size}),
                )
            }
        };
        tracing::warn!(
            guest = %guest,
            method = %method,
            url = %uri,
            reason = %reason,
            "wasm guest HTTP request refused"
        );
        let Some(ctx) = ctx else { return };
        let mut data = json!({
            "event": "http_request_refused",
            "guest": guest,
            "method": method.as_str(),
            "url": uri.to_string(),
            "reason": reason,
        });
        if let (Some(data), Some(extra)) = (data.as_object_mut(), extra.as_object()) {
            data.extend(extra.clone());
        }
        ctx.send_log(
            LoggingMessageParams::new(LogLevel::Warning, data).with_logger("mcp-wasm-host/http"),
        );
    }
}

impl WasiHttpHooks for HttpHooks {
    fn send_request(
        &mut self,
        mut request: http::Request<WasiBody>,
        options: Option<RequestOptions>,
        fut: ErrorFuture,
    ) -> Box<dyn Future<Output = Result<(http::Response<WasiBody>, ErrorFuture), HttpError>> + Send>
    {
        let _ = fut;
        let policy = &self.policy.http;
        let Some(private_ok) = policy.check(request.uri()) else {
            Denial::NotAllowed.report(
                &self.guest,
                self.ctx.as_ref(),
                request.method(),
                request.uri(),
            );
            return Box::new(async { Err(HttpError::HttpRequestDenied) });
        };
        for injection in &policy.inject {
            if injection.origin.matches(request.uri()) {
                request
                    .headers_mut()
                    .insert(injection.name.clone(), injection.value.clone());
            }
        }
        let mut options = options.unwrap_or_default();
        if let Some(timeout) = policy.timeout {
            options.connect_timeout.get_or_insert(timeout);
            options.first_byte_timeout.get_or_insert(timeout);
            options.between_bytes_timeout.get_or_insert(timeout);
        }
        let guest = self.guest.clone();
        let ctx = self.ctx.clone();
        let limit = policy.max_response_bytes;
        let on_oversize: OnOversize = {
            let (guest, ctx) = (guest.clone(), ctx.clone());
            let (method, uri) = (request.method().clone(), request.uri().clone());
            Box::new(move |oversize| {
                Denial::TooLarge { limit, oversize }.report(&guest, ctx.as_ref(), &method, &uri);
            })
        };
        Box::new(async move {
            let (host, port) = egress::host_port(request.uri())?;
            let addrs = egress::resolve(&host, port, &options).await?;
            if !private_ok && let Some(addr) = addrs.iter().find(|a| !egress::is_public(a.ip())) {
                let denial = Denial::PrivateAddress {
                    host: host.clone(),
                    address: addr.ip(),
                };
                denial.report(&guest, ctx.as_ref(), request.method(), request.uri());
                return Err(HttpError::DestinationIpProhibited);
            }
            egress::send(request, addrs, options, limit, on_oversize).await
        })
    }
}

#[cfg(test)]
mod tests {

    /// Every README block marked `<!-- wasm-policy -->` parses as a policy.
    #[test]
    fn readme_policy_examples_parse() {
        let readme = include_str!("../../README.md");
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("data")).unwrap();
        let mut found = 0;
        let mut lines = readme.lines();
        while let Some(line) = lines.next() {
            if line != "<!-- wasm-policy -->" {
                continue;
            }
            assert_eq!(lines.next(), Some("```toml"));
            let block: Vec<&str> = lines.by_ref().take_while(|l| *l != "```").collect();
            Policy::parse(&block.join("\n"), dir.path(), &Limits::default())
                .unwrap_or_else(|e| panic!("README policy example: {e:#}"));
            found += 1;
        }
        assert!(found > 0, "no README policy examples");
    }

    use super::*;

    fn uri(s: &str) -> Uri {
        s.parse().unwrap()
    }

    #[test]
    fn a_value_from_the_environment_takes_a_prefix() {
        // Cargo sets CARGO_PKG_NAME when it runs tests.
        let parse = |value: &str| {
            let policy = format!("[env]\nTOKEN = {value}\n");
            Policy::parse(&policy, Path::new("."), &Limits::default())
        };
        let policy = parse(r#"{ from_env = "CARGO_PKG_NAME", prefix = "Bearer " }"#).unwrap();
        assert_eq!(policy.env, [("TOKEN".into(), "Bearer mcp-proxy".into())]);
        let policy = parse(r#"{ from_env = "CARGO_PKG_NAME" }"#).unwrap();
        assert_eq!(policy.env, [("TOKEN".into(), "mcp-proxy".into())]);
        assert!(parse(r#"{ from_env = "CARGO_PKG_NAME", prefx = "Bearer " }"#).is_err());
    }

    #[test]
    fn origins_match_scheme_host_and_port() {
        let api = Origin::parse("api.example.com").unwrap();
        assert!(api.matches(&uri("https://api.example.com/v1?q=1")));
        assert!(api.matches(&uri("https://API.example.com:443/")));
        assert!(!api.matches(&uri("http://api.example.com/")));
        assert!(!api.matches(&uri("https://api.example.com:8443/")));
        assert!(!api.matches(&uri("https://api.example.com.evil.net/")));

        let local = Origin::parse("http://127.0.0.1:8080").unwrap();
        assert!(local.matches(&uri("http://127.0.0.1:8080/x")));
        assert!(!local.matches(&uri("http://127.0.0.1:8081/x")));

        let any = Origin::parse("https://*.example.com").unwrap();
        assert!(any.matches(&uri("https://a.b.example.com/")));
        assert!(!any.matches(&uri("https://example.com/")));
        assert!(!any.matches(&uri("https://badexample.com/")));
    }

    #[test]
    fn bad_origins_are_rejected() {
        for bad in [
            "ftp://x",
            "https://x/path",
            "https://user@x",
            "https://x:port",
            "https://a*.x",
            "https://*",
            "",
        ] {
            assert!(Origin::parse(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn only_ip_literal_origins_reach_private_addresses() {
        let parse = |extra: &str| {
            let text = format!(
                "[http]\nallow = [\"http://127.0.0.1:8080\", \"http://localhost:8080\"]\n{extra}"
            );
            Policy::parse(&text, Path::new("."), &Limits::default()).unwrap()
        };
        let policy = parse("");
        assert_eq!(
            policy.http.check(&uri("http://127.0.0.1:8080/")),
            Some(true)
        );
        assert_eq!(
            policy.http.check(&uri("http://localhost:8080/")),
            Some(false)
        );
        assert_eq!(policy.http.check(&uri("http://localhost:9090/")), None);
        let policy = parse("allow_private_hosts = true");
        assert_eq!(
            policy.http.check(&uri("http://localhost:8080/")),
            Some(true)
        );
    }

    #[test]
    fn the_response_cap_defaults_to_10_mib() {
        let parse = |text: &str| Policy::parse(text, Path::new("."), &Limits::default()).unwrap();
        assert_eq!(parse("").http.max_response_bytes, 10 << 20);
        assert_eq!(
            parse("[http]\nmax_response_bytes = 1")
                .http
                .max_response_bytes,
            1
        );
    }

    #[test]
    fn an_injection_must_be_allowed() {
        let text = r#"
            [http]
            allow = ["https://api.example.com"]
            [[http.inject]]
            origin = "https://other.example.com"
            header = "authorization"
            value = "x"
        "#;
        let err = Policy::parse(text, Path::new("."), &Limits::default()).unwrap_err();
        assert!(err.to_string().contains("not in http.allow"), "{err}");
    }
}
