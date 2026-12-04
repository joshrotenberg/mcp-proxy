//! The `wasm` backend end to end: a directory of guests served through the
//! proxy's HTTP transport.
//!
//! The guest is `tests/fixtures/wasm/tools.wasm`, built from
//! `tests/fixtures/wasm/guest/` by `tests/fixtures/wasm/build.sh`.
#![cfg(feature = "wasm")]

#[allow(dead_code)]
#[path = "support/app.rs"]
mod app;
#[path = "support/http.rs"]
mod http;

use std::path::Path;
use std::time::Duration;

use serde_json::{Value, json};

const GUEST: &[u8] = include_bytes!("fixtures/wasm/tools.wasm");
const TOKEN: &str = "wasm-token";

fn config(dir: &Path, extra: &str) -> String {
    format!(
        r#"
[proxy]
name = "wasm-e2e"
[proxy.listen]
[auth]
type = "bearer"
tokens = ["{TOKEN}"]

[[backends]]
name = "sandboxed"
transport = "wasm"

[backends.wasm]
dir = {dir:?}
{extra}
"#,
        dir = dir.display().to_string(),
    )
}

/// A temporary guest directory holding the fixture guest, plus a policy file
/// when one is given.
fn guest_dir(policy: Option<&str>) -> tempfile::TempDir {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("tools.wasm"), GUEST).unwrap();
    if let Some(policy) = policy {
        std::fs::write(dir.path().join("tools.toml"), policy).unwrap();
    }
    dir
}

