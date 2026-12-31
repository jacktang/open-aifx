//! Stand-in for an MCP server in tests.
//!
//! `mockmcp [--legacy]` serves stdio; `mockmcp [--legacy] --http` listens on a free
//! loopback port, prints it, and also answers `GET /gateway`.
//! `MOCKMCP_TOKEN` makes HTTP requests require `Authorization: Bearer <token>`.

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicU32, Ordering};

use serde_json::{Value, json};

fn tools() -> Value {
    json!([
        {"name": "echo", "description": "Echo a message back", "inputSchema": {
            "type": "object", "required": ["message"],
            "properties": {"message": {"type": "string"}}, "additionalProperties": false}},
        {"name": "add", "description": "Add two numbers", "inputSchema": {
            "type": "object", "required": ["a", "b"],
            "properties": {"a": {"type": "number"}, "b": {"type": "number"}}}},
        {"name": "fail", "description": "Always fails", "inputSchema": {"type": "object"}},
        {"name": "env", "description": "Report one environment variable", "inputSchema": {
            "type": "object", "properties": {"name": {"type": "string"}}}},
    ])
}

fn text(value: impl std::fmt::Display, failed: bool) -> Value {
    json!({"content": [{"type": "text", "text": value.to_string()}], "isError": failed})
}

/// The response to one message, or nothing for a notification.
fn answer(message: &Value, legacy: bool) -> Option<Value> {
    let id = message.get("id")?.clone();
    let params = &message["params"];
    let arguments = &params["arguments"];
    let info = json!({"name": "mockmcp", "version": "1.0.0"});
    let result = match message["method"].as_str()? {
        "server/discover" if !legacy => Ok(json!({
            "resultType": "complete", "supportedVersions": ["2026-07-28"],
            "capabilities": {"tools": {}}, "serverInfo": info})),
        "initialize" if legacy => Ok(json!({
            "protocolVersion": "2025-11-25", "capabilities": {"tools": {}}, "serverInfo": info})),
        "tools/list" => Ok(json!({"tools": tools()})),
        "tools/call" => match params["name"].as_str()? {
            "echo" => Ok(text(
                arguments["message"].as_str().unwrap_or_default(),
                false,
            )),
            "add" => Ok(text(
                arguments["a"].as_f64().unwrap_or_default()
                    + arguments["b"].as_f64().unwrap_or_default(),
                false,
            )),
            "fail" => Ok(text("it broke", true)),
            "env" => {
                let name = arguments["name"].as_str().unwrap_or_default();
                Ok(text(std::env::var(name).unwrap_or_default(), false))
            }
            _ => Err((-32602, "unknown tool")),
        },
        _ => Err((-32601, "method not found")),
    };
    Some(match result {
        Ok(result) => json!({"jsonrpc": "2.0", "id": id, "result": result}),
        Err((code, message)) => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
    })
}

fn respond(stream: &mut TcpStream, status: &str, body: &str) {
    let _ = write!(
        stream,
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
}

fn serve(mut stream: TcpStream, legacy: bool, port: u16) -> Option<()> {
    let mut reader = BufReader::new(stream.try_clone().ok()?);
    let mut request = String::new();
    reader.read_line(&mut request).ok()?;
    let mut headers = Vec::new();
    loop {
        let mut line = String::new();
        reader.read_line(&mut line).ok()?;
        let Some((name, value)) = line.trim_end().split_once(':') else {
            break;
        };
        headers.push((name.to_lowercase(), value.trim().to_string()));
    }
    let header = |n: &str| headers.iter().find(|h| h.0 == n).map(|h| h.1.as_str());
    let length = header("content-length")
        .and_then(|v| v.parse().ok())
        .unwrap_or(0);
    let mut body = vec![0; length];
    reader.read_exact(&mut body).ok()?;

    if let Ok(token) = std::env::var("MOCKMCP_TOKEN")
        && header("authorization") != Some(&format!("Bearer {token}"))
    {
        respond(&mut stream, "401 Unauthorized", "{}");
        return Some(());
    }
    if request.starts_with("GET /gateway ") {
        let list = json!({"servers": [{"id": "remote", "description": "From the gateway",
            "url": format!("http://127.0.0.1:{port}/mcp")}]});
        respond(&mut stream, "200 OK", &list.to_string());
        return Some(());
    }
    let message: Value = serde_json::from_slice(&body).ok()?;
    let method = message["method"].as_str()?;
    if !legacy && header("mcp-method") != Some(method) {
        respond(&mut stream, "400 Bad Request", "{}");
        return Some(());
    }
    // A server from before discovery rejects a request it has no session for.
    if legacy && method == "server/discover" {
        respond(&mut stream, "400 Bad Request", "{}");
        return Some(());
    }
    // `--sessions`: the first session is forgotten at its first tool call.
    static OPENED: AtomicU32 = AtomicU32::new(0);
    if std::env::args().any(|a| a == "--sessions") {
        if method == "initialize" {
            let session = OPENED.fetch_add(1, Ordering::SeqCst) + 1;
            let body = answer(&message, legacy)?.to_string();
            let _ = write!(
                stream,
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nMcp-Session-Id: {session}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            return Some(());
        }
        let current = OPENED.load(Ordering::SeqCst).to_string();
        let stale = header("mcp-session-id") != Some(current.as_str());
        if stale || (method == "tools/call" && current == "1") {
            respond(&mut stream, "404 Not Found", "{}");
            return Some(());
        }
    }
    match answer(&message, legacy) {
        Some(response) => respond(&mut stream, "200 OK", &response.to_string()),
        None => respond(&mut stream, "202 Accepted", ""),
    }
    Some(())
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let legacy = args.iter().any(|a| a == "--legacy");
    if args.iter().any(|a| a == "--http") {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        println!("{port}");
        for stream in listener.incoming().flatten() {
            std::thread::spawn(move || serve(stream, legacy, port));
        }
        return;
    }
    for line in std::io::stdin().lock().lines() {
        let Ok(message) = serde_json::from_str(&line.unwrap()) else {
            continue;
        };
        if let Some(response) = answer(&message, legacy) {
            println!("{response}");
        }
    }
}
