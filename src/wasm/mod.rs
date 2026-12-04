//! Sandboxed WebAssembly and JavaScript backends (`transport = "wasm"`).
//!
//! A wasm backend serves every guest in a directory:
//!
//! - `*.wasm` components built against `wit/wasm/guest.wit`
//!   (`mcp:guest@0.1.0`), exporting any subset of `tools`, `prompts` and
//!   `resources`.
//! - `*.js` scripts, run by a prebuilt JavaScript runtime component when the
//!   backend names one (`js_runtime`). A script needs no build step.
//! - `<guest>.toml` beside a guest: its [`Policy`]. A guest with no policy
//!   gets no network, files or host environment.
//!
//! [`WasmServer::reload`] builds the whole new catalog first and swaps it in
//! with `replace_all`, so a failed reload changes nothing and a good one sends
//! one `list_changed` per kind, which the proxy uses to refresh its view of
//! the backend.
//!
//! Every call gets its own `Store` and instance, so calls run in parallel and
//! no state leaks between them. Epoch interruption makes a CPU-bound guest
//! yield every tick and traps it once it uses its CPU budget; a memory limit
//! applies per call.

use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result};
use base64::Engine as _;
use percent_encoding::percent_decode_str;
use serde_json::{Value, json};
use tower_mcp::extract::{Context, RawArgs, State};
use tower_mcp::protocol::{
    GetPromptResult, LogLevel, LoggingMessageParams, ReadResourceResult, ToolAnnotations,
};
use tower_mcp::{
    CallToolResult, DynamicPromptRegistry, DynamicResourceRegistry,
    DynamicResourceTemplateRegistry, DynamicToolRegistry, JsonRpcError, McpRouter, Prompt,
    PromptBuilder, RegistryChange, RequestContext, Resource, ResourceBuilder, ResourceTemplate,
    ResourceTemplateBuilder, Tool, ToolBuilder, check_schema,
};
use wasmtime::component::{Component, HasSelf, Instance, InstancePre, Linker, ResourceTable};
use wasmtime::{Config, Engine, Store, StoreLimits, StoreLimitsBuilder, UpdateDeadline};
use wasmtime_wasi::{FsPerms, WasiCtx, WasiCtxView, WasiView};
use wasmtime_wasi_http::{WasiHttpCtx, WasiHttpCtxView, WasiHttpView};

wasmtime::component::bindgen!({
    path: "wit/wasm",
    world: "host",
    imports: { default: async },
    exports: { default: async },
});

use exports::mcp::guest::{prompts as wit_prompts, resources as wit_resources, tools as wit_tools};
use mcp::guest::context;
use mcp::guest::errors::Error as GuestError;
use mcp::guest::types as wit;

mod backend;
mod egress;
mod policy;

pub(crate) use backend::connect;

use policy::HttpHooks;
pub use policy::Policy;

/// How often the epoch ticks.
const TICK: Duration = Duration::from_millis(1);

/// Limits applied to every call.
#[derive(Clone, Debug)]
pub struct Limits {
    pub memory_bytes: usize,
    /// CPU budget in ticks, after which the call traps. Time a guest spends
    /// suspended in `sleep` does not count.
    pub cpu_ticks: u64,
    /// Yield to the runtime every tick. Off makes a CPU-bound guest hold its
    /// worker thread until it finishes or traps.
    pub yield_each_tick: bool,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            memory_bytes: 64 << 20,
            cpu_ticks: 5_000,
            yield_each_tick: true,
        }
    }
}

/// Per-call store data.
pub(crate) struct CallState {
    pub(crate) ctx: Option<RequestContext>,
    pub(crate) wasi: WasiCtx,
    pub(crate) table: ResourceTable,
    http: WasiHttpCtx,
    hooks: HttpHooks,
    limits: StoreLimits,
    /// The script a JS runtime guest runs.
    script: Option<Arc<str>>,
    /// Why the script failed to load, as the runtime reported it.
    load_error: Option<String>,
}

