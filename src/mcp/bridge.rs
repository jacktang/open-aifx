//! Serves one configured server to an agent over stdio (`aifx __mcp <server>`), so that
//! the agent's configuration holds no URL, header or secret.

use std::collections::BTreeMap;
use std::io::{BufRead, Write};
use std::os::unix::process::CommandExt;
use std::process::Command;
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::catalog::expand_all;
use super::client::{Failure, param_headers};
use super::http::Http;
use super::secrets::expand;
use super::{Target, transport};
use crate::exit::Error;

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
    /// Input schemas by tool name, for parameters that are also sent as headers.
    schemas: BTreeMap<String, Value>,
}

fn relay(http: Http, input: impl BufRead, output: impl Write + Send) {
    let state = Mutex::new(State::default());
    let output = Mutex::new(output);
    thread::scope(|scope| {
        for line in input.lines() {
            let Ok(line) = line else { break };
            let Ok(message) = serde_json::from_str::<Value>(&line) else {
                continue;
            };
            let (http, state, output) = (http.clone(), &state, &output);
            // Requests may overlap. Notifications and replies keep their order.
            if message.get("id").is_some() && message.get("method").is_some() {
                // `initialize` sets what everything after it needs.
                if message["method"] == "initialize" {
                    forward(http, message, state, output);
                } else {
                    scope.spawn(move || forward(http, message, state, output));
                }
            } else {
                forward(http, message, state, output);
            }
        }
    });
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
        let state = state.lock().unwrap_or_else(|e| e.into_inner());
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
    let result = http.post_with(&message, &headers, id, TIMEOUT, &mut others);

    let mut state = state.lock().unwrap_or_else(|e| e.into_inner());
    if http.session.is_some() {
        state.session = http.session.clone();
    }
    let reply = match (result, id) {
        (Ok(reply), Some(_)) => {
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
                Failure::Status(400 | 404 | 405, _) => -32601,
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
