//! Per-call diagnostics: one record per client call, filled in by the layers
//! the call passes through, so a single denied, failed or slow call can be
//! explained without credentials or high-cardinality metric labels.
//!
//! The outermost data-plane layer inserts a [`CallRecord`] into the request
//! extensions. Extensions travel through canary, failover and mirror routing,
//! so every layer sees the same record. Layers record facts, never values:
//!
//! - the control that denied the call (`denied_by`);
//! - whether the cache answered it (`cache`) or it joined another identical
//!   call in flight (`coalesced`);
//! - one entry per backend attempt: the backend, the attempt kind (`primary`,
//!   `retry`, `hedge`, `failover`, `canary`, `mirror`), the outcome class, the
//!   local limit that rejected it, if any, and its timing.
//!
//! Audit and access records and the `mcp.request` span read the record when
//! the call completes. Each attempt is also emitted as a `mcp::backend` event
//! at DEBUG level, sharing the call's `call_id`.
//!
//! Metrics use bounded labels only: startup backend names (runtime-added
//! backends share `_dynamic`), attempt kinds, outcome classes and fixed
//! reason codes.
use std::convert::Infallible;
use std::future::Future;
use std::pin::Pin;
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::task::{Context, Poll};
use std::time::Instant;

use tower::Service;
use tower_mcp::router::{Extensions, RouterRequest, RouterResponse};

/// Metric label shared by backends added after startup.
pub(crate) const DYNAMIC: &str = "_dynamic";

/// One backend attempt of a call.
#[derive(Clone, Debug)]
pub(crate) struct Attempt {
    /// Backend name.
    pub backend: String,
    /// `primary`, `retry`, `hedge`, `failover`, `canary` or `mirror`.
    pub kind: &'static str,
    /// The outcome class; `rejected` when a local limit stopped the attempt
    /// before the transport, `timed_out` when the backend timeout dropped it
    /// in flight, `cancelled` when it was dropped otherwise (a hedge copy
    /// that lost).
    pub outcome: &'static str,
    /// The local limit that stopped the attempt: `circuit_breaker`,
    /// `rate_limit`, `concurrency`, `timeout` or `outlier`.
    pub rejected_by: Option<&'static str>,
    /// Time from entering the backend's middleware to reaching its transport.
    pub wait_ms: f64,
    /// Time for the attempt.
    pub duration_ms: f64,
}

struct CallState {
    call_id: String,
    denied_by: OnceLock<&'static str>,
    cache: OnceLock<&'static str>,
    coalesced: AtomicBool,
    attempts: Mutex<Vec<Attempt>>,
    // The last completed non-mirror backend entry: where the response came
    // from, and its local rejection, if any.
    served: Mutex<Option<(String, Option<&'static str>)>>,
    #[cfg(feature = "metrics")]
    metrics: Option<crate::metrics::MetricsRecorder>,
}

/// The diagnostics record of one client call.
#[derive(Clone)]
pub(crate) struct CallRecord(Arc<CallState>);

/// What audit and access records report about a completed call.
#[derive(Clone, Debug, Default)]
pub(crate) struct CallSummary {
    pub call_id: String,
    pub denied_by: Option<&'static str>,
    pub cache: Option<&'static str>,
    pub coalesced: bool,
    /// Backend attempts, excluding mirror copies.
    pub attempts: usize,
    pub served_by: Option<String>,
    pub rejected_by: Option<&'static str>,
}

impl CallRecord {
    fn new(#[cfg(feature = "metrics")] metrics: Option<crate::metrics::MetricsRecorder>) -> Self {
        Self(Arc::new(CallState {
            call_id: uuid::Uuid::new_v4().to_string(),
            denied_by: OnceLock::new(),
            cache: OnceLock::new(),
            coalesced: AtomicBool::new(false),
            attempts: Mutex::new(Vec::new()),
            served: Mutex::new(None),
            #[cfg(feature = "metrics")]
            metrics,
        }))
    }

    /// The record carried by a request, if any.
    pub(crate) fn of(extensions: &Extensions) -> Option<Self> {
        extensions.get::<Self>().cloned()
    }

    pub(crate) fn call_id(&self) -> &str {
        &self.0.call_id
    }