impl WasiHttpView for CallState {
    fn http(&mut self) -> WasiHttpCtxView<'_> {
        WasiHttpCtxView {
            ctx: &mut self.http,
            table: &mut self.table,
            hooks: &mut self.hooks,
        }
    }
}

impl WasiView for CallState {
    fn ctx(&mut self) -> WasiCtxView<'_> {
        WasiCtxView {
            ctx: &mut self.wasi,
            table: &mut self.table,
        }
    }
}

impl wit::Host for CallState {}
impl mcp::guest::errors::Host for CallState {}

impl mcp::guest::script::Host for CallState {
    async fn source(&mut self) -> String {
        self.script.as_deref().unwrap_or_default().to_string()
    }

    async fn env(&mut self) -> Vec<(String, String)> {
        self.hooks.policy.env.clone()
    }

    async fn load_error(&mut self, message: String) {
        self.load_error = Some(message);
    }
}

impl context::Host for CallState {
    async fn progress(&mut self, done: f64, total: Option<f64>, message: Option<String>) {
        if let Some(ctx) = &self.ctx {
            ctx.report_progress(done, total, message.as_deref()).await;
        }
    }

    async fn log(&mut self, level: wit::LogLevel, message: String) {
        if let Some(ctx) = &self.ctx {
            ctx.send_log(LoggingMessageParams::new(
                log_level(level),
                Value::String(message),
            ));
        }
    }

    async fn cancelled(&mut self) -> bool {
        self.ctx.as_ref().is_some_and(|ctx| ctx.is_cancelled())
    }

    async fn sleep(&mut self, ms: u64) {
        tokio::time::sleep(Duration::from_millis(ms)).await;
    }
}

fn log_level(level: wit::LogLevel) -> LogLevel {
    match level {
        wit::LogLevel::Debug => LogLevel::Debug,
        wit::LogLevel::Info => LogLevel::Info,
        wit::LogLevel::Notice => LogLevel::Notice,
        wit::LogLevel::Warning => LogLevel::Warning,
        wit::LogLevel::Error => LogLevel::Error,
        wit::LogLevel::Critical => LogLevel::Critical,
        wit::LogLevel::Alert => LogLevel::Alert,
        wit::LogLevel::Emergency => LogLevel::Emergency,
    }
}

/// The engine shared by every guest: epoch interruption on, compiled code
/// cached on disk, and a thread ticking the epoch.
pub fn engine() -> Result<Engine> {
    let mut config = Config::new();
    config.epoch_interruption(true);
    match wasmtime::Cache::from_file(None) {
        Ok(cache) => {
            config.cache(Some(cache));
        }
        Err(error) => {
            tracing::warn!(error = %error, "wasm compile cache unavailable; compiling without it")
        }
    }
    let engine = Engine::new(&config)?;
    let ticker = engine.weak();
    std::thread::spawn(move || {
        while let Some(engine) = ticker.upgrade() {
            engine.increment_epoch();
            drop(engine);
            std::thread::sleep(TICK);
        }
    });
    Ok(engine)
}

/// A store for one call: a WASI context with only the policy's grants, the
/// memory limit, and the epoch callback that yields each tick and enforces
/// the CPU budget.
pub(crate) fn new_store(
    engine: &Engine,
    guest: &Arc<str>,
    policy: &Arc<Policy>,
    ctx: Option<RequestContext>,
) -> wasmtime::Result<Store<CallState>> {
    let limits = &policy.limits;
    let mut wasi = WasiCtx::builder();
    for (key, value) in &policy.env {
        wasi.env(key, value);
    }
    for (host, guest_path) in &policy.dirs {
        wasi.preopened_dir(host, guest_path, FsPerms::ReadOnly)?;
    }
    let state = CallState {
        ctx: ctx.clone(),
        wasi: wasi.build(),
        table: ResourceTable::new(),
        http: WasiHttpCtx::new(),
        hooks: HttpHooks {
            guest: guest.clone(),
            policy: policy.clone(),
            ctx,
        },
        limits: StoreLimitsBuilder::new()
            .memory_size(limits.memory_bytes)
            .build(),
        script: None,
        load_error: None,
    };
    let mut store = Store::new(engine, state);
    store.limiter(|state| &mut state.limits);
    store.set_epoch_deadline(1);
    let budget = limits.cpu_ticks;
    let yield_each_tick = limits.yield_each_tick;
    let mut used = 0u64;
    store.epoch_deadline_callback(move |_| {
        used += 1;
        if used >= budget {
            wasmtime::bail!("CPU budget of {budget} ticks used");
        }
        Ok(if yield_each_tick {
            UpdateDeadline::Yield(1)
        } else {
            UpdateDeadline::Continue(1)
        })
    });
    Ok(store)
}