fn tool_names(reply: &Value) -> Vec<String> {
    let mut names: Vec<String> = http::success(reply)["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    names.sort();
    names
}

#[tokio::test]
async fn wasm_backend_serves_namespaced_tools_prompts_and_resources() {
    let dir = guest_dir(None);
    let mut app = app::App::embedded(&config(dir.path(), "")).await;
    let session = http::Session::start(&app.url, TOKEN).await;

    let names = tool_names(&session.rpc("tools/list", json!({})).await);
    assert!(names.contains(&"sandboxed/greet".to_string()), "{names:?}");
    assert!(names.contains(&"sandboxed/fetch".to_string()), "{names:?}");

    let reply = session
        .call("sandboxed/greet", json!({"name": "proxy"}))
        .await;
    let result = http::success(&reply);
    assert_eq!(result["structuredContent"]["greeting"], "hello, proxy");
    assert_ne!(result["isError"], true);

    // A guest's string error is a tool error result, not a protocol error.
    let reply = session.call("sandboxed/fail", json!({})).await;
    assert_eq!(reply["result"]["isError"], true, "{reply}");

    let reply = session
        .rpc(
            "prompts/get",
            json!({"name": "sandboxed/review", "arguments": {"change": "a fix"}}),
        )
        .await;
    let text = &http::success(&reply)["messages"][0]["content"]["text"];
    assert_eq!(text, "Review this change: a fix", "{reply}");

    let reply = session
        .rpc("resources/read", json!({"uri": "sandboxed/notes://1"}))
        .await;
    assert_eq!(
        http::success(&reply)["contents"][0]["text"],
        "buy milk",
        "{reply}"
    );

    // The guest's typed not-found reaches the client as resource-not-found,
    // naming the URI the client asked for.
    let reply = session
        .rpc("resources/read", json!({"uri": "sandboxed/notes://9"}))
        .await;
    assert_eq!(reply["error"]["code"], -32602, "{reply}");
    assert_eq!(
        reply["error"]["data"]["uri"], "sandboxed/notes://9",
        "{reply}"
    );

    session.terminate().await;
    app.shutdown().await;
}

#[tokio::test]
async fn wasm_guest_gets_only_what_its_policy_grants() {
    // No policy: no environment, no network.
    let dir = guest_dir(None);
    let mut app = app::App::embedded(&config(dir.path(), "")).await;
    let session = http::Session::start(&app.url, TOKEN).await;
    let reply = session
        .call("sandboxed/env", json!({"name": "GREETING"}))
        .await;
    assert_eq!(
        http::success(&reply)["structuredContent"]["value"],
        Value::Null
    );
    let reply = session
        .call("sandboxed/fetch", json!({"url": "https://example.com/"}))
        .await;
    assert_eq!(reply["result"]["isError"], true, "{reply}");
    session.terminate().await;
    app.shutdown().await;

    // A policy grants one variable.
    let dir = guest_dir(Some("[env]\nGREETING = \"hi\"\n"));
    let mut app = app::App::embedded(&config(dir.path(), "")).await;
    let session = http::Session::start(&app.url, TOKEN).await;
    let reply = session
        .call("sandboxed/env", json!({"name": "GREETING"}))
        .await;
    assert_eq!(http::success(&reply)["structuredContent"]["value"], "hi");
    session.terminate().await;
    app.shutdown().await;
}

#[tokio::test]
async fn wasm_guest_over_its_cpu_budget_fails_the_call() {
    let dir = guest_dir(None);
    let mut app = app::App::embedded(&config(dir.path(), "cpu_ms = 20")).await;
    let session = http::Session::start(&app.url, TOKEN).await;
    let reply = session
        .call("sandboxed/spin", json!({"iterations": 100_000_000_000u64}))
        .await;
    let failed = reply.get("error").is_some() || reply["result"]["isError"] == true;
    assert!(failed, "{reply}");

    // The backend keeps serving after a trapped call.
    let reply = session
        .call("sandboxed/greet", json!({"name": "again"}))
        .await;
    assert_eq!(
        http::success(&reply)["structuredContent"]["greeting"],
        "hello, again"
    );
    session.terminate().await;
    app.shutdown().await;
}

#[tokio::test]
async fn watched_wasm_backend_picks_up_new_guests() {
    let dir = tempfile::tempdir().unwrap();
    let mut app = app::App::embedded(&config(dir.path(), "watch = true")).await;
    let session = http::Session::start(&app.url, TOKEN).await;
    assert!(tool_names(&session.rpc("tools/list", json!({})).await).is_empty());

    // Write to a temporary name and rename, as a build would.
    let staging = dir.path().join("tools.wasm.part");
    std::fs::write(&staging, GUEST).unwrap();
    std::fs::rename(&staging, dir.path().join("tools.wasm")).unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(15);
    loop {
        let names = tool_names(&session.rpc("tools/list", json!({})).await);
        if names.contains(&"sandboxed/greet".to_string()) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the new guest's tools never appeared: {names:?}"
        );
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    let reply = session
        .call("sandboxed/greet", json!({"name": "watch"}))
        .await;
    assert_eq!(
        http::success(&reply)["structuredContent"]["greeting"],
        "hello, watch"
    );

    // A broken guest fails the reload and the previous set keeps serving.
    std::fs::write(dir.path().join("broken.wasm"), b"not a component").unwrap();
    tokio::time::sleep(Duration::from_secs(1)).await;
    let reply = session
        .call("sandboxed/greet", json!({"name": "still"}))
        .await;
    assert_eq!(
        http::success(&reply)["structuredContent"]["greeting"],
        "hello, still"
    );

    session.terminate().await;
    app.shutdown().await;
}

#[tokio::test]
async fn wasm_backend_with_a_bad_guest_fails_startup() {
    let dir = guest_dir(None);
    std::fs::write(dir.path().join("broken.wasm"), b"not a component").unwrap();
    let config = mcp_proxy::ProxyConfig::parse(&config(dir.path(), "")).unwrap();
    let error = match mcp_proxy::Proxy::from_config(config).await {
        Ok(_) => panic!("a broken guest must fail startup"),
        Err(error) => format!("{error:#}"),
    };
    assert!(error.contains("broken.wasm"), "{error}");
}

/// Runs only when `MCP_PROXY_WASM_JS_RUNTIME` names a built JS runtime
/// (`wasm/js-runtime`, `npm run build`); the runtime is 12 MB and not
/// committed.
#[tokio::test]
async fn wasm_backend_runs_js_scripts() {
    let Some(runtime) = std::env::var_os("MCP_PROXY_WASM_JS_RUNTIME") else {
        eprintln!("skipped: MCP_PROXY_WASM_JS_RUNTIME is not set");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("hello.js"),
        include_str!("fixtures/wasm/hello.js"),
    )
    .unwrap();
    let extra = format!(
        "js_runtime = {:?}",
        Path::new(&runtime).display().to_string()
    );
    // Not App::embedded: compiling the runtime the first time, in a debug
    // build, takes longer than its startup deadline. Later runs hit the
    // compile cache.
    let config = mcp_proxy::ProxyConfig::parse(&config(dir.path(), &extra)).unwrap();
    let proxy = mcp_proxy::Proxy::from_config(config).await.unwrap();
    let mut server = http::Server::start(proxy.into_router().0).await;
    let session = http::Session::start(&server.url, TOKEN).await;

    let reply = session.call("sandboxed/shout", json!({"text": "hi"})).await;
    assert_eq!(http::success(&reply)["content"][0]["text"], "HI!");
    let reply = session
        .rpc("resources/read", json!({"uri": "sandboxed/kv://a"}))
        .await;
    assert_eq!(http::success(&reply)["contents"][0]["text"], "first");
    let reply = session
        .rpc("resources/read", json!({"uri": "sandboxed/tree://a/b%20c"}))
        .await;
    assert_eq!(http::success(&reply)["contents"][0]["text"], "a/b c");

    session.terminate().await;
    server.stop().await;
}

/// The example guest in `wasm/guests/github.js`, against a stand-in for the
/// GitHub API. Opt-in like `wasm_backend_runs_js_scripts`.
#[tokio::test]
async fn github_guest_reads_issues() {
    let Some(runtime) = std::env::var_os("MCP_PROXY_WASM_JS_RUNTIME") else {
        eprintln!("skipped: MCP_PROXY_WASM_JS_RUNTIME is not set");
        return;
    };
    let issue = json!({
        "number": 1, "title": "It breaks", "state": "open", "user": {"login": "ada"},
        "labels": [{"name": "bug"}], "comments": 1, "updated_at": "2026-12-03T00:00:00Z",
        "html_url": "https://github.com/o/r/issues/1", "body": "Steps",
    });
    let comments = json!([{"user": null, "created_at": "2026-12-03T01:00:00Z", "body": "Same"}]);
    let found = json!({"total_count": 1, "items": [issue.clone()]});
    let api = axum::Router::new()
        .route(
            "/search/issues",
            axum::routing::get(|| async { axum::Json(found) }),
        )
        .route(
            "/repos/o/r/issues/1",
            axum::routing::get(|headers: axum::http::HeaderMap| async move {
                // The host adds the token; the script never has it.
                assert_eq!(headers["authorization"], "Bearer secret");
                axum::Json(issue)
            }),
        )
        .route(
            "/repos/o/r/issues/1/comments",
            axum::routing::get(|| async { axum::Json(comments) }),
        );
    let mut api = http::Server::start(api).await;
    let origin = url::Url::parse(&api.url)
        .unwrap()
        .origin()
        .ascii_serialization();

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(
        dir.path().join("github.js"),
        include_str!("../wasm/guests/github.js"),
    )
    .unwrap();
    std::fs::write(
        dir.path().join("github.toml"),
        format!(
            r#"
[http]
allow = ["{origin}"]
[[http.inject]]
origin = "{origin}"
header = "authorization"
value = "Bearer secret"
[env]
GITHUB_API_URL = "{origin}"
"#
        ),
    )
    .unwrap();
    let extra = format!(
        "js_runtime = {:?}",
        Path::new(&runtime).display().to_string()
    );
    let config = mcp_proxy::ProxyConfig::parse(&config(dir.path(), &extra)).unwrap();
    let proxy = mcp_proxy::Proxy::from_config(config).await.unwrap();
    let mut server = http::Server::start(proxy.into_router().0).await;
    let session = http::Session::start(&server.url, TOKEN).await;

    let reply = session
        .call("sandboxed/search_issues", json!({"repo": "o/r"}))
        .await;
    let result = &http::success(&reply)["structuredContent"];
    assert_eq!(result["issues"][0]["labels"], json!(["bug"]), "{reply}");

    let reply = session
        .call("sandboxed/get_issue", json!({"repo": "o/r", "number": 1}))
        .await;
    let result = &http::success(&reply)["structuredContent"];
    assert_eq!(result["discussion"][0]["author"], "ghost", "{reply}");

    let reply = session
        .call("sandboxed/get_issue", json!({"repo": "o/r", "number": 2}))
        .await;
    assert_eq!(reply["result"]["isError"], true, "{reply}");

    let reply = session
        .rpc(
            "resources/read",
            json!({"uri": "sandboxed/github://o/r/issues/1"}),
        )
        .await;
    let text = http::success(&reply)["contents"][0]["text"]
        .as_str()
        .unwrap();
    assert!(text.starts_with("# #1 It breaks\n"), "{text}");

    let reply = session
        .rpc(
            "prompts/get",
            json!({"name": "sandboxed/triage", "arguments": {"repo": "o/r", "number": "1"}}),
        )
        .await;
    let text = &http::success(&reply)["messages"][0]["content"]["text"];
    assert!(text.as_str().unwrap().contains("Same"), "{reply}");

    session.terminate().await;
    server.stop().await;
    api.stop().await;
}

/// The example guest in `wasm/guests/docs`, over a directory of its own. Runs
/// only when `MCP_PROXY_WASM_DOCS_GUEST` names the built guest
/// (`wasm/guests/docs/build.sh`).
#[tokio::test]
async fn docs_guest_searches_and_reads_a_directory() {
    let Some(guest) = std::env::var_os("MCP_PROXY_WASM_DOCS_GUEST") else {
        eprintln!("skipped: MCP_PROXY_WASM_DOCS_GUEST is not set");
        return;
    };
    let dir = tempfile::tempdir().unwrap();
    std::fs::copy(guest, dir.path().join("docs.wasm")).unwrap();
    std::fs::write(
        dir.path().join("docs.toml"),
        "[[dirs]]\nhost = \"library\"\nguest = \"/docs\"\n",
    )
    .unwrap();
    std::fs::write(dir.path().join("secret.md"), "Needle outside").unwrap();
    let library = dir.path().join("library");
    std::fs::create_dir_all(library.join("guides/c++")).unwrap();
    std::fs::write(library.join("index.md"), "# Index\nnothing here").unwrap();
    std::fs::write(library.join("guides/c++/set up.md"), "one\nA Needle\n").unwrap();
    std::fs::write(library.join("image.png"), "Needle").unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink("../secret.md", library.join("linked.md")).unwrap();

    let mut app = app::App::embedded(&config(dir.path(), "")).await;
    let session = http::Session::start(&app.url, TOKEN).await;
    let nested = "guides/c++/set up.md";

    let reply = session.call("sandboxed/list_docs", json!({})).await;
    assert_eq!(
        http::success(&reply)["structuredContent"]["documents"],
        json!([nested, "index.md"])
    );

    let reply = session
        .call("sandboxed/search_docs", json!({"query": "needle"}))
        .await;
    let result = http::success(&reply);
    assert_eq!(
        result["structuredContent"],
        json!({"matches": [{"path": nested, "line": 2, "text": "A Needle"}], "truncated": false})
    );

    // The search links to the document by the URI the guest gives it. The
    // proxy does not yet put the backend's prefix on links in tool results.
    let uri = "docs://guides/c%2B%2B/set%20up.md";
    let link = &result["content"][1];
    assert_eq!(link["type"], "resource_link", "{reply}");
    assert!(link["uri"].as_str().unwrap().ends_with(uri), "{reply}");
    let reply = session
        .rpc("resources/read", json!({"uri": format!("sandboxed/{uri}")}))
        .await;
    let contents = &http::success(&reply)["contents"][0];
    assert_eq!(contents["text"], "one\nA Needle\n", "{reply}");
    assert_eq!(contents["mimeType"], "text/markdown", "{reply}");

    for path in ["../secret.md", "/secret.md", "linked.md", "missing.md"] {
        let reply = session
            .call("sandboxed/read_doc", json!({"path": path}))
            .await;
        assert_eq!(reply["result"]["isError"], true, "{path}: {reply}");
    }

    session.terminate().await;
    app.shutdown().await;
}

#[tokio::test]
async fn config_hot_reload_adds_a_wasm_backend() {
    let first = guest_dir(None);
    let temp = tempfile::tempdir().unwrap();
    // Named by a path relative to the config file.
    let second = temp.path().join("more");
    std::fs::create_dir(&second).unwrap();
    std::fs::write(second.join("tools.wasm"), GUEST).unwrap();
    let path = temp.path().join("proxy.toml");
    let base = config(first.path(), "");
    std::fs::write(&path, &base).unwrap();

    let proxy = mcp_proxy::Proxy::from_config(mcp_proxy::ProxyConfig::load(&path).unwrap())
        .await
        .unwrap();
    proxy.enable_hot_reload(path.clone());
    let mut server = http::Server::start(proxy.into_router().0).await;
    let session = http::Session::start(&server.url, TOKEN).await;

    let added = format!(
        "{base}\n[[backends]]\nname = \"added\"\ntransport = \"wasm\"\n\n[backends.wasm]\ndir = \"more\"\n"
    );
    std::fs::write(&path, added).unwrap();

    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let names = tool_names(&session.rpc("tools/list", json!({})).await);
        if names.contains(&"added/greet".to_string()) {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the added backend's tools never appeared: {names:?}"
        );
        tokio::time::sleep(Duration::from_millis(200)).await;
    }
    let reply = session.call("added/greet", json!({"name": "reload"})).await;
    assert_eq!(
        http::success(&reply)["structuredContent"]["greeting"],
        "hello, reload"
    );

    session.terminate().await;
    server.stop().await;
}
