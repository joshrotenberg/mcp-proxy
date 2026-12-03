// The prebuilt JS runtime. It asks the host for a script's source, runs it
// with an `mcp` object in scope, and serves what the script registered.
//
// A script registers items and returns values; the runtime converts them to
// the WIT types:
//
//   mcp.tool("shout", { description, inputSchema, outputSchema, title,
//                       annotations: { readOnly, destructive, idempotent, openWorld } },
//            (args) => value)       // string -> text; other -> JSON text + structured
//   mcp.prompt("haiku", { description, arguments: [{ name, description, required }] },
//              (args) => string | [{ role, text }])
//   mcp.resource("kv://index", { name, description, mimeType }, (uri) => string)
//   mcp.template("kv://{key}", { name, description, mimeType }, (uri, vars) => string)
//
// Handlers may be async and may use the standard `fetch`, which goes out
// through wasi:http and is subject to the guest's policy (http.allow and
// header injection).
//
// Handlers may call mcp.progress(done, total, message), mcp.log(level, message),
// mcp.cancelled(), mcp.sleep(ms), and throw mcp.notFound(msg),
// mcp.invalidParams(msg) or mcp.internal(msg) from prompts and resources.
// Anything else thrown becomes an internal error (or, from a tool, an error
// result) with the error's message; its stack is logged at debug level.
//
// mcp.env holds the environment variables the script's policy grants.
import { progress, log, cancelled, sleep } from "mcp:guest/context@0.1.0";
import { source, env, loadError } from "mcp:guest/script@0.1.0";

let loaded;

function load() {
  if (loaded) return loaded;
  const reg = { tools: new Map(), prompts: new Map(), resources: new Map(), templates: new Map() };
  const mcp = {
    env: Object.fromEntries(env()),
    tool: (name, spec, handler) => reg.tools.set(name, { spec: spec ?? {}, handler }),
    prompt: (name, spec, handler) => reg.prompts.set(name, { spec: spec ?? {}, handler }),
    resource: (uri, spec, handler) => reg.resources.set(uri, { spec: spec ?? {}, handler }),
    template: (uriTemplate, spec, handler) => reg.templates.set(uriTemplate, { spec: spec ?? {}, handler }),
    progress: (done, total, message) => progress(done, total, message),
    log: (level, message) => log(level, String(message)),
    cancelled: () => cancelled(),
    sleep: (ms) => sleep(BigInt(ms)),
    notFound: (message) => ({ tag: "not-found", val: String(message) }),
    invalidParams: (message) => ({ tag: "invalid-params", val: String(message) }),
    internal: (message) => ({ tag: "internal", val: String(message) }),
  };
  try {
    new Function("mcp", source())(mcp);
  } catch (e) {
    loadError(describe(e));
    throw e;
  }
  loaded = reg;
  return reg;
}

function describe(e) {
  if (e instanceof Error) return e.stack ? `${e}\n${e.stack}` : String(e);
  if (e && typeof e === "object" && "val" in e) return String(e.val);
  return String(e);
}

// What the client sees of a thrown value: no stack.
function message(e) {
  if (!(e instanceof Error)) return describe(e);
  if (e.stack) log("debug", describe(e));
  return e.name === "Error" ? e.message : String(e);
}

const text = (val) => ({ tag: "text", val: String(val) });

function asError(e) {
  if (e && typeof e === "object" && ["not-found", "invalid-params", "internal"].includes(e.tag)) {
    return { tag: e.tag, val: String(e.val) };
  }
  return { tag: "internal", val: message(e) };
}

function lookup(map, key, kind) {
  const entry = map.get(key);
  if (!entry) throw { tag: "not-found", val: `no ${kind} ${key}` };
  return entry;
}

const optional = (value) => (value === undefined || value === null ? undefined : value);
const optionalJson = (value) => (value === undefined ? undefined : JSON.stringify(value));

export const tools = {
  listTools() {
    return [...load().tools].map(([name, { spec }]) => ({
      name,
      title: optional(spec.title),
      description: optional(spec.description),
      inputSchema: JSON.stringify(spec.inputSchema ?? { type: "object" }),
      outputSchema: optionalJson(spec.outputSchema),
      annotations: spec.annotations
        ? {
            readOnly: optional(spec.annotations.readOnly),
            destructive: optional(spec.annotations.destructive),
            idempotent: optional(spec.annotations.idempotent),
            openWorld: optional(spec.annotations.openWorld),
          }
        : undefined,
    }));
  },
  async callTool(name, args) {
    const entry = load().tools.get(name);
    if (!entry) throw `no tool ${name}`;
    let value;
    try {
      value = await entry.handler(JSON.parse(args));
    } catch (e) {
      throw message(e);
    }
    if (typeof value === "string") return { content: [text(value)], isError: false };
    const json = JSON.stringify(value ?? null);
    return { content: [text(json)], structured: json, isError: false };
  },
};

export const prompts = {
  listPrompts() {
    return [...load().prompts].map(([name, { spec }]) => ({
      name,
      title: optional(spec.title),
      description: optional(spec.description),
      arguments: (spec.arguments ?? []).map((a) => ({
        name: a.name,
        description: optional(a.description),
        required: !!a.required,
      })),
    }));
  },
  async getPrompt(name, args) {
    try {
      const value = await lookup(load().prompts, name, "prompt").handler(Object.fromEntries(args));
      const messages = typeof value === "string" ? [{ role: "user", text: value }] : value;
      return {
        description: undefined,
        messages: messages.map((m) => ({ role: m.role ?? "user", content: text(m.text) })),
      };
    } catch (e) {
      throw asError(e);
    }
  },
};

function contents(uri, spec, value) {
  return [{ uri, mimeType: optional(spec.mimeType), body: { tag: "text", val: String(value) } }];
}

// `{name}` matches one path segment. The host has already matched the URI
// against the advertised templates; this finds which handler owns it.
function matchTemplate(tmpl, uri) {
  const names = [];
  const pattern = tmpl
    .split(/(\{[^}]+\})/)
    .map((part) => {
      const m = /^\{([^}]+)\}$/.exec(part);
      if (!m) return part.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
      names.push(m[1]);
      return "([^/]+)";
    })
    .join("");
  const found = new RegExp(`^${pattern}$`).exec(uri);
  if (!found) return null;
  return Object.fromEntries(names.map((n, i) => [n, decodeURIComponent(found[i + 1])]));
}

export const resources = {
  listResources() {
    return [...load().resources].map(([uri, { spec }]) => ({
      uri,
      name: spec.name ?? uri,
      title: optional(spec.title),
      description: optional(spec.description),
      mimeType: optional(spec.mimeType),
    }));
  },
  listResourceTemplates() {
    return [...load().templates].map(([uriTemplate, { spec }]) => ({
      uriTemplate,
      name: spec.name ?? uriTemplate,
      title: optional(spec.title),
      description: optional(spec.description),
      mimeType: optional(spec.mimeType),
    }));
  },
  async readResource(uri, _variables) {
    try {
      const reg = load();
      const fixed = reg.resources.get(uri);
      if (fixed) return contents(uri, fixed.spec, await fixed.handler(uri));
      for (const [tmpl, entry] of reg.templates) {
        const vars = matchTemplate(tmpl, uri);
        if (vars) return contents(uri, entry.spec, await entry.handler(uri, vars));
      }
      throw { tag: "not-found", val: `no resource ${uri}` };
    } catch (e) {
      throw asError(e);
    }
  },
};