/// A compiled guest, linked and ready to instantiate per call.
pub struct Guest {
    pub name: String,
    label: Arc<str>,
    engine: Engine,
    pre: InstancePre<CallState>,
    tools: Option<wit_tools::GuestIndices>,
    prompts: Option<wit_prompts::GuestIndices>,
    resources: Option<wit_resources::GuestIndices>,
    pub policy: Arc<Policy>,
    script: Option<Arc<str>>,
}

/// Everything one guest serves, as tower-mcp items with handlers.
#[derive(Default)]
pub struct Catalog {
    pub tools: Vec<Tool>,
    pub prompts: Vec<Prompt>,
    pub resources: Vec<Resource>,
    pub templates: Vec<ResourceTemplate>,
}

impl Guest {
    /// Compile and link a guest component.
    pub fn load(engine: &Engine, path: &Path, policy: Policy) -> Result<Arc<Self>> {
        let component = Component::from_file(engine, path)
            .map_err(anyhow::Error::from)
            .with_context(|| format!("compiling {}", path.display()))?;
        Self::new(engine, stem(path), &component, policy, None)
    }

    /// A guest that runs `script` on the compiled JS runtime. Nothing is
    /// compiled: every script shares the runtime's code.
    pub fn script(
        engine: &Engine,
        path: &Path,
        runtime: &Component,
        policy: Policy,
    ) -> Result<Arc<Self>> {
        let source =
            std::fs::read_to_string(path).with_context(|| format!("reading {}", path.display()))?;
        Self::new(engine, stem(path), runtime, policy, Some(source.into()))
    }

    fn new(
        engine: &Engine,
        name: String,
        component: &Component,
        policy: Policy,
        script: Option<Arc<str>>,
    ) -> Result<Arc<Self>> {
        let mut linker = Linker::new(engine);
        wasmtime_wasi::p2::add_to_linker_async(&mut linker)?;
        wasmtime_wasi_http::p2::add_only_http_to_linker_async(&mut linker)?;
        context::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
        wit::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
        mcp::guest::errors::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
        mcp::guest::script::add_to_linker::<_, HasSelf<_>>(&mut linker, |state| state)?;
        let pre = linker.instantiate_pre(component)?;
        let tools = wit_tools::GuestIndices::new(&pre).ok();
        let prompts = wit_prompts::GuestIndices::new(&pre).ok();
        let resources = wit_resources::GuestIndices::new(&pre).ok();
        anyhow::ensure!(
            tools.is_some() || prompts.is_some() || resources.is_some(),
            "{name} exports none of mcp:guest/tools, prompts, resources @0.1.0"
        );
        Ok(Arc::new(Self {
            label: name.as_str().into(),
            name,
            engine: engine.clone(),
            pre,
            tools,
            prompts,
            resources,
            policy: Arc::new(policy),
            script,
        }))
    }

    async fn instantiate(
        &self,
        ctx: Option<RequestContext>,
    ) -> wasmtime::Result<(Store<CallState>, Instance)> {
        let mut store = new_store(&self.engine, &self.label, &self.policy, ctx)?;
        store.data_mut().script = self.script.clone();
        let instance = self.pre.instantiate_async(&mut store).await?;
        Ok((store, instance))
    }

