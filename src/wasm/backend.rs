//! The `wasm` backend: a [`WasmServer`] behind an in-process transport.

use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;

use anyhow::{Context as _, Result};
use async_trait::async_trait;
use notify_debouncer_mini::new_debouncer;
use tower_mcp::McpRouter;
use tower_mcp::client::{ChannelTransport, ClientTransport};
use wasmtime::Engine;

use super::{Limits, ReloadReport, WasmServer};
use crate::config::WasmBackendConfig;

/// Quiet period after the last change in a watched directory before the
/// guests reload. A build writes its output in several steps.
const WATCH_DEBOUNCE: Duration = Duration::from_millis(250);

/// The engine every wasm backend shares, so compiled code and the epoch
/// ticker thread are not duplicated per backend.
fn shared_engine() -> Result<Engine> {
    static ENGINE: Mutex<Option<Engine>> = Mutex::new(None);
    let mut slot = ENGINE.lock().expect("wasm engine lock");
    if let Some(engine) = &*slot {
        return Ok(engine.clone());
    }
    let engine = super::engine()?;
    *slot = Some(engine.clone());
    Ok(engine)
}

/// Load a wasm backend's guests and return the transport the proxy
/// connects to. Fails if any guest fails to load.
pub(crate) async fn connect(name: &str, config: &WasmBackendConfig) -> Result<WasmTransport> {
    let engine = shared_engine()?;
    let limits = Limits {
        memory_bytes: config.memory_mb << 20,
        cpu_ticks: config.cpu_ms,
        yield_each_tick: true,
    };
    let router = McpRouter::new().server_info(name, env!("CARGO_PKG_VERSION"));
    let (router, server) = WasmServer::new(
        engine,
        &config.dir,
        limits,
        config.js_runtime.clone(),
        router,
    );
    let report = server.reload().await?;
    log_report(name, &report);
    let watch = if config.watch {
        Some(watch(name, &config.dir, server)?)
    } else {
        None
    };
    Ok(WasmTransport {
        inner: ChannelTransport::new(router),
        _watch: watch,
    })
}

fn log_report(backend: &str, report: &ReloadReport) {
    tracing::info!(
        backend,
        guests = ?report.guests,
        tools = ?report.tools,
        prompts = ?report.prompts,
        resources = ?report.resources,
        templates = ?report.templates,
        took_ms = report.took.as_millis() as u64,
        "Loaded wasm guests"
    );
    for (guest, grants) in &report.grants {
        tracing::info!(backend, guest, grants = ?grants, "wasm guest grants");
    }
}

/// Reload the guests whenever a file in `dir` changes, until the guard is
/// dropped.
fn watch(name: &str, dir: &Path, server: WasmServer) -> Result<WatchGuard> {
    let (tx, mut rx) = tokio::sync::mpsc::channel(1);
    let backend = name.to_string();
    let callback = move |result: notify_debouncer_mini::DebounceEventResult| match result {
        Ok(events) if !events.is_empty() => {
            let _ = tx.try_send(());
        }
        Ok(_) => {}
        Err(error) => tracing::warn!(backend = %backend, error = %error, "wasm watcher error"),
    };
    let mut debouncer = new_debouncer(WATCH_DEBOUNCE, callback).context("creating watcher")?;
    debouncer
        .watcher()
        .watch(dir, notify::RecursiveMode::NonRecursive)
        .with_context(|| format!("watching {}", dir.display()))?;
    let backend = name.to_string();
    let task = tokio::spawn(async move {
        let _debouncer = debouncer;
        while rx.recv().await.is_some() {
            match server.reload().await {
                Ok(report) => log_report(&backend, &report),
                Err(error) => tracing::warn!(
                    backend = %backend,
                    error = format!("{error:#}"),
                    "wasm reload failed; the previous guests keep serving"
                ),
            }
        }
    });
    Ok(WatchGuard(task.abort_handle()))
}

/// Stops a directory watch when the backend's transport is dropped.
struct WatchGuard(tokio::task::AbortHandle);

impl Drop for WatchGuard {
    fn drop(&mut self) {
        self.0.abort();
    }
}

/// An in-process transport to a wasm backend's router. Dropping it stops the
/// backend's directory watch.
pub(crate) struct WasmTransport {
    inner: ChannelTransport,
    _watch: Option<WatchGuard>,
}

#[async_trait]
impl ClientTransport for WasmTransport {
    async fn send(&mut self, message: &str) -> tower_mcp::error::Result<()> {
        self.inner.send(message).await
    }

    async fn recv(&mut self) -> tower_mcp::error::Result<Option<String>> {
        self.inner.recv().await
    }

    fn is_connected(&self) -> bool {
        self.inner.is_connected()
    }

    async fn close(&mut self) -> tower_mcp::error::Result<()> {
        self.inner.close().await
    }
}
