//! Test guest for the `wasm` backend: tools, a prompt and resources.
//!
//! Build with `./build.sh` in the parent directory, which writes `../tools.wasm`.

wit_bindgen::generate!({ path: "../../../../wit/wasm", world: "server" });

mod caps;

use exports::mcp::guest::{prompts, resources, tools};
use mcp::guest::context;
use mcp::guest::errors::Error;
use mcp::guest::types::*;
use serde_json::{Value, json};

struct Guest;

fn tool(name: &str, description: &str, schema: Value) -> Tool {
    Tool {
        name: name.into(),
        title: None,
        description: Some(description.into()),
        input_schema: schema.to_string(),
        output_schema: None,
        annotations: None,
    }
}

fn string_arg(name: &str) -> Value {
    json!({"type": "object", "properties": {name: {"type": "string"}}, "required": [name]})
}

fn str_arg<'a>(args: &'a Value, name: &str) -> &'a str {
    args[name].as_str().unwrap_or_default()
}

fn ok_json(value: Value) -> Result<ToolResult, String> {
    Ok(ToolResult {
        content: vec![Content::Text(value.to_string())],
        structured: Some(value.to_string()),
        is_error: false,
    })
}

impl tools::Guest for Guest {
    fn list_tools() -> Vec<Tool> {
        let mut greet = tool(
            "greet",
            "Greet someone",
            json!({"type": "object", "properties": {"name": {"type": "string", "minLength": 1}}, "required": ["name"]}),
        );
        greet.title = Some("Greeter".into());
        greet.output_schema = Some(
            json!({"type": "object", "properties": {"greeting": {"type": "string"}}, "required": ["greeting"]}).to_string(),
        );
        greet.annotations = Some(ToolAnnotations {
            read_only: Some(true),
            destructive: None,
            idempotent: Some(true),
            open_world: Some(false),
        });
        vec![
            greet,
            tool(
                "spin",
                "Burn CPU for `iterations` loop turns, reporting progress",
                json!({"type": "object", "properties": {"iterations": {"type": "integer", "minimum": 1}}, "required": ["iterations"]}),
            ),
            tool(
                "wait",
                "Sleep `ms` milliseconds via the host",
                json!({"type": "object", "properties": {"ms": {"type": "integer", "minimum": 0}}, "required": ["ms"]}),
            ),
            tool(
                "alloc",
                "Allocate `mib` MiB",
                json!({"type": "object", "properties": {"mib": {"type": "integer"}}, "required": ["mib"]}),
            ),
            tool("fail", "Always fails", json!({"type": "object"})),
            tool("fetch", "GET a URL", string_arg("url")),
            tool("env", "Read an environment variable", string_arg("name")),
            tool("read_file", "Read a text file", string_arg("path")),
            tool("write_file", "Write a file", string_arg("path")),
            tool(
                "connect",
                "Open a raw TCP connection to host:port",
                string_arg("addr"),
            ),
        ]
    }

    fn call_tool(name: String, arguments: String) -> Result<ToolResult, String> {
        let args: Value = serde_json::from_str(&arguments).map_err(|e| e.to_string())?;
        match name.as_str() {
            "greet" => ok_json(
                json!({"greeting": format!("hello, {}", args["name"].as_str().unwrap_or("?"))}),
            ),
            "spin" => {
                let n = args["iterations"].as_u64().unwrap_or(1);
                let mut x: u64 = 1;
                let step = (n / 4).max(1);
                for i in 0..n {
                    x = x.wrapping_mul(6364136223846793005).wrapping_add(i);
                    if i % step == 0 {
                        if context::cancelled() {
                            return Err("cancelled".into());
                        }
                        context::progress(i as f64, Some(n as f64), None);
                    }
                }
                ok_json(json!({"x": x}))
            }
            "wait" => {
                let ms = args["ms"].as_u64().unwrap_or(0);
                context::log(LogLevel::Info, &format!("waiting {ms} ms"));
                context::sleep(ms);
                ok_json(json!({"waited_ms": ms}))
            }
            "alloc" => {
                let mib = args["mib"].as_u64().unwrap_or(1) as usize;
                let v = vec![1u8; mib * 1024 * 1024];
                ok_json(json!({"bytes": v.iter().map(|b| *b as usize).sum::<usize>()}))
            }
            "fail" => Err("this tool always fails".into()),
            "fetch" => ok_json(caps::fetch(str_arg(&args, "url"))?),
            "env" => ok_json(caps::env(str_arg(&args, "name"))),
            "read_file" => ok_json(caps::read_file(str_arg(&args, "path"))?),
            "write_file" => ok_json(caps::write_file(str_arg(&args, "path"))?),
            "connect" => ok_json(caps::connect(str_arg(&args, "addr"))?),
            other => Err(format!("no tool named {other}")),
        }
    }
}