    /// One instance answers every list call; the definitions are checked
    /// here so a bad one fails the load instead of being served.
    pub async fn catalog(self: &Arc<Self>) -> Result<Catalog> {
        let (mut store, instance) = self.instantiate(None).await?;
        let result = self.list_all(&mut store, &instance).await;
        match (result, store.data_mut().load_error.take()) {
            (Err(_), Some(message)) => Err(anyhow::anyhow!("script failed to load: {message}")),
            (result, _) => result,
        }
    }

    async fn list_all(
        self: &Arc<Self>,
        mut store: &mut Store<CallState>,
        instance: &Instance,
    ) -> Result<Catalog> {
        let mut catalog = Catalog::default();
        if let Some(indices) = &self.tools {
            let tools = indices.load(&mut store, instance)?;
            for def in tools.call_list_tools(&mut store).await? {
                catalog.tools.push(
                    self.tool(def)
                        .with_context(|| format!("guest {}", self.name))?,
                );
            }
        }
        if let Some(indices) = &self.prompts {
            let prompts = indices.load(&mut store, instance)?;
            for def in prompts.call_list_prompts(&mut store).await? {
                catalog.prompts.push(self.prompt(def));
            }
        }
        if let Some(indices) = &self.resources {
            let resources = indices.load(&mut store, instance)?;
            for def in resources.call_list_resources(&mut store).await? {
                catalog.resources.push(self.resource(def));
            }
            for def in resources.call_list_resource_templates(&mut store).await? {
                catalog.templates.push(
                    self.template(def)
                        .with_context(|| format!("guest {}", self.name))?,
                );
            }
        }
        Ok(catalog)
    }

    fn tool(self: &Arc<Self>, def: wit::Tool) -> Result<Tool> {
        let schema: Value = serde_json::from_str(&def.input_schema)
            .with_context(|| format!("tool {}: input schema is not JSON", def.name))?;
        check_schema(&schema)
            .map_err(|e| anyhow::anyhow!("tool {}: input schema: {e}", def.name))?;
        let mut builder = ToolBuilder::try_new(&def.name)?.input_schema(schema);
        if let Some(title) = def.title {
            builder = builder.title(title);
        }
        if let Some(description) = def.description {
            builder = builder.description(description);
        }
        if let Some(output) = def.output_schema {
            let output: Value = serde_json::from_str(&output)
                .with_context(|| format!("tool {}: output schema is not JSON", def.name))?;
            check_schema(&output)
                .map_err(|e| anyhow::anyhow!("tool {}: output schema: {e}", def.name))?;
            builder = builder.output_schema(output);
        }
        if let Some(a) = def.annotations {
            builder = builder.annotations(ToolAnnotations {
                // Unset hints take the MCP defaults.
                read_only_hint: a.read_only,
                destructive_hint: a.destructive,
                idempotent_hint: a.idempotent,
                open_world_hint: a.open_world,
                ..ToolAnnotations::default()
            });
        }
        let name = def.name;
        Ok(builder
            .extractor_handler(
                self.clone(),
                move |State(guest): State<Arc<Guest>>, ctx: Context, RawArgs(args): RawArgs| {
                    let name = name.clone();
                    async move {
                        let ctx = ctx.into_inner();
                        Ok(
                            cancellable(&ctx.clone(), guest.call_tool(&name, &args, ctx))
                                .await
                                .unwrap_or_else(|| CallToolResult::error("cancelled")),
                        )
                    }
                },
            )
            .build())
    }

    async fn call_tool(&self, name: &str, args: &Value, ctx: RequestContext) -> CallToolResult {
        let outcome = async {
            let (mut store, instance) = self.instantiate(Some(ctx)).await?;
            let tools = self
                .tools
                .as_ref()
                .expect("listed by a tools guest")
                .load(&mut store, &instance)?;
            tools
                .call_call_tool(&mut store, name, &args.to_string())
                .await
        }
        .await;
        match outcome {
            Ok(Ok(result)) => tool_result(result),
            Ok(Err(message)) => CallToolResult::error(message),
            Err(trap) => CallToolResult::error(format!("guest trapped: {}", trap.root_cause())),
        }
    }

