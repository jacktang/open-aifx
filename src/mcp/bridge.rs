//! Serves one configured server to an agent over stdio (`aifx __mcp <server>`), so that
//! the agent's configuration holds no URL, header or secret.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::mpsc::{RecvTimeoutError, channel};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::catalog::expand_all;
use super::client::{Failure, param_headers};
use super::http::Http;
use super::secrets::expand;
use super::{Target, transport};
use crate::exit::Error;

/// How long requests in flight get once the agent has closed our input.
const GRACE: Duration = Duration::from_secs(5);

/// The agent has its own limits; this only stops a request from staying open for ever.
const TIMEOUT: Duration = Duration::from_secs(600);

pub fn serve(target: &Target) -> Result<(), Error> {
    match target {
        // Nothing to translate: become the server.
        Target::Stdio { command, args, env } => {
            let mut process = Command::new(command);
            process.args(args);
            for (name, value) in env {
                process.env(name, expand(value)?);
            }
            let error = process.exec();
            Err(transport(format!("cannot start {command}: {error}")))
        }
        Target::Http { url, headers } => {
            let http = Http::new(url.clone(), expand_all(headers)?);
            relay(http, std::io::stdin().lock(), std::io::stdout());
            Ok(())
        }
    }
}

/// What later requests need to know from earlier replies.
#[derive(Default)]
struct State {
    session: Option<String>,
    /// Set by `initialize`, for servers that use it.
    version: Option<String>,
    /// Kept to open a new session when the server forgets one.
    initialize: Option<Value>,
    /// Input schemas by tool name, for parameters that are also sent as headers.
    schemas: BTreeMap<String, Value>,
}

fn relay(http: Http, input: impl BufRead, output: impl Write + Send + 'static) {
    let state = Arc::new(Mutex::new(State::default()));
    let output = Arc::new(Mutex::new(output));
    // Each request in flight holds a sender; the channel closes when the last is done.
    let (busy, idle) = channel::<()>();
    for line in input.lines() {
        let Ok(line) = line else { break };
        let Ok(message) = serde_json::from_str::<Value>(&line) else {
            continue;
        };
        // Requests may overlap. Notifications and replies keep their order, and
        // `initialize` sets what everything after it needs.
        let request = message.get("id").is_some() && message.get("method").is_some();
        if request && message["method"] != "initialize" {
            let (http, state, output) = (http.clone(), state.clone(), output.clone());
            let busy = busy.clone();
            thread::spawn(move || {
                forward(http, message, &state, &output);
                drop(busy);
            });
        } else {
            forward(http.clone(), message, &state, &output);
        }
    }
    drop(busy);
    while !matches!(
        idle.recv_timeout(GRACE),
        Err(RecvTimeoutError::Disconnected | RecvTimeoutError::Timeout)
    ) {}
}

fn write(output: &Mutex<impl Write>, message: &Value) {
    let mut output = output.lock().unwrap_or_else(|e| e.into_inner());
    let _ = writeln!(output, "{message}").and_then(|()| output.flush());
}

fn forward(mut http: Http, message: Value, state: &Mutex<State>, output: &Mutex<impl Write>) {
    let id = message
        .get("id")
        .filter(|_| message.get("method").is_some());
    let method = message["method"].as_str().unwrap_or_default();
    let params = &message["params"];
    let mut headers = Vec::new();
    {
        let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
        if method == "initialize" {
            state.session = None;
            state.initialize = Some(message.clone());
        }
        http.session = state.session.clone();
        let modern = params["_meta"]["io.modelcontextprotocol/protocolVersion"].as_str();
        if let Some(version) = modern {
            headers.push(("MCP-Protocol-Version".to_string(), version.to_string()));
            headers.push(("Mcp-Method".to_string(), method.to_string()));
            let name = params["name"].as_str().or_else(|| params["uri"].as_str());
            if let Some(name) = name {
                headers.push(("Mcp-Name".to_string(), super::client::header_value(name)));
                if let Some(schema) = state.schemas.get(name).filter(|_| method == "tools/call") {
                    headers.extend(param_headers(schema, &params["arguments"]));
                }
            }
        } else if let Some(version) = state.version.as_ref().filter(|_| method != "initialize") {
            headers.push(("MCP-Protocol-Version".to_string(), version.clone()));
        }
    }

    let mut others = |other: Value| write(output, &other);
    let mut result = http.post_with(&message, &headers, id, TIMEOUT, &mut others);
    // An agent behind stdio cannot see that its session expired, so open a new one.
    if matches!(result, Err(Failure::Status(404, _)))
        && http.session.is_some()
        && reopen(&mut http, state)
    {
        result = http.post_with(&message, &headers, id, TIMEOUT, &mut others);
    }

    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    if http.session.is_some() {
        state.session = http.session.clone();
    }
    let reply = match (result, id) {
        (Ok(reply), Some(id)) => {
            let reply = addressed(reply, id);
            if method == "initialize" {
                state.version = reply["result"]["protocolVersion"].as_str().map(Into::into);
            }
            if method == "tools/list" {
                for tool in reply["result"]["tools"].as_array().into_iter().flatten() {
                    if let Some(name) = tool["name"].as_str() {
                        state
                            .schemas
                            .insert(name.to_string(), tool["inputSchema"].clone());
                    }
                }
            }
            reply
        }
        (Ok(_), None) => return,
        (Err(failure), Some(id)) => {
            // A server from before discovery answers it with a bare HTTP error. Saying
            // "no such method" lets the agent fall back to `initialize`.
            let code = match failure {
                Failure::Status(400 | 404 | 405, _) if method == "server/discover" => -32601,
                _ => -32000,
            };
            let message = failure.into_error().message;
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
        }
        (Err(failure), None) => {
            eprintln!("aifx: {}", failure.into_error().message);
            return;
        }
    };
    drop(state);
    write(output, &reply);
}

/// Makes sure what the server said answers the request, or the agent would wait for ever.
fn addressed(mut reply: Value, id: &Value) -> Value {
    if reply.get("id") == Some(id) && reply.get("jsonrpc").is_some() {
        return reply;
    }
    if reply["error"].is_object() {
        reply["jsonrpc"] = "2.0".into();
        reply["id"] = id.clone();
        return reply;
    }
    let message = "the server sent a reply that does not answer the request";
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32000, "message": message}})
}

/// Repeats the agent's `initialize` to get a new session.
fn reopen(http: &mut Http, state: &Mutex<State>) -> bool {
    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    // Another request may have done it while this one waited.
    if state.session != http.session {
        http.session = state.session.clone();
        return true;
    }
    let Some(initialize) = state.initialize.clone() else {
        return false;
    };
    http.session = None;
    if http
        .post(&initialize, &[], initialize.get("id"), TIMEOUT)
        .is_err()
    {
        return false;
    }
    let done = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
    let version: Vec<_> = state
        .version
        .iter()
        .map(|v| ("MCP-Protocol-Version".to_string(), v.clone()))
        .collect();
    let _ = http.post(&done, &version, None, TIMEOUT);
    state.session = http.session.clone();
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_reply_answers_its_request() {
        let id = json!(7);
        for reply in [
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": 1, "message": "m"}}),
            json!({"error": "internal"}),
            json!({"jsonrpc": "2.0", "id": 8, "result": {}}),
        ] {
            assert_eq!(addressed(reply, &id)["id"], id);
        }
    }
}
