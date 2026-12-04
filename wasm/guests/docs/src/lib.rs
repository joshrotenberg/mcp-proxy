//! Search and read a directory of text documents.
//!
//! The directory is whatever the policy mounts at `/docs`; see `../docs.toml`.
//! Build with `./build.sh`, which writes `../docs.wasm`.

// Any subset of the interfaces makes a guest, so this one declares a world
// with the two it serves.
wit_bindgen::generate!({
    path: "../../../wit/wasm",
    inline: "
        package example:docs;
        world docs {
            import mcp:guest/context@0.1.0;
            export mcp:guest/tools@0.1.0;
            export mcp:guest/resources@0.1.0;
        }
    ",
    generate_all,
});

use std::fs;
use std::io::ErrorKind;
use std::path::{Component, Path, PathBuf};

use exports::mcp::guest::{resources, tools};
use mcp::guest::context;
use mcp::guest::errors::Error;
use mcp::guest::types::*;
use serde_json::{Value, json};

const ROOT: &str = "/docs";
const SCHEME: &str = "docs://";
const DEFAULT_LIMIT: u64 = 20;

struct Docs;
export!(Docs);

/// Every document under the root, as sorted paths relative to it.
fn documents() -> Result<Vec<String>, String> {
    let mut found = Vec::new();
    let mut dirs = vec![PathBuf::from(ROOT)];
    while let Some(dir) = dirs.pop() {
        let failed = |e| format!("{}: {e}", dir.display());
        for entry in fs::read_dir(&dir).map_err(failed)? {
            let entry = entry.map_err(failed)?;
            let path = entry.path();
            // Links are skipped: one may lead out of the granted directory.
            let kind = entry.file_type().map_err(failed)?;
            if kind.is_dir() {
                dirs.push(path);
            } else if kind.is_file() && mime(&path).is_some() {
                let path = path.strip_prefix(ROOT).expect("found under the root");
                found.push(path.to_string_lossy().into_owned());
            }
        }
    }
    found.sort();
    Ok(found)
}

fn mime(path: &Path) -> Option<&'static str> {
    match path.extension()?.to_str()? {
        "md" => Some("text/markdown"),
        "txt" => Some("text/plain"),
        _ => None,
    }
}

/// A document's type and text.
fn read(path: &str) -> Result<(&'static str, String), Error> {
    let relative = Path::new(path);
    if !relative
        .components()
        .all(|c| matches!(c, Component::Normal(_)))
    {
        return Err(Error::InvalidParams(format!(
            "{path} is not a document path"
        )));
    }
    let missing = || Error::NotFound(format!("no document {path}"));
    let mime = mime(relative).ok_or_else(missing)?;
    match fs::read_to_string(Path::new(ROOT).join(relative)) {
        Ok(text) => Ok((mime, text)),
        Err(e) if e.kind() == ErrorKind::NotFound => Err(missing()),
        Err(e) => Err(Error::Internal(format!("{path}: {e}"))),
    }
}

fn message(error: Error) -> String {
    match error {
        Error::NotFound(m) | Error::InvalidParams(m) | Error::Internal(m) => m,
    }
}

/// The URI of the document at `path`.
fn uri(path: &str) -> String {
    let mut uri = String::from(SCHEME);
    for byte in path.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'.' | b'_' | b'~' | b'/' => {
                uri.push(byte as char)
            }
            _ => uri.push_str(&format!("%{byte:02X}")),
        }
    }
    uri
}

fn link(path: &str) -> Content {
    Content::Link(ResourceLink {
        uri: uri(path),
        name: path.into(),
        description: None,
        mime_type: mime(Path::new(path)).map(Into::into),
    })
}