    /// Run metric emissions against this proxy's recorder.
    #[allow(unused_variables)]
    fn emit(&self, record: impl FnOnce()) {
        #[cfg(feature = "metrics")]
        match &self.0.metrics {
            Some(recorder) => recorder.emit(record),
            None => record(),
        }
    }

    pub(crate) fn summary(&self) -> CallSummary {
        let attempts = self
            .0
            .attempts
            .lock()
            .expect("attempts")
            .iter()
            .filter(|attempt| attempt.kind != "mirror")
            .count();
        let served = self.0.served.lock().expect("served").clone();
        CallSummary {
            call_id: self.0.call_id.clone(),
            denied_by: self.0.denied_by.get().copied(),
            cache: self.0.cache.get().copied(),
            coalesced: self.0.coalesced.load(Ordering::Relaxed),
            attempts,
            served_by: served.as_ref().map(|(backend, _)| backend.clone()),
            rejected_by: served.and_then(|(_, rejected)| rejected),
        }
    }

    /// A record without a metrics recorder, for tests.
    #[cfg(test)]
    pub(crate) fn for_test() -> Self {
        Self::new(
            #[cfg(feature = "metrics")]
            None,
        )
    }

    /// The attempts recorded so far, including mirror copies.
    #[cfg(test)]
    pub(crate) fn attempts(&self) -> Vec<Attempt> {
        self.0.attempts.lock().expect("attempts").clone()
    }

    fn attempt(&self, label: &str, attempt: Attempt) {
        tracing::debug!(
            target: "mcp::backend",
            call_id = %self.0.call_id,
            backend = %attempt.backend,
            kind = attempt.kind,
            outcome = attempt.outcome,
            rejected_by = attempt.rejected_by,
            wait_ms = attempt.wait_ms,
            duration_ms = attempt.duration_ms,
            "backend attempt"
        );
        #[cfg(feature = "metrics")]
        {
            let label = label.to_string();
            let (kind, outcome, rejected) = (attempt.kind, attempt.outcome, attempt.rejected_by);
            self.emit(move || {
                metrics::counter!(
                    "mcp_proxy_backend_attempts_total",
                    "backend" => label.clone(),
                    "kind" => kind,
                    "outcome" => outcome,
                )
                .increment(1);
                if let Some(reason) = rejected {
                    metrics::counter!(
                        "mcp_proxy_backend_rejections_total",
                        "backend" => label,
                        "reason" => reason,
                    )
                    .increment(1);
                }
            });
        }
        #[cfg(not(feature = "metrics"))]
        let _ = label;
        self.0.attempts.lock().expect("attempts").push(attempt);
    }
}

/// Record that `reason` denied the call. The first denial wins.
pub(crate) fn deny(extensions: &Extensions, reason: &'static str) {
    let Some(record) = extensions.get::<CallRecord>() else {
        return;
    };
    if record.0.denied_by.set(reason).is_ok() {
        record.emit(|| {
            #[cfg(feature = "metrics")]
            metrics::counter!("mcp_proxy_denials_total", "reason" => reason).increment(1);
        });
    }
}

/// Record whether the cache answered the call: `hit`, `miss` or `bypass`.
pub(crate) fn cache(extensions: &Extensions, value: &'static str) {
    if let Some(record) = extensions.get::<CallRecord>() {
        let _ = record.0.cache.set(value);
    }
}

/// Record that the call joined another identical call's flight.
pub(crate) fn coalesced(extensions: &Extensions) {
    if let Some(record) = extensions.get::<CallRecord>() {
        record.0.coalesced.store(true, Ordering::Relaxed);
    }
}

/// Inserts a fresh [`CallRecord`] into every request. Outermost layer.
#[derive(Clone)]
pub(crate) struct CallRecordService<S> {
    inner: S,
    #[cfg(feature = "metrics")]
    metrics: Option<crate::metrics::MetricsRecorder>,
}

impl<S> CallRecordService<S> {
    pub(crate) fn new(
        inner: S,
        #[cfg(feature = "metrics")] metrics: Option<crate::metrics::MetricsRecorder>,
    ) -> Self {
        Self {
            inner,
            #[cfg(feature = "metrics")]
            metrics,
        }
    }
}

impl<S> Service<RouterRequest> for CallRecordService<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: RouterRequest) -> Self::Future {
        req.extensions.insert(CallRecord::new(
            #[cfg(feature = "metrics")]
            self.metrics.clone(),
        ));
        self.inner.call(req)
    }
}

