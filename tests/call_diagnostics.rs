//! Per-call diagnostics (F08, #305): audit and access records, backend
//! attempt events and metrics explain one denied, failed or slow call
//! without credentials or high-cardinality labels.
#[path = "support/http.rs"]
mod http;

use std::io::Write;
use std::sync::{Arc, Mutex};

use serde_json::{Value, json};
use tower::ServiceExt;
use tower_mcp::protocol::McpRequest;
use tower_mcp::{
    CallToolResult, HttpTransport, McpRouter, RouterRequest, RouterResponse, ToolBuilder,
};
use tower_mcp_types::JsonRpcError;

/// Captures JSON log lines from the proxy running on this test's thread.
#[derive(Clone, Default)]
struct Logs(Arc<Mutex<Vec<u8>>>);

impl Write for Logs {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl Logs {
    /// Install a subscriber for the current thread. Tests use the
    /// current-thread runtime, so the proxy's tasks log here too.
    fn capture() -> (Self, tracing::subscriber::DefaultGuard) {
        let logs = Self::default();
        let writer = logs.clone();
        let subscriber = tracing_subscriber::fmt()
            .json()
            .without_time()
            .with_env_filter("warn,mcp::audit=info,mcp::access=info,mcp::backend=debug")
            .with_writer(move || writer.clone())
            .finish();
        (logs, tracing::subscriber::set_default(subscriber))
    }

    fn text(&self) -> String {
        String::from_utf8(self.0.lock().unwrap().clone()).unwrap()
    }

    /// The fields of every event logged to `target`. Events are not
    /// flattened: access records have a field named `target` of their own.
    fn records(&self, target: &str) -> Vec<Value> {
        self.text()
            .lines()
            .filter_map(|line| serde_json::from_str::<Value>(line).ok())
            .filter(|record| record["target"] == target)
            .map(|record| record["fields"].clone())
            .collect()
    }