    fn prompt(self: &Arc<Self>, def: wit::Prompt) -> Prompt {
        let mut builder = PromptBuilder::new(&def.name);
        if let Some(title) = def.title {
            builder = builder.title(title);
        }
        if let Some(description) = def.description {
            builder = builder.description(description);
        }
        for arg in def.arguments {
            let description = arg.description.unwrap_or_default();
            builder = if arg.required {
                builder.required_arg(arg.name, description)
            } else {
                builder.optional_arg(arg.name, description)
            };
        }
        let guest = self.clone();
        let name = def.name;
        builder
            .handler_with_context(move |ctx: RequestContext, args: HashMap<String, String>| {
                let guest = guest.clone();
                let name = name.clone();
                async move {
                    cancellable(&ctx.clone(), guest.get_prompt(&name, args, ctx))
                        .await
                        .unwrap_or_else(|| Err(tower_mcp::Error::internal("cancelled")))
                }
            })
            .build()
    }

    async fn get_prompt(
        &self,
        name: &str,
        args: HashMap<String, String>,
        ctx: RequestContext,
    ) -> tower_mcp::Result<GetPromptResult> {
        let args: BTreeMap<_, _> = args.into_iter().collect();
        let args: Vec<(String, String)> = args.into_iter().collect();
        let outcome = async {
            let (mut store, instance) = self.instantiate(Some(ctx)).await?;
            let prompts = self
                .prompts
                .as_ref()
                .expect("listed by a prompts guest")
                .load(&mut store, &instance)?;
            prompts.call_get_prompt(&mut store, name, &args).await
        }
        .await;
        match outcome {
            Ok(Ok(result)) => {
                let messages: Vec<Value> = result
                    .messages
                    .into_iter()
                    .map(|m| {
                        let role = match m.role {
                            wit::Role::User => "user",
                            wit::Role::Assistant => "assistant",
                        };
                        json!({"role": role, "content": content_json(m.content)})
                    })
                    .collect();
                serde_json::from_value(
                    json!({"description": result.description, "messages": messages}),
                )
                .map_err(|e| {
                    tower_mcp::Error::internal(format!("guest returned an invalid prompt: {e}"))
                })
            }
            Ok(Err(error)) => Err(guest_error(error, None)),
            Err(trap) => Err(trapped(trap)),
        }
    }

    fn resource(self: &Arc<Self>, def: wit::Resource) -> Resource {
        let mut builder = ResourceBuilder::new(&def.uri).name(&def.name);
        if let Some(title) = def.title {
            builder = builder.title(title);
        }
        if let Some(description) = def.description {
            builder = builder.description(description);
        }
        if let Some(mime) = def.mime_type {
            builder = builder.mime_type(mime);
        }
        let guest = self.clone();
        let uri = def.uri;
        builder
            .handler_with_context(move |ctx: RequestContext| {
                let guest = guest.clone();
                let uri = uri.clone();
                async move {
                    cancellable(
                        &ctx.clone(),
                        guest.read_resource(uri, None, Vec::new(), ctx),
                    )
                    .await
                    .unwrap_or_else(|| Err(tower_mcp::Error::internal("cancelled")))
                }
            })
            .build()
    }

    fn template(self: &Arc<Self>, def: wit::ResourceTemplate) -> Result<ResourceTemplate> {
        let mut builder = ResourceTemplateBuilder::new(&def.uri_template).name(&def.name);
        if let Some(title) = def.title {
            builder = builder.title(title);
        }
        if let Some(description) = def.description {
            builder = builder.description(description);
        }
        if let Some(mime) = def.mime_type {
            builder = builder.mime_type(mime);
        }
        let guest = self.clone();
        let template = def.uri_template;
        Ok(builder.try_handler_with_context(
            move |ctx: RequestContext, uri: String, vars: HashMap<String, String>| {
                let guest = guest.clone();
                let template = template.clone();
                async move {
                    let vars = decode_variables(&template, vars);
                    cancellable(
                        &ctx.clone(),
                        guest.read_resource(uri, Some(template), vars.into_iter().collect(), ctx),
                    )
                    .await
                    .unwrap_or_else(|| Err(tower_mcp::Error::internal("cancelled")))
                }
            },
        )?)
    }