/// The attempt kind set by routing above the per-backend layer.
#[derive(Clone, Copy, Debug)]
pub(crate) struct AttemptKind(pub &'static str);

/// Mark the attempts of this request as `kind` (failover, canary, mirror).
pub(crate) fn set_kind(extensions: &mut Extensions, kind: &'static str) {
    extensions.insert(AttemptKind(kind));
}

// One call of one backend's middleware: what happened before the transport.
struct EntryState {
    backend: String,
    label: String,
    kind: &'static str,
    started: Instant,
    dispatches: AtomicU32,
    hedges: AtomicU32,
    rejection: OnceLock<&'static str>,
    // Dispatched attempts dropped before completing; finalized when the
    // entry completes, once the stage that dropped them is known.
    dropped: Mutex<Vec<Attempt>>,
}

#[derive(Clone)]
struct Entry(Arc<EntryState>);

// Retry calls of one hedge copy (or of the entry, without hedging).
#[derive(Clone, Default)]
struct RetryCounter(Arc<AtomicU32>);

// Which retry and hedge copy a dispatched request is.
#[derive(Clone, Copy, Default)]
struct AttemptIndex {
    retry: u32,
    hedge: u32,
}

type BoxFuture = Pin<Box<dyn Future<Output = Result<RouterResponse, Infallible>> + Send>>;

/// Outermost service of a backend's middleware: opens an entry and records
/// a rejected attempt when nothing reached the transport.
#[derive(Clone)]
pub(crate) struct EntryService<S> {
    inner: S,
    backend: String,
    label: String,
    outlier: bool,
}

impl<S> EntryService<S> {
    /// `label` is the bounded metric label for `backend`.
    pub(crate) fn new(inner: S, backend: &str, label: &str, outlier: bool) -> Self {
        Self {
            inner,
            backend: backend.to_string(),
            label: label.to_string(),
            outlier,
        }
    }
}

impl<S> Service<RouterRequest> for EntryService<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
    S::Future: Send + 'static,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = BoxFuture;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: RouterRequest) -> Self::Future {
        let Some(record) = CallRecord::of(&req.extensions) else {
            return Box::pin(self.inner.call(req));
        };
        let kind = req
            .extensions
            .get::<AttemptKind>()
            .map_or("primary", |kind| kind.0);
        let entry = Entry(Arc::new(EntryState {
            backend: self.backend.clone(),
            label: self.label.clone(),
            kind,
            started: Instant::now(),
            dispatches: AtomicU32::new(0),
            hedges: AtomicU32::new(0),
            rejection: OnceLock::new(),
            dropped: Mutex::new(Vec::new()),
        }));
        req.extensions.insert(entry.clone());
        req.extensions.insert(RetryCounter::default());
        req.extensions.insert(AttemptIndex::default());
        let outlier = self.outlier;
        let future = self.inner.call(req);
        Box::pin(async move {
            let response = future.await?;
            let state = &entry.0;
            let stage = state.rejection.get().copied();
            let dropped = std::mem::take(&mut *state.dropped.lock().expect("dropped"));
            for mut attempt in dropped {
                if let Some(reason) = stage {
                    attempt.outcome = if reason == "timeout" {
                        "timed_out"
                    } else {
                        "cancelled"
                    };
                    attempt.rejected_by = Some(reason);
                }
                record.attempt(&state.label, attempt);
            }
            let dispatched = state.dispatches.load(Ordering::SeqCst) > 0;
            let rejected = if dispatched {
                stage
            } else {
                let reason = stage.unwrap_or(if outlier { "outlier" } else { "unknown" });
                let elapsed = state.started.elapsed().as_secs_f64() * 1000.0;
                record.attempt(
                    &state.label,
                    Attempt {
                        backend: state.backend.clone(),
                        kind: state.kind,
                        outcome: "rejected",
                        rejected_by: Some(reason),
                        wait_ms: elapsed,
                        duration_ms: elapsed,
                    },
                );
                Some(reason)
            };
            if state.kind != "mirror" {
                *record.0.served.lock().expect("served") = Some((state.backend.clone(), rejected));
            }
            Ok(response)
        })
    }
}

/// Wraps one error-producing stage (concurrency, rate limit, timeout,
/// circuit breaker) and records it as the rejection reason when its error
/// is the first one in this entry.
#[derive(Clone)]
pub(crate) struct StageRejection<S> {
    inner: S,
    reason: &'static str,
}

