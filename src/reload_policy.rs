//! Admission, last-attempt status and the live backend set for the supported
//! live-reload contract.
//!
//! Diagnostics built here never carry configuration values. Revisions are
//! identified by the SHA-256 digest of the config file bytes, restart reasons
//! by a code and a configuration path, and apply failures by a fixed class.
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::sync::{Arc, Mutex};

use chrono::{DateTime, Utc};
use serde::Serialize;
use serde_json::Value;

use crate::config::{BackendConfig, ProxyConfig};

const CONNECTION_FIELDS: &[&str] = &[
    "name",
    "transport",
    "command",
    "args",
    "url",
    "env",
    "bearer_token",
    "headers",
    "wasm",
];
const RESTART: &str = "Restart required: this revision changes startup policy or a policy-bearing backend; active configuration retained";

/// SHA-256 of `bytes`, hex encoded: the same value `sha256sum` prints for a file.
pub(crate) fn digest(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Canonical JSON of a backend, used to detect connection changes.
///
/// Fingerprints contain credentials: compare them, never serialize them.
pub(crate) fn config_fingerprint(backend: &BackendConfig) -> String {
    let mut value = serde_json::to_value(backend).expect("backend object");
    value.sort_all_objects();
    serde_json::to_string(&value).expect("backend fingerprint")
}

/// Why a revision cannot be applied without a restart.
#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub(crate) struct RestartReason {
    /// `global_changed`, `policy_backend_changed`,
    /// `referenced_backend_changed` or `backend_policy_added`.
    pub code: &'static str,
    /// Configuration path, for example `proxy.rate_limit` or
    /// `backends.api.retry`. Never a value.
    pub path: String,
}

impl RestartReason {
    fn new(code: &'static str, path: impl Into<String>) -> Self {
        Self {
            code,
            path: path.into(),
        }
    }
}

/// A rejected revision; displays the generic restart message only.
#[derive(Debug)]
pub(crate) struct RestartRequired(pub Vec<RestartReason>);

impl std::fmt::Display for RestartRequired {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(RESTART)
    }
}

impl std::error::Error for RestartRequired {}

/// The reasons carried by an admission error, empty for other errors.
pub(crate) fn restart_reasons(error: &anyhow::Error) -> Vec<RestartReason> {
    error
        .downcast_ref::<RestartRequired>()
        .map(|restart| restart.0.clone())
        .unwrap_or_default()
}

#[derive(Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub(crate) struct ReloadStatus {
    pub watcher_active: bool,
    pub last_result: &'static str,
    pub applied: bool,
    pub restart_required: bool,
    /// Counter of admitted config file revisions; startup is 0.
    pub desired_revision: u64,
    /// The newest desired revision whose backends were all applied.
    pub applied_revision: u64,
    /// Backends of the desired revision that failed to apply and are retried.
    pub failed_backends: Vec<String>,
    /// SHA-256 of the config file the proxy started from; null without a file.
    pub startup_digest: Option<String>,
    /// SHA-256 of the newest admitted config file.
    pub desired_digest: Option<String>,
    /// SHA-256 of the newest config file whose backends all applied.
    pub applied_digest: Option<String>,
    /// SHA-256 of the file the last attempt read, including a rejected or
    /// invalid one; null when it could not be read.
    pub last_attempt_digest: Option<String>,
    /// When the last reload attempt, retry or saved update ran.
    pub last_attempt_at: Option<DateTime<Utc>>,
    /// When `applied_digest` was applied (startup counts).
    pub applied_at: Option<DateTime<Utc>>,
    /// Why the last rejected revision requires a restart; cleared when a
    /// later revision is admitted.
    pub restart_reasons: Vec<RestartReason>,
}

/// Where a live backend came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum BackendSource {
    /// The startup configuration.
    Startup,
    /// Added or replaced by the watched config file.
    File,
    /// The admin API or the `proxy/add_backend` tool.
    Admin,
}

/// Where applying a backend failed. Error messages are never reported:
/// transport errors can quote URLs, commands and header values.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
#[serde(rename_all = "snake_case")]
pub(crate) enum FailureClass {
    /// The backend definition cannot be built (missing field or feature).
    Config,
    /// The stdio command, or a wasm backend's guests, could not be started.
    Spawn,
    /// The WebSocket connection could not be opened.
    #[cfg_attr(not(feature = "websocket"), allow(dead_code))]
    Connect,
    /// MCP initialization failed; for HTTP this includes connection errors.
    Initialize,
}

/// A desired change to a backend that has not applied yet.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub(crate) struct PendingUpdate {
    pub error: FailureClass,
    /// Failed attempts for this revision.
    pub attempts: u32,
    pub next_retry_at: DateTime<Utc>,
}