    async fn read_resource(
        &self,
        uri: String,
        template: Option<String>,
        vars: Vec<(String, String)>,
        ctx: RequestContext,
    ) -> tower_mcp::Result<ReadResourceResult> {
        let outcome = async {
            let (mut store, instance) = self.instantiate(Some(ctx)).await?;
            let resources = self
                .resources
                .as_ref()
                .expect("listed by a resources guest")
                .load(&mut store, &instance)?;
            resources
                .call_read_resource(&mut store, &uri, template.as_deref(), &vars)
                .await
        }
        .await;
        match outcome {
            Ok(Ok(contents)) => {
                let contents: Vec<Value> = contents.into_iter().map(contents_json).collect();
                serde_json::from_value(json!({"contents": contents})).map_err(|e| {
                    tower_mcp::Error::internal(format!("guest returned invalid contents: {e}"))
                })
            }
            Ok(Err(error)) => Err(guest_error(error, Some(&uri))),
            Err(trap) => Err(trapped(trap)),
        }
    }
}

/// The JSON-RPC error for a guest's typed error, matching what tower-mcp's
/// router answers for the same failure on a native handler. `uri` is set
/// for a resource read.
fn guest_error(error: GuestError, uri: Option<&str>) -> tower_mcp::Error {
    let rpc = match (error, uri) {
        (GuestError::NotFound(message), Some(uri)) => {
            let mut rpc = JsonRpcError::resource_not_found(uri);
            if let Some(data) = rpc.data.as_mut() {
                data["detail"] = json!(message);
            }
            rpc
        }
        (GuestError::NotFound(message), None) | (GuestError::InvalidParams(message), _) => {
            JsonRpcError::invalid_params(message)
        }
        (GuestError::Internal(message), _) => JsonRpcError::internal_error(message),
    };
    tower_mcp::Error::JsonRpc(rpc)
}

/// The variables `template` captured, percent-decoded. tower-mcp decodes the
/// ones in a query and hands over the ones in a path as they were sent.
fn decode_variables(template: &str, vars: HashMap<String, String>) -> BTreeMap<String, String> {
    let in_query = |name: &str| {
        template
            .split('{')
            .filter_map(|part| part.strip_prefix(['?', '&'])?.split('}').next())
            .any(|names| names.split(',').any(|n| n == name))
    };
    vars.into_iter()
        .map(|(name, value)| {
            let decoded = if in_query(&name) {
                None
            } else {
                // A value that does not decode to UTF-8 stays as it was sent.
                percent_decode_str(&value)
                    .decode_utf8()
                    .ok()
                    .map(|v| v.into_owned())
            };
            (name, decoded.unwrap_or(value))
        })
        .collect()
}

fn trapped(trap: wasmtime::Error) -> tower_mcp::Error {
    tower_mcp::Error::internal(format!("guest trapped: {}", trap.root_cause()))
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned()
}

/// Run `call` unless the request is cancelled first. Dropping a call's
/// future unwinds the guest and drops its store.
async fn cancellable<T>(ctx: &RequestContext, call: impl Future<Output = T>) -> Option<T> {
    tokio::select! {
        result = call => Some(result),
        () = ctx.cancelled() => None,
    }
}

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn contents_json(c: wit::Contents) -> Value {
    let mut value = json!({"uri": c.uri});
    if let Some(mime) = c.mime_type {
        value["mimeType"] = json!(mime);
    }
    match c.body {
        wit::Body::Text(text) => value["text"] = json!(text),
        wit::Body::Blob(bytes) => value["blob"] = json!(b64(&bytes)),
    }
    value
}

fn content_json(content: wit::Content) -> Value {
    match content {
        wit::Content::Text(text) => json!({"type": "text", "text": text}),
        wit::Content::Image(b) => {
            json!({"type": "image", "data": b64(&b.data), "mimeType": b.mime_type})
        }
        wit::Content::Audio(b) => {
            json!({"type": "audio", "data": b64(&b.data), "mimeType": b.mime_type})
        }
        wit::Content::Link(l) => {
            let mut value = json!({"type": "resource_link", "uri": l.uri, "name": l.name});
            if let Some(d) = l.description {
                value["description"] = json!(d);
            }
            if let Some(m) = l.mime_type {
                value["mimeType"] = json!(m);
            }
            value
        }
        wit::Content::Embedded(c) => json!({"type": "resource", "resource": contents_json(c)}),
    }
}