    /// The audit record of the last call to `tool`.
    fn audit(&self, tool: &str) -> Value {
        self.records("mcp::audit")
            .into_iter()
            .rev()
            .find(|record| record["tool"] == tool)
            .unwrap_or_else(|| panic!("no audit record for {tool}: {}", self.text()))
    }
}

/// How a backend answers a tool call.
#[derive(Clone, Copy)]
enum Reply {
    Ok,
    Fail,
}

/// An HTTP backend with `lookup` and `create` tools.
async fn backend(reply: Reply) -> http::Server {
    let mut router = McpRouter::new();
    for tool in ["lookup", "create"] {
        router = router.tool(
            ToolBuilder::new(tool)
                .handler(|_: Value| async { Ok(CallToolResult::text("unused")) })
                .build(),
        );
    }
    let service = tower::service_fn(move |request: RouterRequest| {
        let router = router.clone();
        async move {
            if !matches!(request.inner, McpRequest::CallTool(_)) {
                return router.oneshot(request).await;
            }
            let inner = match reply {
                Reply::Ok => Ok(tower_mcp::protocol::McpResponse::CallTool(
                    CallToolResult::text("ok"),
                )),
                Reply::Fail => Err(JsonRpcError::internal_error("backend failure")),
            };
            Ok::<_, std::convert::Infallible>(RouterResponse {
                id: request.id,
                inner,
            })
        }
    });
    http::Server::start(HttpTransport::from_service(service).into_router()).await
}

async fn proxy(body: &str) -> http::Server {
    let config = format!(
        r#"
[proxy]
name = "diagnostics"
[proxy.listen]
[security]
admin_token = "sentinel-admin"
[observability]
audit = true
[observability.access_log]
enabled = true
[auth]
type = "bearer"
tokens = ["sentinel-ordinary"]
{body}
"#
    );
    let proxy = mcp_proxy::Proxy::from_config(mcp_proxy::ProxyConfig::parse(&config).unwrap())
        .await
        .unwrap();
    http::Server::start(proxy.into_router().0).await
}

fn api(url: &str, extra: &str) -> String {
    format!(
        "[[backends]]\nname = \"api\"\ntransport = \"http\"\nurl = \"{url}/\"\ndefault_effect = \"read\"\n{extra}\n"
    )
}

fn assert_private(logs: &Logs) {
    let text = logs.text();
    for secret in [
        "sentinel-ordinary",
        "sentinel-scoped",
        "sentinel-admin",
        "\"eu\"",
    ] {
        assert!(!text.contains(secret), "{secret} logged: {text}");
    }
}

// Per-token scoping requires the oauth feature.
#[cfg(feature = "oauth")]
#[tokio::test]
async fn denials_name_the_control_and_the_caller() {
    let (logs, _guard) = Logs::capture();
    let upstream = backend(Reply::Ok).await;
    // Scoped tokens extend the `[auth]` table, so they precede the backends.
    let body = format!(
        "[[auth.scoped_tokens]]\ntoken = \"sentinel-scoped\"\nallow_tools = [\"api/lookup\"]\n{}",
        api(
            &upstream.url,
            "[[backends.locked_args]]\ntools = [\"lookup\"]\nargs = { region = \"us\" }"
        )
    );
    let server = proxy(&body).await;

    let scoped = http::Session::start(&server.url, "sentinel-scoped").await;
    let reply = scoped.call("api/create", json!({})).await;
    assert!(reply["error"].is_object(), "{reply}");
    let record = logs.audit("api/create");
    assert_eq!(record["status"], "denied");
    assert_eq!(record["denied_by"], "scoped_token");
    assert!(
        record["principal"]
            .as_str()
            .unwrap()
            .starts_with("mcp-proxy:scoped:")
    );
    assert_eq!(record["session"].as_str().unwrap().len(), 16);
    assert_eq!(record["call_id"].as_str().unwrap().len(), 36);
    assert_eq!(record["attempts"], 0);

    let ordinary = http::Session::start(&server.url, "sentinel-ordinary").await;
    let reply = ordinary.call("api/lookup", json!({"region": "eu"})).await;
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    let record = logs.audit("api/lookup");
    assert_eq!(record["denied_by"], "locked_args");
    assert!(
        record["principal"]
            .as_str()
            .unwrap()
            .starts_with("mcp-proxy:bearer:")
    );

    // The access record carries the same call id.
    let access = logs
        .records("mcp::access")
        .into_iter()
        .rev()
        .find(|access| access["target"] == "api/lookup")
        .unwrap();
    assert_eq!(access["call_id"], record["call_id"]);
    assert_eq!(access["denied_by"], "locked_args");
    assert_private(&logs);
}

#[tokio::test]
async fn global_rate_limit_rejections_are_audited() {
    let (logs, _guard) = Logs::capture();
    let upstream = backend(Reply::Ok).await;
    let server = proxy(&format!(
        "[proxy.rate_limit]\nrequests = 4\nperiod_seconds = 60\n{}",
        api(&upstream.url, "")
    ))
    .await;
    let session = http::Session::start(&server.url, "sentinel-ordinary").await;
    let mut denied = None;
    for _ in 0..8 {
        let reply = session.call("api/lookup", json!({})).await;
        if reply["error"].is_object() {
            denied = Some(reply);
            break;
        }
    }
    assert!(denied.is_some(), "the rate limit never applied");
    let record = logs.audit("api/lookup");
    assert_eq!(record["status"], "denied");
    assert_eq!(record["denied_by"], "global_rate_limit");
    assert_private(&logs);
}

#[tokio::test]
async fn failover_after_an_open_breaker_is_explained_by_one_call_id() {
    let (logs, _guard) = Logs::capture();
    let primary = backend(Reply::Fail).await;
    let backup = backend(Reply::Ok).await;
    let body = format!(
        "{}[[backends]]\nname = \"backup\"\ntransport = \"http\"\nurl = \"{}/\"\nfailover_for = \"api\"\ndefault_effect = \"read\"\n",
        api(
            &primary.url,
            "[backends.circuit_breaker]\nminimum_calls = 2\nfailure_rate_threshold = 0.5\nwait_duration_seconds = 60"
        ),
        backup.url
    );
    let server = proxy(&body).await;
    let session = http::Session::start(&server.url, "sentinel-ordinary").await;

    // Two failures fail over and open the primary's breaker.
    for _ in 0..2 {
        http::success(&session.call("api/lookup", json!({})).await);
    }
    let record = logs.audit("api/lookup");
    assert_eq!(record["served_by"], "backup");
    assert_eq!(record["attempts"], 2);

    // The open breaker rejects the next call before the primary sees it.
    http::success(&session.call("api/lookup", json!({})).await);
    let record = logs.audit("api/lookup");
    assert_eq!(record["status"], "success");
    assert_eq!(record["served_by"], "backup");
    assert_eq!(record["attempts"], 2);
    let call_id = record["call_id"].clone();
    let attempts: Vec<_> = logs
        .records("mcp::backend")
        .into_iter()
        .filter(|attempt| attempt["call_id"] == call_id)
        .collect();
    assert_eq!(attempts.len(), 2, "{attempts:?}");
    assert_eq!(attempts[0]["backend"], "api");
    assert_eq!(attempts[0]["kind"], "primary");
    assert_eq!(attempts[0]["outcome"], "rejected");
    assert_eq!(attempts[0]["rejected_by"], "circuit_breaker");
    assert_eq!(attempts[1]["backend"], "backup");
    assert_eq!(attempts[1]["kind"], "failover");
    assert_eq!(attempts[1]["outcome"], "success");
    assert_private(&logs);
}

#[cfg(feature = "metrics")]
#[tokio::test]
async fn metrics_count_attempts_with_bounded_labels() {
    use std::collections::HashMap;
    use std::time::Duration;

    let upstream = backend(Reply::Fail).await;
    let server = proxy(&format!(
        "[observability.metrics]\nenabled = true\n{}",
        api(
            &upstream.url,
            "[backends.retry]\nmax_retries = 2\ninitial_backoff_ms = 0",
        )
    ))
    .await;
    let session = http::Session::start(&server.url, "sentinel-ordinary").await;
    session.call("api/lookup", json!({})).await;
    let mut checks = HashMap::new();
    let text = tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let text = http::client()
                .get(format!("{}/admin/metrics", server.url))
                .bearer_auth("sentinel-admin")
                .send()
                .await
                .unwrap()
                .text()
                .await
                .unwrap();
            if text.contains("mcp_proxy_backend_attempts_total") {
                break text;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("attempt metrics never appeared");
    for line in text
        .lines()
        .filter(|line| line.starts_with("mcp_proxy_backend_attempts_total"))
    {
        let (series, value) = line.rsplit_once(' ').unwrap();
        checks.insert(series.to_string(), value.to_string());
    }
    let retry = checks
        .iter()
        .find(|(series, _)| {
            series.contains("backend=\"api\"")
                && series.contains("kind=\"retry\"")
                && series.contains("outcome=\"server_error\"")
        })
        .unwrap_or_else(|| panic!("no retry series: {text}"));
    assert_eq!(retry.1, "2");
    assert!(text.contains("mcp_proxy_backend_healthy{backend=\"api\"}"));
    assert!(text.contains("mcp_proxy_config_failed_backends 0"));
    // Only bounded labels: no tool, principal, session or call id.
    for line in text.lines().filter(|line| line.starts_with("mcp_proxy_")) {
        for label in ["tool=", "principal=", "session=", "call_id="] {
            assert!(
                !line.contains(label) || line.starts_with("mcp_proxy_locked_args_total"),
                "{line}"
            );
        }
    }
}