/// One backend of the live set.
#[derive(Clone, Debug, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub(crate) struct LiveBackend {
    pub name: String,
    pub transport: String,
    pub source: BackendSource,
    /// The backend carries startup policy or is a routing or composite
    /// target, so changing it requires a restart.
    pub restart_to_change: bool,
    /// `active` when the backend is registered, `missing` when the watched
    /// file declares it but it has never applied.
    pub state: &'static str,
    /// Set while the desired revision of this backend has not applied. An
    /// `active` backend with a pending update is still the previous one.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pending_update: Option<PendingUpdate>,
    #[serde(skip)]
    fingerprint: Option<String>,
}

/// What a revision would change in the live backend set.
#[derive(Clone, Debug, Default, PartialEq, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub(crate) struct BackendChanges {
    pub added: Vec<String>,
    /// Startup and file backends the revision no longer declares. Backends
    /// added through the admin API are outside the file and are kept.
    pub removed: Vec<String>,
    /// A connection field changed. Which one is not reported.
    pub replaced: Vec<String>,
    pub unchanged: Vec<String>,
}

/// The live configuration: frozen startup policy plus the live backend set.
#[derive(Clone, Serialize)]
#[cfg_attr(feature = "openapi", derive(utoipa::ToSchema))]
pub(crate) struct EffectiveConfig {
    pub startup_digest: Option<String>,
    pub applied_digest: Option<String>,
    /// The redacted startup configuration, with the same allowlist as
    /// `/admin/config`. Startup policy cannot change without a restart, so
    /// this is the live policy. Its `backends` lists startup backends only;
    /// see `backends` for the live set.
    #[cfg_attr(feature = "openapi", schema(value_type = Object))]
    pub policy: Value,
    /// Backends that are registered or that the watched file declares.
    pub backends: Vec<LiveBackend>,
}

struct Inner {
    // Never serialize or Debug-format these credential-bearing snapshots.
    startup: Value,
    connections: crate::lifecycle::Connections,
    plain_policy: Value,
    status: Mutex<ReloadStatus>,
    live: Mutex<BTreeMap<String, LiveBackend>>,
    // Watcher reload attempts by result, for metrics.
    reloads: Mutex<BTreeMap<&'static str, u64>>,
    // Backend names declared by the newest admitted file revision. While the
    // watcher is active, only the file may change them.
    file_names: Mutex<HashSet<String>>,
    // Serializes reload passes and management mutations so an ownership check
    // and the backend commit that follows it cannot interleave with another.
    mutations: tokio::sync::Mutex<()>,
}

#[derive(Clone)]
pub(crate) struct ReloadPolicy(Arc<Inner>);

fn policy_projection(mut backend: Value) -> Value {
    for field in CONNECTION_FIELDS {
        backend
            .as_object_mut()
            .expect("backend object")
            .remove(*field);
    }
    backend
}
fn backends(config: &Value) -> HashMap<&str, &Value> {
    config["backends"]
        .as_array()
        .expect("backend array")
        .iter()
        .map(|backend| (backend["name"].as_str().expect("backend name"), backend))
        .collect()
}
fn keys<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> BTreeSet<&'a str> {
    [a, b]
        .into_iter()
        .flatten()
        .filter_map(Value::as_object)
        .flat_map(|object| object.keys().map(String::as_str))
        .collect()
}
/// Fields that differ between two backend projections, as `backends.{name}.{field}`.
fn field_paths(name: &str, a: Option<&Value>, b: Option<&Value>) -> Vec<String> {
    let paths: Vec<String> = keys(a, b)
        .into_iter()
        .filter(|field| a.and_then(|a| a.get(*field)) != b.and_then(|b| b.get(*field)))
        .map(|field| format!("backends.{name}.{field}"))
        .collect();
    if paths.is_empty() {
        vec![format!("backends.{name}")]
    } else {
        paths
    }
}
fn now() -> DateTime<Utc> {
    Utc::now()
}