fn tool_result(result: wit::ToolResult) -> CallToolResult {
    let content: Vec<Value> = result.content.into_iter().map(content_json).collect();
    let content = match serde_json::from_value(Value::Array(content)) {
        Ok(content) => content,
        Err(e) => return CallToolResult::error(format!("guest returned invalid content: {e}")),
    };
    let structured = match result
        .structured
        .map(|s| serde_json::from_str::<Value>(&s))
        .transpose()
    {
        Ok(structured) => structured,
        Err(e) => {
            return CallToolResult::error(format!(
                "guest returned invalid structured content: {e}"
            ));
        }
    };
    let mut converted = CallToolResult::text("");
    converted.content = content;
    converted.is_error = result.is_error;
    converted.structured_content = structured;
    converted
}

/// The registries a [`WasmServer`] fills.
struct Registries {
    tools: DynamicToolRegistry,
    prompts: DynamicPromptRegistry,
    resources: DynamicResourceRegistry,
    templates: DynamicResourceTemplateRegistry,
}

/// What a reload changed, per kind, plus how long it took.
#[derive(Debug)]
pub struct ReloadReport {
    pub guests: Vec<String>,
    /// Each guest's grants, from [`Policy::describe`].
    pub grants: BTreeMap<String, Vec<String>>,
    pub tools: RegistryChange,
    pub prompts: RegistryChange,
    pub resources: RegistryChange,
    pub templates: RegistryChange,
    pub took: Duration,
}

/// Serves every guest in a directory.
#[derive(Clone)]
pub struct WasmServer {
    inner: Arc<Inner>,
}

struct Inner {
    engine: Engine,
    dir: PathBuf,
    limits: Limits,
    /// The prebuilt JS runtime component that runs `*.js` scripts.
    js_runtime: Option<PathBuf>,
    runtime: tokio::sync::OnceCell<Component>,
    registries: Registries,
    /// Serializes reloads.
    reloading: tokio::sync::Mutex<()>,
}

impl WasmServer {
    /// A router with empty dynamic registries, and the server that fills
    /// them. Call [`reload`](Self::reload) to load the directory.
    pub fn new(
        engine: Engine,
        dir: impl Into<PathBuf>,
        limits: Limits,
        js_runtime: Option<PathBuf>,
        router: McpRouter,
    ) -> (McpRouter, Self) {
        let (router, tools) = router.with_dynamic_tools();
        let (router, prompts) = router.with_dynamic_prompts();
        let (router, resources) = router.with_dynamic_resources();
        let (router, templates) = router.with_dynamic_resource_templates();
        let server = Self {
            inner: Arc::new(Inner {
                engine,
                dir: dir.into(),
                limits,
                js_runtime,
                runtime: tokio::sync::OnceCell::new(),
                registries: Registries {
                    tools,
                    prompts,
                    resources,
                    templates,
                },
                reloading: tokio::sync::Mutex::new(()),
            }),
        };
        (router, server)
    }

    /// The JS runtime, compiled on first use and kept for the server's life.
    async fn runtime(&self) -> Result<&Component> {
        self.inner
            .runtime
            .get_or_try_init(|| async {
                let path = self
                    .inner
                    .js_runtime
                    .clone()
                    .context("found a .js script but no JS runtime is configured")?;
                let engine = self.inner.engine.clone();
                tokio::task::spawn_blocking(move || {
                    Component::from_file(&engine, &path)
                        .map_err(anyhow::Error::from)
                        .with_context(|| format!("compiling JS runtime {}", path.display()))
                })
                .await?
            })
            .await
    }