impl<S> StageRejection<S> {
    pub(crate) fn new(inner: S, reason: &'static str) -> Self {
        Self { inner, reason }
    }
}

impl<S> Service<RouterRequest> for StageRejection<S>
where
    S: Service<RouterRequest, Response = RouterResponse>,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
{
    type Response = RouterResponse;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<RouterResponse, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: RouterRequest) -> Self::Future {
        let entry = req.extensions.get::<Entry>().cloned();
        let reason = self.reason;
        let future = self.inner.call(req);
        Box::pin(async move {
            let result = future.await;
            if result.is_err()
                && let Some(entry) = entry
            {
                // An inner stage's error passes through outer stages; the
                // first stage to see it is the one that produced it.
                let _ = entry.0.rejection.set(reason);
            }
            result
        })
    }
}

/// Between hedging and retry: numbers hedge copies.
#[derive(Clone)]
pub(crate) struct HedgeStamp<S>(pub S);

impl<S> Service<RouterRequest> for HedgeStamp<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, mut req: RouterRequest) -> Self::Future {
        if let Some(entry) = req.extensions.get::<Entry>() {
            let hedge = entry.0.hedges.fetch_add(1, Ordering::SeqCst);
            let mut index = req
                .extensions
                .get::<AttemptIndex>()
                .copied()
                .unwrap_or_default();
            index.hedge = hedge;
            req.extensions.insert(index);
            // Each copy counts its own retries.
            req.extensions.insert(RetryCounter::default());
        }
        self.0.call(req)
    }
}

/// Between retry and the transport: numbers retries.
#[derive(Clone)]
pub(crate) struct RetryStamp<S>(pub S);

impl<S> Service<RouterRequest> for RetryStamp<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, mut req: RouterRequest) -> Self::Future {
        if let Some(counter) = req.extensions.get::<RetryCounter>() {
            let retry = counter.0.fetch_add(1, Ordering::SeqCst);
            let mut index = req
                .extensions
                .get::<AttemptIndex>()
                .copied()
                .unwrap_or_default();
            index.retry = retry;
            req.extensions.insert(index);
        }
        self.0.call(req)
    }
}

// Records a dispatched attempt when it completes or is dropped.
struct Dispatched {
    record: CallRecord,
    entry: Entry,
    kind: &'static str,
    wait_ms: f64,
    started: Instant,
    done: bool,
}

impl Dispatched {
    fn attempt(&self, outcome: &'static str) -> Attempt {
        Attempt {
            backend: self.entry.0.backend.clone(),
            kind: self.kind,
            outcome,
            rejected_by: None,
            wait_ms: self.wait_ms,
            duration_ms: self.started.elapsed().as_secs_f64() * 1000.0,
        }
    }
    fn finish(&mut self, outcome: &'static str) {
        self.done = true;
        self.record
            .attempt(&self.entry.0.label, self.attempt(outcome));
    }
}

impl Drop for Dispatched {
    fn drop(&mut self) {
        if !self.done {
            let attempt = self.attempt("cancelled");
            self.entry.0.dropped.lock().expect("dropped").push(attempt);
        }
    }
}

/// At the transport: records each dispatched attempt.
#[derive(Clone)]
pub(crate) struct DispatchService<S>(pub S);

impl<S> Service<RouterRequest> for DispatchService<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
    S::Future: Send + 'static,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = BoxFuture;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, req: RouterRequest) -> Self::Future {
        let (Some(record), Some(entry)) = (
            CallRecord::of(&req.extensions),
            req.extensions.get::<Entry>().cloned(),
        ) else {
            return Box::pin(self.0.call(req));
        };
        let index = req
            .extensions
            .get::<AttemptIndex>()
            .copied()
            .unwrap_or_default();
        entry.0.dispatches.fetch_add(1, Ordering::SeqCst);
        let kind = if index.retry > 0 {
            "retry"
        } else if index.hedge > 0 {
            "hedge"
        } else {
            entry.0.kind
        };
        let mut guard = Dispatched {
            record,
            wait_ms: entry.0.started.elapsed().as_secs_f64() * 1000.0,
            entry,
            kind,
            started: Instant::now(),
            done: false,
        };
        let future = self.0.call(req);
        Box::pin(async move {
            let response = future.await?;
            guard.finish(crate::outcome::Outcome::from_response(&response).as_str());
            Ok(response)
        })
    }
}

