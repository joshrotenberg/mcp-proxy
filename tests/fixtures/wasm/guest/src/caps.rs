//! Tools that need host grants: outbound HTTP, env, files, raw sockets.

use serde_json::{Value, json};
use wasi::http::outgoing_handler;
use wasi::http::types::{Fields, Method, OutgoingRequest, Scheme};
use wasi::io::streams::StreamError;

/// GET `url` through `wasi:http`. The host decides whether it leaves.
pub fn fetch(url: &str) -> Result<Value, String> {
    let (scheme, rest) = if let Some(rest) = url.strip_prefix("https://") {
        (Scheme::Https, rest)
    } else if let Some(rest) = url.strip_prefix("http://") {
        (Scheme::Http, rest)
    } else {
        return Err(format!("{url}: expected http:// or https://"));
    };
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let request = OutgoingRequest::new(Fields::new());
    request.set_method(&Method::Get).map_err(|()| "method")?;
    request.set_scheme(Some(&scheme)).map_err(|()| "scheme")?;
    request
        .set_authority(Some(authority))
        .map_err(|()| "authority")?;
    request
        .set_path_with_query(Some(path))
        .map_err(|()| "path")?;

    let pending = outgoing_handler::handle(request, None).map_err(|e| format!("{e:?}"))?;
    pending.subscribe().block();
    let response = pending
        .get()
        .ok_or("no response")?
        .map_err(|()| "response already taken")?
        .map_err(|e| format!("{e:?}"))?;
    let status = response.status();
    let body = response.consume().map_err(|()| "body")?;
    let mut bytes = Vec::new();
    {
        let stream = body.stream().map_err(|()| "stream")?;
        loop {
            match stream.blocking_read(64 * 1024) {
                Ok(chunk) => bytes.extend(chunk),
                Err(StreamError::Closed) => break,
                Err(StreamError::LastOperationFailed(e)) => return Err(e.to_debug_string()),
            }
        }
    }
    Ok(json!({"status": status, "body": String::from_utf8_lossy(&bytes)}))
}

pub fn env(name: &str) -> Value {
    json!({"name": name, "value": std::env::var(name).ok()})
}

pub fn read_file(path: &str) -> Result<Value, String> {
    std::fs::read_to_string(path)
        .map(|text| json!({"path": path, "text": text}))
        .map_err(|e| format!("{path}: {e}"))
}

pub fn write_file(path: &str) -> Result<Value, String> {
    std::fs::write(path, b"written by a guest")
        .map(|()| json!({"path": path, "written": true}))
        .map_err(|e| format!("{path}: {e}"))
}

/// Open a raw TCP connection, bypassing `wasi:http`.
pub fn connect(addr: &str) -> Result<Value, String> {
    std::net::TcpStream::connect(addr)
        .map(|_| json!({"addr": addr, "connected": true}))
        .map_err(|e| format!("{addr}: {e}"))
}