impl ReloadPolicy {
    pub fn new(config: &ProxyConfig) -> Self {
        let plain: BackendConfig =
            serde_json::from_value(serde_json::json!({"name":"", "transport":"http"}))
                .expect("backend defaults");
        let mut startup = serde_json::to_value(config).expect("serializable config");
        startup.sort_all_objects();
        let file_names = config.backends.iter().map(|b| b.name.clone()).collect();
        // Read once at construction, right after the file was loaded. A later
        // edit is picked up by the watcher's first pass.
        let startup_digest = config
            .source_path
            .as_ref()
            .and_then(|path| std::fs::read(path).ok())
            .map(|bytes| digest(&bytes));
        let policy = Self(Arc::new(Inner {
            startup,
            connections: crate::lifecycle::Connections::new(),
            plain_policy: policy_projection(
                serde_json::to_value(plain).expect("serializable backend"),
            ),
            status: Mutex::new(ReloadStatus {
                watcher_active: false,
                last_result: "startup",
                applied: true,
                restart_required: false,
                desired_revision: 0,
                applied_revision: 0,
                failed_backends: Vec::new(),
                desired_digest: startup_digest.clone(),
                applied_digest: startup_digest.clone(),
                last_attempt_digest: startup_digest.clone(),
                startup_digest,
                last_attempt_at: None,
                applied_at: Some(now()),
                restart_reasons: Vec::new(),
            }),
            live: Mutex::new(BTreeMap::new()),
            reloads: Mutex::new(BTreeMap::new()),
            file_names: Mutex::new(file_names),
            mutations: tokio::sync::Mutex::new(()),
        }));
        let live = config
            .backends
            .iter()
            .map(|backend| {
                let entry = LiveBackend {
                    name: backend.name.clone(),
                    transport: transport_name(backend),
                    source: BackendSource::Startup,
                    restart_to_change: !policy.backend_reasons(&backend.name).is_empty(),
                    state: "active",
                    pending_update: None,
                    fingerprint: Some(config_fingerprint(backend)),
                };
                (backend.name.clone(), entry)
            })
            .collect();
        *policy.0.live.lock().expect("live backends") = live;
        policy
    }
    pub fn connections(&self) -> &crate::lifecycle::Connections {
        &self.0.connections
    }
    /// Validate management additions against the same complete startup contract.
    pub fn prepare_http_backend(
        &self,
        name: &str,
        url: &str,
        bearer_token: Option<&str>,
    ) -> anyhow::Result<BackendConfig> {
        let mut config: ProxyConfig = serde_json::from_value(self.0.startup.clone())?;
        config.backends.retain(|backend| backend.name != name);
        config
            .backends
            .push(serde_json::from_value(serde_json::json!({
                "name": name, "transport": "http", "url": url,
                "bearer_token": bearer_token,
            }))?);
        config.prepare()?;
        config
            .backends
            .pop()
            .ok_or_else(|| anyhow::anyhow!("missing prepared backend"))
    }
    pub fn status(&self) -> ReloadStatus {
        self.0.status.lock().expect("reload status").clone()
    }
    /// The redacted startup policy. It is the live policy: it cannot change
    /// without a restart.
    pub fn policy_view(&self) -> Value {
        crate::config_view::redacted_value(&self.0.startup)
    }
    /// The live configuration: frozen startup policy and live backends.
    pub fn effective(&self) -> EffectiveConfig {
        let status = self.status();
        EffectiveConfig {
            startup_digest: status.startup_digest,
            applied_digest: status.applied_digest,
            policy: self.policy_view(),
            backends: self.live_backends(),
        }
    }
    /// The live backend set, sorted by name.
    pub fn live_backends(&self) -> Vec<LiveBackend> {
        self.0
            .live
            .lock()
            .expect("live backends")
            .values()
            .cloned()
            .collect()
    }
    pub fn started(&self) {
        self.0.status.lock().expect("reload status").watcher_active = true;
    }
    pub fn stopped(&self) {
        let mut status = self.0.status.lock().expect("reload status");
        status.watcher_active = false;
        status.last_result = "stopped";
    }
    pub fn record(&self, result: &'static str, applied: bool, restart_required: bool) {
        let mut status = self.0.status.lock().expect("reload status");
        status.last_result = result;
        status.applied = applied;
        status.restart_required = restart_required;
    }
    /// Count a watcher reload attempt that ended with `result`.
    pub fn count_reload(&self, result: &'static str) {
        *self
            .0
            .reloads
            .lock()
            .expect("reload counts")
            .entry(result)
            .or_insert(0) += 1;
    }
    /// Watcher reload attempts by result.
    #[cfg(feature = "metrics")]
    pub fn reload_counts(&self) -> Vec<(&'static str, u64)> {
        self.0
            .reloads
            .lock()
            .expect("reload counts")
            .iter()
            .map(|(result, count)| (*result, *count))
            .collect()
    }
    /// Names of the backends the proxy started with, and the separator.
    #[cfg(feature = "metrics")]
    pub fn startup_backends(&self) -> (Vec<String>, String) {
        let names = backends(&self.0.startup)
            .keys()
            .map(|name| name.to_string())
            .collect();
        let separator = self.0.startup["proxy"]["separator"]
            .as_str()
            .unwrap_or("/")
            .to_string();
        (names, separator)
    }
    /// Record that an attempt read the file with `digest` (`None` when the
    /// file could not be read).
    pub fn record_attempt(&self, digest: Option<String>) {
        let mut status = self.0.status.lock().expect("reload status");
        status.last_attempt_digest = digest;
        status.last_attempt_at = Some(now());
    }
    /// Record a retry pass of the desired revision.
    pub fn record_retry(&self) {
        self.0.status.lock().expect("reload status").last_attempt_at = Some(now());
    }
    /// Record why the last attempted revision requires a restart.
    pub fn record_rejected(&self, reasons: Vec<RestartReason>) {
        self.0.status.lock().expect("reload status").restart_reasons = reasons;
    }
    /// Record an admitted revision: it becomes the desired one.
    pub fn record_admitted(&self, digest: Option<String>) {
        let mut status = self.0.status.lock().expect("reload status");
        status.desired_digest = digest;
        status.restart_reasons.clear();
    }
    /// Record which revision the watcher wants and which it has fully applied.
    pub fn record_revisions(&self, desired: u64, applied: u64, failed: Vec<String>) {
        let mut status = self.0.status.lock().expect("reload status");
        if failed.is_empty() && status.applied_digest != status.desired_digest {
            status.applied_digest = status.desired_digest.clone();
            status.applied_at = Some(now());
        }
        status.desired_revision = desired;
        status.applied_revision = applied;
        status.failed_backends = failed;
    }
    /// A backend now serves under `name`, from `source`.
    pub fn backend_active(&self, backend: &BackendConfig, source: BackendSource) {
        let entry = LiveBackend {
            name: backend.name.clone(),
            transport: transport_name(backend),
            source,
            restart_to_change: !self.backend_reasons(&backend.name).is_empty(),
            state: "active",
            pending_update: None,
            fingerprint: Some(config_fingerprint(backend)),
        };
        self.0
            .live
            .lock()
            .expect("live backends")
            .insert(backend.name.clone(), entry);
    }
    /// The backend under `name` was removed.
    pub fn backend_removed(&self, name: &str) {
        self.0.live.lock().expect("live backends").remove(name);
    }
    /// The desired revision of `backend` failed to apply and will be retried.
    pub fn backend_failed(&self, backend: &BackendConfig, update: PendingUpdate) {
        let mut live = self.0.live.lock().expect("live backends");
        let entry = live
            .entry(backend.name.clone())
            .or_insert_with(|| LiveBackend {
                name: backend.name.clone(),
                transport: transport_name(backend),
                source: BackendSource::File,
                restart_to_change: false,
                state: "missing",
                pending_update: None,
                fingerprint: None,
            });
        entry.pending_update = Some(update);
    }
    /// Drop pending updates, and never-applied entries, that the file no
    /// longer declares.
    pub fn retain_desired(&self, desired: &HashMap<String, String>) {
        let mut live = self.0.live.lock().expect("live backends");
        live.retain(|name, entry| entry.state == "active" || desired.contains_key(name));
        for (name, entry) in live.iter_mut() {
            if !desired.contains_key(name) {
                entry.pending_update = None;
            }
        }
    }
    /// What `desired` would change in the live backend set.
    pub fn changes(&self, desired: &ProxyConfig) -> BackendChanges {
        let live = self.0.live.lock().expect("live backends");
        let mut changes = BackendChanges::default();
        let mut declared = HashSet::new();
        for backend in &desired.backends {
            declared.insert(backend.name.as_str());
            let fingerprint = config_fingerprint(backend);
            match live.get(&backend.name) {
                Some(entry) if entry.state == "active" => {
                    if entry.fingerprint.as_deref() == Some(fingerprint.as_str()) {
                        changes.unchanged.push(backend.name.clone());
                    } else {
                        changes.replaced.push(backend.name.clone());
                    }
                }
                _ => changes.added.push(backend.name.clone()),
            }
        }
        changes.removed = live
            .values()
            .filter(|entry| entry.state == "active" && entry.source != BackendSource::Admin)
            .filter(|entry| !declared.contains(entry.name.as_str()))
            .map(|entry| entry.name.clone())
            .collect();
        for list in [
            &mut changes.added,
            &mut changes.removed,
            &mut changes.replaced,
            &mut changes.unchanged,
        ] {
            list.sort();
        }
        changes
    }
    /// Wait for exclusive access to backend membership changes.
    ///
    /// Hold the guard across the ownership check and the mutation it permits.
    pub async fn lock_mutations(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.0.mutations.lock().await
    }
    /// Replace the set of backend names the watched file owns.
    pub fn set_file_names(&self, names: impl IntoIterator<Item = String>) {
        *self.0.file_names.lock().expect("file names") = names.into_iter().collect();
    }
    /// Reject a management change to a backend the watched config file owns.
    ///
    /// Without an active watcher the file is not reapplied, so management may
    /// change any plain backend.
    pub fn check_management_owner(&self, name: &str) -> anyhow::Result<()> {
        if self.status().watcher_active
            && self.0.file_names.lock().expect("file names").contains(name)
        {
            anyhow::bail!(
                "Backend '{name}' is declared in the watched config file; change it there"
            );
        }
        Ok(())
    }
    pub fn fingerprints(&self) -> HashMap<String, String> {
        backends(&self.0.startup)
            .into_iter()
            .map(|(name, backend)| {
                (
                    name.to_string(),
                    serde_json::to_string(backend).expect("backend fingerprint"),
                )
            })
            .collect()
    }
    /// Why changing or removing the startup backend `name` requires a restart.
    ///
    /// `desired` is the backend's new definition, `None` when it is removed.
    fn change_reasons(&self, name: &str, desired: Option<&Value>) -> Vec<RestartReason> {
        // A plain backend can still be the target of startup routing/composites.
        let referenced = backends(&self.0.startup).values().any(|backend| {
            ["mirror_of", "failover_for", "canary_of"]
                .iter()
                .any(|field| backend[*field].as_str() == Some(name))
        });
        let prefix = format!(
            "{}{}",
            name,
            self.0.startup["proxy"]["separator"]
                .as_str()
                .expect("separator")
        );
        let composite_target = self.0.startup["composite_tools"]
            .as_array()
            .expect("composites")
            .iter()
            .any(|composite| {
                composite["tools"]
                    .as_array()
                    .expect("targets")
                    .iter()
                    .any(|tool| tool.as_str().is_some_and(|tool| tool.starts_with(&prefix)))
            });
        let mut reasons = Vec::new();
        if referenced || composite_target {
            reasons.push(RestartReason::new(
                "referenced_backend_changed",
                format!("backends.{name}"),
            ));
        }
        if let Some(backend) = backends(&self.0.startup).get(name) {
            let old = policy_projection((*backend).clone());
            if old != self.0.plain_policy {
                let new = desired.map(|backend| policy_projection(backend.clone()));
                let paths = match &new {
                    // Only policy fields count; a connection edit of a
                    // policy-bearing backend still names the backend.
                    Some(new) if new != &old => field_paths(name, Some(&old), Some(new)),
                    _ => vec![format!("backends.{name}")],
                };
                reasons.extend(
                    paths
                        .into_iter()
                        .map(|path| RestartReason::new("policy_backend_changed", path)),
                );
            }
        }
        reasons
    }
    fn backend_reasons(&self, name: &str) -> Vec<RestartReason> {
        let current = backends(&self.0.startup).get(name).map(|b| (*b).clone());
        // Any change to a protected backend counts; pass its own definition
        // so only the protection itself is reported.
        self.change_reasons(name, current.as_ref())
    }
    /// Protected backends must retain their startup services, handles and fleet state.
    pub fn check_backend_change(&self, name: &str) -> anyhow::Result<()> {
        let reasons = self.backend_reasons(name);
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(RestartRequired(reasons).into())
        }
    }
    /// Every reason `desired` requires a restart, sorted; empty when it can
    /// be applied live.
    pub fn reasons(&self, desired: &ProxyConfig) -> Vec<RestartReason> {
        let desired = serde_json::to_value(desired).expect("serializable config");
        let mut reasons = BTreeSet::new();
        for section in keys(Some(&self.0.startup), Some(&desired)) {
            if section == "backends" {
                continue;
            }
            let (old, new) = (self.0.startup.get(section), desired.get(section));
            if old == new {
                continue;
            }
            match (old, new) {
                (Some(Value::Object(_)), Some(Value::Object(_))) => {
                    for field in keys(old, new) {
                        if old.and_then(|o| o.get(field)) != new.and_then(|n| n.get(field)) {
                            reasons.insert(RestartReason::new(
                                "global_changed",
                                format!("{section}.{field}"),
                            ));
                        }
                    }
                }
                _ => {
                    reasons.insert(RestartReason::new("global_changed", section));
                }
            }
        }
        let old = backends(&self.0.startup);
        let new = backends(&desired);
        for (name, backend) in &old {
            let replacement = new.get(name).copied();
            if replacement != Some(*backend) {
                reasons.extend(self.change_reasons(name, replacement));
            }
        }
        for (name, backend) in &new {
            if old.get(name).copied() != Some(*backend) {
                if !old.contains_key(name) {
                    reasons.extend(self.change_reasons(name, Some(backend)));
                }
                let projection = policy_projection((*backend).clone());
                let protected = old.get(name).is_some_and(|startup| {
                    policy_projection((*startup).clone()) != self.0.plain_policy
                });
                if projection != self.0.plain_policy && !protected {
                    reasons.extend(
                        field_paths(name, Some(&self.0.plain_policy), Some(&projection))
                            .into_iter()
                            .map(|path| RestartReason::new("backend_policy_added", path)),
                    );
                }
            }
        }
        reasons.into_iter().collect()
    }
    pub fn check(&self, desired: &ProxyConfig) -> anyhow::Result<()> {
        let reasons = self.reasons(desired);
        if reasons.is_empty() {
            Ok(())
        } else {
            Err(RestartRequired(reasons).into())
        }
    }
}