// Set when a request passes a gate implemented by another crate.
#[cfg(feature = "oauth")]
#[derive(Clone, Default)]
struct GateFlag(Arc<AtomicBool>);

/// Records `reason` as the denial when a wrapped third-party gate answers
/// with an error without calling its inner service.
#[cfg(feature = "oauth")]
#[derive(Clone)]
pub(crate) struct Gate<S> {
    inner: S,
    reason: &'static str,
}

#[cfg(feature = "oauth")]
impl<S> Gate<S> {
    pub(crate) fn new(inner: S, reason: &'static str) -> Self {
        Self { inner, reason }
    }
}

#[cfg(feature = "oauth")]
impl<S> Service<RouterRequest> for Gate<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
    S::Future: Send + 'static,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = BoxFuture;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, mut req: RouterRequest) -> Self::Future {
        let flag = GateFlag::default();
        req.extensions.insert(flag.clone());
        let extensions = req.extensions.clone();
        let reason = self.reason;
        let future = self.inner.call(req);
        Box::pin(async move {
            let response = future.await?;
            if response.inner.is_err() && !flag.0.load(Ordering::SeqCst) {
                deny(&extensions, reason);
            }
            Ok(response)
        })
    }
}

/// The inner side of a [`Gate`]: marks that the request got through.
#[cfg(feature = "oauth")]
#[derive(Clone)]
pub(crate) struct GatePassed<S>(pub S);

#[cfg(feature = "oauth")]
impl<S> Service<RouterRequest> for GatePassed<S>
where
    S: Service<RouterRequest, Response = RouterResponse, Error = Infallible>,
{
    type Response = RouterResponse;
    type Error = Infallible;
    type Future = S::Future;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), Infallible>> {
        self.0.poll_ready(cx)
    }

    fn call(&mut self, req: RouterRequest) -> Self::Future {
        if let Some(flag) = req.extensions.get::<GateFlag>() {
            flag.0.store(true, Ordering::SeqCst);
        }
        self.0.call(req)
    }
}

/// Records `reason` as the denial when the wrapped service fails, before a
/// `CatchError` fold turns the error into a response.
#[derive(Clone)]
pub(crate) struct DenyOnError<S> {
    inner: S,
    reason: &'static str,
}

impl<S> DenyOnError<S> {
    pub(crate) fn new(inner: S, reason: &'static str) -> Self {
        Self { inner, reason }
    }
}

impl<S> Service<RouterRequest> for DenyOnError<S>
where
    S: Service<RouterRequest, Response = RouterResponse>,
    S::Future: Send + 'static,
    S::Error: Send + 'static,
{
    type Response = RouterResponse;
    type Error = S::Error;
    type Future = Pin<Box<dyn Future<Output = Result<RouterResponse, S::Error>> + Send>>;

    fn poll_ready(&mut self, cx: &mut Context<'_>) -> Poll<Result<(), S::Error>> {
        self.inner.poll_ready(cx)
    }

    fn call(&mut self, req: RouterRequest) -> Self::Future {
        let extensions = req.extensions.clone();
        let reason = self.reason;
        let future = self.inner.call(req);
        Box::pin(async move {
            let result = future.await;
            if result.is_err() {
                deny(&extensions, reason);
            }
            result
        })
    }
}

/// A non-reversible identifier for an MCP session: the first 8 bytes of
/// SHA-256 over the session id, hex encoded.
#[derive(Clone, Debug)]
pub(crate) struct SessionFingerprint(pub String);

impl SessionFingerprint {
    pub(crate) fn of(session_id: &str) -> Self {
        use sha2::{Digest, Sha256};
        let digest = Sha256::digest(format!("mcp-proxy:session:{session_id}").as_bytes());
        Self(digest[..8].iter().map(|b| format!("{b:02x}")).collect())
    }
}

/// Caller attribution for audit and access records.
pub(crate) fn caller(extensions: &Extensions) -> (Option<String>, Option<String>) {
    (
        crate::management::session_principal(extensions).filter(|p| !p.is_empty()),
        extensions
            .get::<SessionFingerprint>()
            .map(|fingerprint| fingerprint.0.clone()),
    )
}