/// Lines containing `query`, ignoring case, and a link to each document that
/// has one.
fn search(query: &str, limit: usize) -> Result<ToolResult, String> {
    let query = query.to_lowercase();
    let paths = documents()?;
    let mut matches = Vec::new();
    let mut links = Vec::new();
    let mut truncated = false;
    'documents: for (done, path) in paths.iter().enumerate() {
        if context::cancelled() {
            return Err("cancelled".into());
        }
        context::progress(done as f64, Some(paths.len() as f64), Some(path));
        let text = match read(path) {
            Ok((_, text)) => text,
            Err(error) => {
                context::log(LogLevel::Warning, &format!("skipped: {}", message(error)));
                continue;
            }
        };
        let mut linked = false;
        for (index, line) in text.lines().enumerate() {
            if !line.to_lowercase().contains(&query) {
                continue;
            }
            if matches.len() == limit {
                truncated = true;
                break 'documents;
            }
            matches.push(json!({"path": path, "line": index + 1, "text": line.trim()}));
            if !linked {
                links.push(link(path));
                linked = true;
            }
        }
    }
    let structured = json!({"matches": matches, "truncated": truncated}).to_string();
    let mut content = vec![Content::Text(structured.clone())];
    content.extend(links);
    Ok(ToolResult {
        content,
        structured: Some(structured),
        is_error: false,
    })
}

fn tool(name: &str, title: &str, description: &str, input: Value) -> Tool {
    Tool {
        name: name.into(),
        title: Some(title.into()),
        description: Some(description.into()),
        input_schema: input.to_string(),
        output_schema: None,
        annotations: Some(ToolAnnotations {
            read_only: Some(true),
            destructive: None,
            idempotent: Some(true),
            open_world: Some(false),
        }),
    }
}

impl tools::Guest for Docs {
    fn list_tools() -> Vec<Tool> {
        vec![
            tool(
                "list_docs",
                "List documents",
                "List every document's path",
                json!({"type": "object"}),
            ),
            tool(
                "search_docs",
                "Search documents",
                "Find lines containing some text, ignoring case",
                json!({
                    "type": "object",
                    "properties": {
                        "query": {"type": "string", "minLength": 1},
                        "limit": {"type": "integer", "minimum": 1, "maximum": 200, "default": DEFAULT_LIMIT},
                    },
                    "required": ["query"],
                }),
            ),
            tool(
                "read_doc",
                "Read a document",
                "Read one document by its path",
                json!({
                    "type": "object",
                    "properties": {"path": {"type": "string"}},
                    "required": ["path"],
                }),
            ),
        ]
    }

    fn call_tool(name: String, arguments: String) -> Result<ToolResult, String> {
        let args: Value = serde_json::from_str(&arguments).map_err(|e| e.to_string())?;
        let text = |name: &str| args[name].as_str().unwrap_or_default();
        match name.as_str() {
            "list_docs" => {
                let structured = json!({"documents": documents()?}).to_string();
                Ok(ToolResult {
                    content: vec![Content::Text(structured.clone())],
                    structured: Some(structured),
                    is_error: false,
                })
            }
            "search_docs" => {
                let limit = args["limit"].as_u64().unwrap_or(DEFAULT_LIMIT);
                search(text("query"), limit as usize)
            }
            "read_doc" => Ok(ToolResult {
                content: vec![Content::Text(read(text("path")).map_err(message)?.1)],
                structured: None,
                is_error: false,
            }),
            other => Err(format!("no tool named {other}")),
        }
    }
}

impl resources::Guest for Docs {
    // The host lists a guest once, when it loads it. Documents can change
    // after that, so they are served by template and listed by `list_docs`.
    fn list_resources() -> Vec<Resource> {
        Vec::new()
    }

    fn list_resource_templates() -> Vec<ResourceTemplate> {
        vec![ResourceTemplate {
            uri_template: format!("{SCHEME}{{+path}}"),
            name: "document".into(),
            title: None,
            description: Some("One document, by its path".into()),
            mime_type: None,
        }]
    }

    fn read_resource(
        uri: String,
        _template: Option<String>,
        variables: Vec<(String, String)>,
    ) -> Result<Vec<Contents>, Error> {
        let path = variables
            .iter()
            .find(|(name, _)| name == "path")
            .map(|(_, path)| path.as_str())
            .ok_or_else(|| Error::NotFound(format!("no resource {uri}")))?;
        let (mime, text) = read(path)?;
        Ok(vec![Contents {
            uri,
            mime_type: Some(mime.into()),
            body: Body::Text(text),
        }])
    }
}