fn transport_name(backend: &BackendConfig) -> String {
    serde_json::to_value(&backend.transport)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    fn config() -> ProxyConfig {
        ProxyConfig::parse("[proxy]\nname='admission'\n[proxy.listen]\n[[backends]]\nname='api'\ntransport='http'\nurl='http://localhost:9000'").unwrap()
    }
    fn typed(value: Value) -> ProxyConfig {
        serde_json::from_value(value).unwrap()
    }

    #[test]
    fn active_watcher_owns_the_names_its_file_declares() {
        let policy = ReloadPolicy::new(&config());
        // Without a watcher the file is never reapplied, so nothing is owned.
        assert!(policy.check_management_owner("api").is_ok());
        policy.started();
        assert!(policy.check_management_owner("api").is_err());
        assert!(policy.check_management_owner("managed").is_ok());
        policy.set_file_names(["managed".to_string()]);
        assert!(policy.check_management_owner("api").is_ok());
        assert!(policy.check_management_owner("managed").is_err());
        policy.stopped();
        assert!(policy.check_management_owner("managed").is_ok());
    }

    #[test]
    fn status_reports_desired_and_applied_revisions() {
        let policy = ReloadPolicy::new(&config());
        let status = serde_json::to_value(policy.status()).unwrap();
        assert_eq!(status["desired_revision"], 0);
        assert_eq!(status["applied_revision"], 0);
        assert_eq!(status["failed_backends"], json!([]));
        policy.record_revisions(3, 2, vec!["api".into()]);
        let status = serde_json::to_value(policy.status()).unwrap();
        assert_eq!(status["desired_revision"], 3);
        assert_eq!(status["applied_revision"], 2);
        assert_eq!(status["failed_backends"], json!(["api"]));
    }

    #[test]
    fn every_backend_policy_field_requires_restart_for_edits_and_new_backends() {
        let base = serde_json::to_value(config()).unwrap();
        let mutations = json!({
            "timeout":{"seconds":1}, "circuit_breaker":{"minimum_calls":1},
            "rate_limit":{"requests":1}, "concurrency":{"max_concurrent":1},
            "retry":{"max_retries":1}, "outlier_detection":{"consecutive_errors":1},
            "hedging":{"delay_ms":1}, "mirror_of":"api", "mirror_percent":80,
            "cache":{"tool_ttl_seconds":1}, "forward_auth":true,
            "aliases":[{"from":"ping","to":"pong"}], "default_args":{"x":1},
            "inject_args":[{"tool":"ping","args":{"x":1}}],
            "param_overrides":[{"tool":"ping","hide":["x"]}],
            "locked_args":[{"args":{"x":1}}], "cache_scope":"principal",
            "default_effect":"read", "tool_effects":[{"tools":["ping"],"effect":"read"}],
            "expose_tools":["ping"], "hide_tools":["ping"],
            "expose_resources":["fixture://x"], "hide_resources":["fixture://x"],
            "expose_prompts":["prompt"], "hide_prompts":["prompt"],
            "hide_destructive":true, "read_only_only":true,
            "failover_for":"api", "priority":1, "canary_of":"api", "weight":20
        });
        let expected: std::collections::BTreeSet<_> = base["backends"][0]
            .as_object()
            .unwrap()
            .keys()
            .filter(|name| !CONNECTION_FIELDS.contains(&name.as_str()))
            .cloned()
            .collect();
        assert_eq!(
            expected,
            mutations.as_object().unwrap().keys().cloned().collect()
        );
        for (field, value) in mutations.as_object().unwrap() {
            let plain = config();
            let policy = ReloadPolicy::new(&plain);
            let mut desired = base.clone();
            desired["backends"][0][field] = value.clone();
            let protected = typed(desired.clone());
            assert!(policy.check(&protected).is_err(), "edit {field}");
            let mut added = base.clone();
            desired["backends"][0]["name"] = json!("new");
            added["backends"]
                .as_array_mut()
                .unwrap()
                .push(desired["backends"][0].clone());
            assert!(policy.check(&typed(added)).is_err(), "new backend {field}");
            let startup = ReloadPolicy::new(&protected);
            assert!(startup.check(&protected).is_ok(), "unchanged {field}");
            assert!(startup.check_backend_change("api").is_err());
            let mut changed = serde_json::to_value(&protected).unwrap();
            changed["backends"][0]["url"] = json!("http://localhost:9001");
            assert!(startup.check(&typed(changed)).is_err(), "reconnect {field}");
            let mut removed = serde_json::to_value(&protected).unwrap();
            removed["backends"] = json!([]);
            assert!(startup.check(&typed(removed)).is_err(), "remove {field}");
        }
    }

    #[test]
    fn every_global_section_is_frozen_and_errors_do_not_echo_values() {
        let plain = config();
        let base = serde_json::to_value(&plain).unwrap();
        let policy = ReloadPolicy::new(&plain);
        for section in base
            .as_object()
            .unwrap()
            .keys()
            .filter(|key| key.as_str() != "backends")
        {
            let mut value = base.clone();
            match section.as_str() {
                "proxy" => value[section]["name"] = json!("sentinel-secret"),
                "auth" => value[section] = json!({"type":"bearer","tokens":["sentinel-secret"]}),
                "performance" => value[section]["coalesce_requests"] = json!(true),
                "security" => value[section]["admin_token"] = json!("sentinel-secret"),
                "cache" => value[section]["prefix"] = json!("sentinel-secret"),
                "observability" => value[section]["audit"] = json!(true),
                "composite_tools" => {
                    value[section] =
                        json!([{"name":"bundle","description":"","tools":["api/ping"]}])
                }
                other => panic!("new section {other} needs an admission test"),
            }
            let error = policy.check(&typed(value)).unwrap_err();
            assert!(error.to_string().contains("Restart required"));
            assert!(!format!("{error:#} {error:?}").contains("sentinel-secret"));
        }
    }

    #[test]
    fn connection_only_edits_and_plain_membership_changes_remain_live() {
        let plain = config();
        let policy = ReloadPolicy::new(&plain);
        let mut value = serde_json::to_value(&plain).unwrap();
        value["backends"][0]["url"] = json!("https://new.example.test");
        value["backends"][0]["headers"] = json!({"X-Key":"sentinel"});
        assert!(policy.check(&typed(value.clone())).is_ok());
        value["backends"][0]["name"] = json!("new");
        assert!(policy.check(&typed(value)).is_ok());
        let mut reversed = serde_json::to_value(plain).unwrap();
        let mut new = reversed["backends"][0].clone();
        new["name"] = json!("new");
        reversed["backends"].as_array_mut().unwrap().insert(0, new);
        assert!(policy.check(&typed(reversed)).is_ok());
    }

    #[test]
    fn plain_targets_of_routing_or_composites_are_protected() {
        for field in ["mirror_of", "failover_for", "canary_of", "composite_tools"] {
            let mut value = serde_json::to_value(config()).unwrap();
            if field == "composite_tools" {
                value[field] = json!([{"name":"bundle","description":"","tools":["api/ping"]}]);
            } else {
                let mut route = value["backends"][0].clone();
                route["name"] = json!("route");
                route[field] = json!("api");
                value["backends"].as_array_mut().unwrap().push(route);
            }
            let policy = ReloadPolicy::new(&typed(value));
            assert!(policy.check_backend_change("api").is_err(), "{field}");
            assert!(policy.check_backend_change("unrelated").is_ok());
        }
    }

    #[test]
    fn reload_status_never_exposes_the_startup_snapshot() {
        let mut config = config();
        config.security.admin_token = Some("sentinel-secret".into());
        let policy = ReloadPolicy::new(&config);
        policy.started();
        policy.record("restart_required", false, true);
        let status = serde_json::to_string(&policy.status()).unwrap();
        assert!(!status.contains("sentinel"));
        assert!(policy.status().watcher_active);
        assert!(!policy.status().applied);
        policy.stopped();
        assert!(!policy.status().watcher_active);
    }

    fn reasons_of(policy: &ReloadPolicy, value: Value) -> Vec<(String, String)> {
        policy
            .reasons(&typed(value))
            .into_iter()
            .map(|reason| (reason.code.to_string(), reason.path))
            .collect()
    }
    fn pair(code: &str, path: &str) -> (String, String) {
        (code.to_string(), path.to_string())
    }

    #[test]
    fn digests_match_sha256sum_and_are_absent_without_a_file() {
        assert_eq!(
            digest(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(ReloadPolicy::new(&config()).status().startup_digest, None);

        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("proxy.toml");
        let text = "[proxy]\nname='digest'\n[proxy.listen]\n[[backends]]\nname='api'\ntransport='http'\nurl='http://localhost:9000'\n";
        std::fs::write(&path, text).unwrap();
        let policy = ReloadPolicy::new(&ProxyConfig::load(&path).unwrap());
        let status = policy.status();
        let expected = Some(digest(text.as_bytes()));
        assert_eq!(status.startup_digest, expected);
        assert_eq!(status.desired_digest, expected);
        assert_eq!(status.applied_digest, expected);
        assert!(status.applied_at.is_some());

        // An admitted revision becomes applied only once nothing failed.
        policy.record_admitted(Some("next".into()));
        policy.record_revisions(1, 0, vec!["api".into()]);
        assert_eq!(policy.status().applied_digest, expected);
        policy.record_revisions(1, 1, Vec::new());
        assert_eq!(policy.status().applied_digest.as_deref(), Some("next"));
    }

    #[test]
    fn restart_reasons_name_paths_never_values() {
        let plain = config();
        let base = serde_json::to_value(&plain).unwrap();
        let policy = ReloadPolicy::new(&plain);

        let mut value = base.clone();
        value["proxy"]["name"] = json!("sentinel-name");
        value["auth"] = json!({"type":"bearer","tokens":["sentinel-token"]});
        assert_eq!(
            reasons_of(&policy, value.clone()),
            vec![
                pair("global_changed", "auth"),
                pair("global_changed", "proxy.name"),
            ]
        );
        let text = serde_json::to_string(&policy.reasons(&typed(value))).unwrap();
        assert!(!text.contains("sentinel"));

        // A new or changed plain backend that sets policy fields.
        let mut value = base.clone();
        let mut new = value["backends"][0].clone();
        new["name"] = json!("new");
        new["cache"] = json!({"tool_ttl_seconds": 1});
        value["backends"].as_array_mut().unwrap().push(new);
        assert_eq!(
            reasons_of(&policy, value),
            vec![pair("backend_policy_added", "backends.new.cache")]
        );

        // A policy-bearing startup backend: edits name the policy field,
        // connection edits and removal name the backend.
        let mut protected = base.clone();
        protected["backends"][0]["retry"] = json!({"max_retries": 1});
        let policy = ReloadPolicy::new(&typed(protected.clone()));
        let mut edited = protected.clone();
        edited["backends"][0]["retry"] = json!({"max_retries": 2});
        assert_eq!(
            reasons_of(&policy, edited),
            vec![pair("policy_backend_changed", "backends.api.retry")]
        );
        let mut moved = protected.clone();
        moved["backends"][0]["url"] = json!("http://sentinel-host:1");
        assert_eq!(
            reasons_of(&policy, moved),
            vec![pair("policy_backend_changed", "backends.api")]
        );
        let mut removed = protected;
        removed["backends"] = json!([]);
        assert_eq!(
            reasons_of(&policy, removed),
            vec![pair("policy_backend_changed", "backends.api")]
        );

        // A plain backend that startup routing targets.
        let mut routed = base;
        let mut route = routed["backends"][0].clone();
        route["name"] = json!("route");
        route["failover_for"] = json!("api");
        routed["backends"].as_array_mut().unwrap().push(route);
        let policy = ReloadPolicy::new(&typed(routed.clone()));
        let mut moved = routed;
        moved["backends"][0]["url"] = json!("http://localhost:9001");
        assert_eq!(
            reasons_of(&policy, moved),
            vec![pair("referenced_backend_changed", "backends.api")]
        );
        let error = policy.check_backend_change("api").unwrap_err();
        assert_eq!(
            restart_reasons(&error),
            vec![RestartReason::new(
                "referenced_backend_changed",
                "backends.api"
            )]
        );
        assert!(error.to_string().contains("Restart required"));
    }

    #[test]
    fn changes_compare_with_the_live_backend_set() {
        let plain = config();
        let policy = ReloadPolicy::new(&plain);
        let managed = policy
            .prepare_http_backend("managed", "http://localhost:9100", Some("sentinel"))
            .unwrap();
        policy.backend_active(&managed, BackendSource::Admin);

        let mut value = serde_json::to_value(&plain).unwrap();
        assert_eq!(
            policy.changes(&typed(value.clone())),
            BackendChanges {
                unchanged: vec!["api".into()],
                ..Default::default()
            }
        );
        let mut added = value["backends"][0].clone();
        added["name"] = json!("added");
        value["backends"][0]["url"] = json!("http://localhost:9001");
        value["backends"].as_array_mut().unwrap().push(added);
        assert_eq!(
            policy.changes(&typed(value.clone())),
            BackendChanges {
                added: vec!["added".into()],
                replaced: vec!["api".into()],
                ..Default::default()
            }
        );
        // Admin backends are outside the file; startup and file ones are not.
        value["backends"] = json!([]);
        assert_eq!(
            policy.changes(&typed(value)).removed,
            vec!["api".to_string()]
        );
        policy.backend_removed("api");
        assert_eq!(policy.changes(&plain).added, vec!["api".to_string()]);
    }

    #[test]
    fn live_backends_track_source_failures_and_never_expose_connections() {
        let mut plain = config();
        plain.backends[0].bearer_token = Some("sentinel-token".into());
        plain.backends[0]
            .headers
            .insert("X-Key".into(), "sentinel-header".into());
        let policy = ReloadPolicy::new(&plain);
        let file: BackendConfig = serde_json::from_value(json!({
            "name": "file", "transport": "http", "url": "http://sentinel-url:1"
        }))
        .unwrap();
        let update = PendingUpdate {
            error: FailureClass::Initialize,
            attempts: 2,
            next_retry_at: Utc::now(),
        };

        // A new backend that never applied is missing; a failed replacement
        // keeps the previous backend active.
        policy.backend_failed(&file, update.clone());
        policy.backend_failed(&plain.backends[0], update);
        let view = serde_json::to_value(policy.effective()).unwrap();
        let backends = view["backends"].as_array().unwrap();
        assert_eq!(backends[0]["name"], "api");
        assert_eq!(backends[0]["source"], "startup");
        assert_eq!(backends[0]["state"], "active");
        assert_eq!(backends[0]["restart_to_change"], false);
        assert_eq!(backends[0]["pending_update"]["error"], "initialize");
        assert_eq!(backends[0]["pending_update"]["attempts"], 2);
        assert_eq!(backends[1]["name"], "file");
        assert_eq!(backends[1]["state"], "missing");
        assert_eq!(view["policy"]["proxy"]["name"], "admission");
        assert!(!view.to_string().contains("sentinel"));

        policy.backend_active(&file, BackendSource::File);
        let file_view = &policy.live_backends()[1];
        assert_eq!(file_view.source, BackendSource::File);
        assert!(file_view.pending_update.is_none());

        // Dropping a never-applied backend from the file drops its entry.
        let other: BackendConfig = serde_json::from_value(json!({
            "name": "other", "transport": "http", "url": "http://localhost:1"
        }))
        .unwrap();
        policy.backend_failed(
            &other,
            PendingUpdate {
                error: FailureClass::Spawn,
                attempts: 1,
                next_retry_at: Utc::now(),
            },
        );
        policy.retain_desired(&HashMap::from([("api".to_string(), String::new())]));
        let names: Vec<_> = policy.live_backends().into_iter().map(|b| b.name).collect();
        assert_eq!(names, ["api", "file"]);
        // The file still declares api, so its pending update stays.
        assert!(policy.live_backends()[0].pending_update.is_some());
    }
}