/// HTTP middleware: fingerprint the `Mcp-Session-Id` header for the router.
pub(crate) fn session_fingerprints(router: axum::Router) -> axum::Router {
    router.layer(axum::middleware::from_fn(
        |mut req: axum::extract::Request, next: axum::middleware::Next| async move {
            let fingerprint = req
                .headers()
                .get("mcp-session-id")
                .and_then(|value| value.to_str().ok())
                .map(SessionFingerprint::of);
            if let Some(fingerprint) = fingerprint {
                req.extensions_mut().insert(fingerprint);
            }
            next.run(req).await
        },
    ))
}

/// Attempt recording for a backend added after startup. Its metric label is
/// `_dynamic`, so runtime additions cannot create new metric series.
#[derive(Clone)]
pub(crate) struct DynamicAttempts {
    backend: String,
}

impl DynamicAttempts {
    pub(crate) fn new(backend: &str) -> Self {
        Self {
            backend: backend.to_string(),
        }
    }
}

impl<S> tower::Layer<S> for DynamicAttempts {
    type Service = EntryService<DispatchService<S>>;

    fn layer(&self, inner: S) -> Self::Service {
        EntryService::new(DispatchService(inner), &self.backend, DYNAMIC, false)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tower::ServiceExt;
    use tower_mcp::protocol::{McpRequest, RequestId};

    fn request(record: &CallRecord) -> RouterRequest {
        let mut extensions = Extensions::new();
        extensions.insert(record.clone());
        RouterRequest {
            id: RequestId::Number(1),
            inner: McpRequest::Ping,
            extensions,
        }
    }

    #[test]
    fn the_first_denial_wins_and_requests_without_a_record_are_ignored() {
        let record = CallRecord::for_test();
        let req = request(&record);
        deny(&req.extensions, "rbac");
        deny(&req.extensions, "locked_args");
        cache(&req.extensions, "miss");
        coalesced(&req.extensions);
        let summary = record.summary();
        assert_eq!(summary.denied_by, Some("rbac"));
        assert_eq!(summary.cache, Some("miss"));
        assert!(summary.coalesced);
        assert_eq!(summary.call_id.len(), 36);
        deny(&Extensions::new(), "rbac");
    }

    #[test]
    fn session_fingerprints_are_stable_short_and_do_not_contain_the_id() {
        let id = "8f6d2c1e-sentinel-session";
        let fingerprint = SessionFingerprint::of(id).0;
        assert_eq!(fingerprint, SessionFingerprint::of(id).0);
        assert_ne!(fingerprint, SessionFingerprint::of("other").0);
        assert_eq!(fingerprint.len(), 16);
        assert!(!fingerprint.contains("sentinel"));
    }

    #[tokio::test]
    async fn errors_before_a_catch_error_fold_are_recorded_as_denials() {
        let record = CallRecord::for_test();
        let failing = tower::service_fn(|_: RouterRequest| async {
            Err::<RouterResponse, tower::BoxError>("limited".into())
        });
        let result = DenyOnError::new(failing, "global_rate_limit")
            .oneshot(request(&record))
            .await;
        assert!(result.is_err());
        assert_eq!(record.summary().denied_by, Some("global_rate_limit"));
    }

    #[cfg(feature = "oauth")]
    #[tokio::test]
    async fn a_gate_records_only_its_own_rejections() {
        let reply = |inner| RouterResponse {
            id: RequestId::Number(1),
            inner,
        };
        // A gate that rejects without calling its inner service.
        let record = CallRecord::for_test();
        let rejecting = tower::service_fn(move |_: RouterRequest| async move {
            Ok::<_, Infallible>(reply(Err(tower_mcp_types::JsonRpcError::invalid_params(
                "scope",
            ))))
        });
        Gate::new(rejecting, "auth_scope")
            .oneshot(request(&record))
            .await
            .unwrap();
        assert_eq!(record.summary().denied_by, Some("auth_scope"));

        // An error from behind the gate is not the gate's denial.
        let record = CallRecord::for_test();
        let backend = tower::service_fn(move |_: RouterRequest| async move {
            Ok::<_, Infallible>(reply(Err(tower_mcp_types::JsonRpcError::internal_error(
                "backend",
            ))))
        });
        Gate::new(GatePassed(backend), "auth_scope")
            .oneshot(request(&record))
            .await
            .unwrap();
        assert_eq!(record.summary().denied_by, None);
    }
}