    /// Load every `*.wasm` and `*.js` in the directory and swap the served set. Any
    /// failure (a guest that does not compile or link, a bad schema, the same
    /// name from two guests) returns an error and leaves the served set as
    /// it was.
    pub async fn reload(&self) -> Result<ReloadReport> {
        let _guard = self.inner.reloading.lock().await;
        let started = Instant::now();
        let mut paths: Vec<PathBuf> = std::fs::read_dir(&self.inner.dir)
            .with_context(|| format!("reading {}", self.inner.dir.display()))?
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.extension().is_some_and(|x| x == "wasm" || x == "js"))
            .collect();
        paths.sort();

        let mut all = Catalog::default();
        let mut owners: HashMap<String, String> = HashMap::new();
        let mut problems = Vec::new();
        let mut guests = Vec::new();
        let mut grants = BTreeMap::new();
        for path in &paths {
            let catalog = async {
                let engine = self.inner.engine.clone();
                let limits = self.inner.limits.clone();
                let owned = path.clone();
                let guest = if path.extension().is_some_and(|x| x == "js") {
                    let runtime = self.runtime().await?.clone();
                    tokio::task::spawn_blocking(move || {
                        let policy = Policy::for_guest(&owned, &limits)?;
                        Guest::script(&engine, &owned, &runtime, policy)
                    })
                    .await??
                } else {
                    tokio::task::spawn_blocking(move || {
                        let policy = Policy::for_guest(&owned, &limits)?;
                        Guest::load(&engine, &owned, policy)
                    })
                    .await??
                };
                let catalog = guest.catalog().await?;
                Ok::<_, anyhow::Error>((guest.name.clone(), guest.policy.describe(), catalog))
            }
            .await;
            match catalog {
                Ok((name, granted, catalog)) => {
                    if grants.insert(name.clone(), granted).is_some() {
                        problems.push(format!("two guests are named {name}"));
                    }
                    let keys = catalog
                        .tools
                        .iter()
                        .map(|t| format!("tool {}", t.name))
                        .chain(catalog.prompts.iter().map(|p| format!("prompt {}", p.name)))
                        .chain(
                            catalog
                                .resources
                                .iter()
                                .map(|r| format!("resource {}", r.uri)),
                        )
                        .chain(
                            catalog
                                .templates
                                .iter()
                                .map(|t| format!("template {}", t.uri_template)),
                        );
                    for key in keys {
                        if let Some(other) = owners.insert(key.clone(), name.clone()) {
                            problems.push(format!("{key} is served by both {other} and {name}"));
                        }
                    }
                    all.tools.extend(catalog.tools);
                    all.prompts.extend(catalog.prompts);
                    all.resources.extend(catalog.resources);
                    all.templates.extend(catalog.templates);
                    guests.push(name);
                }
                Err(e) => problems.push(format!("{}: {e:#}", path.display())),
            }
        }
        anyhow::ensure!(
            problems.is_empty(),
            "reload failed, nothing changed:\n- {}",
            problems.join("\n- ")
        );

        let r = &self.inner.registries;
        Ok(ReloadReport {
            guests,
            grants,
            tools: r.tools.replace_all(all.tools),
            prompts: r.prompts.replace_all(all.prompts),
            resources: r.resources.replace_all(all.resources),
            templates: r.templates.replace_all(all.templates),
            took: started.elapsed(),
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn template_variables_are_decoded_once() {
        let decode = |template: &str, name: &str, value: &str| {
            let vars = HashMap::from([(name.to_string(), value.to_string())]);
            decode_variables(template, vars).remove(name).unwrap()
        };
        assert_eq!(
            decode("docs://{+path}", "path", "a%20b/c++.md"),
            "a b/c++.md"
        );
        assert_eq!(decode("kv://{key}", "key", "100%25"), "100%");
        assert_eq!(decode("kv://{key}", "key", "%ff"), "%ff");
        // Already decoded by the router: `%25` was sent as `%2525`.
        assert_eq!(decode("find://x{?q,limit}", "q", "%25"), "%25");
        assert_eq!(decode("find://x?a=1{&q}", "q", "%25"), "%25");
    }
}