impl prompts::Guest for Guest {
    fn list_prompts() -> Vec<Prompt> {
        vec![Prompt {
            name: "review".into(),
            title: Some("Code review".into()),
            description: Some("Review a change, optionally focusing on one area".into()),
            arguments: vec![
                PromptArgument {
                    name: "change".into(),
                    description: Some("What changed".into()),
                    required: true,
                },
                PromptArgument {
                    name: "focus".into(),
                    description: Some("Where to look first".into()),
                    required: false,
                },
            ],
        }]
    }

    fn get_prompt(name: String, arguments: Vec<(String, String)>) -> Result<PromptResult, Error> {
        if name != "review" {
            return Err(Error::NotFound(format!("no prompt named {name}")));
        }
        let get = |key: &str| {
            arguments
                .iter()
                .find(|(k, _)| k == key)
                .map(|(_, v)| v.clone())
        };
        let change = get("change")
            .ok_or_else(|| Error::InvalidParams("missing argument `change`".into()))?;
        let mut messages = vec![PromptMessage {
            role: Role::User,
            content: Content::Text(format!("Review this change: {change}")),
        }];
        if let Some(focus) = get("focus") {
            messages.push(PromptMessage {
                role: Role::User,
                content: Content::Text(format!("Start with {focus}.")),
            });
        }
        Ok(PromptResult {
            description: Some("A review request".into()),
            messages,
        })
    }
}

const NOTES: &[(&str, &str)] = &[("1", "buy milk"), ("2", "ship the backend")];

impl resources::Guest for Guest {
    fn list_resources() -> Vec<Resource> {
        vec![Resource {
            uri: "notes://index".into(),
            name: "notes".into(),
            title: None,
            description: Some("Every note id".into()),
            mime_type: Some("application/json".into()),
        }]
    }

    fn list_resource_templates() -> Vec<ResourceTemplate> {
        vec![ResourceTemplate {
            uri_template: "notes://{id}".into(),
            name: "note".into(),
            title: None,
            description: Some("One note".into()),
            mime_type: Some("text/plain".into()),
        }]
    }

    fn read_resource(
        uri: String,
        _template: Option<String>,
        variables: Vec<(String, String)>,
    ) -> Result<Vec<Contents>, Error> {
        if uri == "notes://index" {
            let ids: Vec<_> = NOTES.iter().map(|(id, _)| *id).collect();
            return Ok(vec![Contents {
                uri,
                mime_type: Some("application/json".into()),
                body: Body::Text(json!(ids).to_string()),
            }]);
        }
        let id = variables
            .iter()
            .find(|(k, _)| k == "id")
            .map(|(_, v)| v.as_str())
            .ok_or_else(|| Error::InvalidParams("no id".into()))?;
        if id == "broken" {
            return Err(Error::Internal("the note store is unavailable".into()));
        }
        if !id.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Error::InvalidParams(format!(
                "note id {id:?} is not a number"
            )));
        }
        let (_, text) = NOTES
            .iter()
            .find(|(n, _)| *n == id)
            .ok_or_else(|| Error::NotFound(format!("no note {id}")))?;
        Ok(vec![Contents {
            uri,
            mime_type: Some("text/plain".into()),
            body: Body::Text((*text).into()),
        }])
    }
}

export!(Guest);
