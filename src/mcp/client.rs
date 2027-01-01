//! The protocol itself. Revision 2026-07-28 has no handshake; older servers need one.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use serde::Serialize;
use serde_json::{Map, Value, json};

use super::http::Http;
use super::stdio::Server;
use super::{auth, discovery, protocol, transport};
use crate::exit::{Code, Error};

pub const MODERN: &str = "2026-07-28";
const LEGACY: &str = "2025-11-25";
/// The largest message read from a server.
pub const MAX_MESSAGE: u64 = 20 << 20;
const PROBE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_PAGES: usize = 100;

pub enum Failure {
    Timeout,
    /// An HTTP error with no JSON-RPC body.
    Status(u16, Error),
    Fatal(Error),
}

impl Failure {
    pub(super) fn into_error(self) -> Error {
        match self {
            Failure::Timeout => transport("the server did not answer in time"),
            Failure::Status(_, e) | Failure::Fatal(e) => e,
        }
    }
}

pub enum Connection {
    Stdio(Server),
    Http(Http),
}

pub struct Client {
    connection: Connection,
    modern: bool,
    pub protocol_version: String,
    pub server_info: Value,
    next_id: u64,
    timeout: Duration,
}

#[derive(Debug, Clone, Serialize)]
pub struct Tool {
    pub name: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(rename = "inputSchema")]
    pub input_schema: Value,
}

impl Tool {
    pub fn required(&self) -> Vec<&str> {
        self.input_schema["required"]
            .as_array()
            .map(|a| a.iter().filter_map(Value::as_str).collect())
            .unwrap_or_default()
    }
}

/// A JSON-RPC error reply.
struct Rpc {
    code: i64,
    message: String,
    data: Value,
}

impl Rpc {
    fn into_error(self) -> Error {
        let code = match self.code {
            -32602 => Code::Usage,
            -32601 => Code::NotFound,
            _ => Code::ToolError,
        };
        Error::new(
            code,
            format!("the server reported: {} ({})", self.message, self.code),
        )
    }
}

impl Client {
    pub fn connect(connection: Connection, timeout: Duration) -> Result<Client, Error> {
        let mut client = Client {
            connection,
            modern: true,
            protocol_version: MODERN.to_string(),
            server_info: Value::Null,
            next_id: 0,
            timeout,
        };
        match client.send(
            "server/discover",
            Map::new(),
            &[],
            PROBE_TIMEOUT.min(timeout),
        ) {
            Ok(Ok(result)) => {
                client.server_info = info(&result);
                Ok(client)
            }
            // Either an old server that ignores what it does not know, or one that is
            // still starting.
            Err(Failure::Timeout) => match client.initialize() {
                Ok(()) => Ok(client),
                Err(_) => {
                    client.modern = true;
                    client.protocol_version = MODERN.to_string();
                    let result = client
                        .send("server/discover", Map::new(), &[], timeout)
                        .map_err(Failure::into_error)?
                        .map_err(Rpc::into_error)?;
                    client.server_info = info(&result);
                    Ok(client)
                }
            },
            // A modern server that does not know this revision.
            Ok(Err(e)) if e.code == -32022 => {
                let supported = e.data["supported"].to_string();
                if supported.contains(LEGACY) {
                    client.initialize()?;
                    Ok(client)
                } else {
                    Err(protocol(format!("the server only supports {supported}")))
                }
            }
            Ok(Err(e)) if (-32099..=-32020).contains(&e.code) => Err(e.into_error()),
            Ok(Err(_)) | Err(Failure::Status(400 | 404 | 405, _)) => {
                client.initialize()?;
                Ok(client)
            }
            Err(failure) => Err(failure.into_error()),
        }
    }

    fn initialize(&mut self) -> Result<(), Error> {
        self.modern = false;
        self.protocol_version = LEGACY.to_string();
        let params = json!({
            "protocolVersion": LEGACY,
            "capabilities": {},
            "clientInfo": client_info(),
        });
        let Value::Object(params) = params else {
            unreachable!("an object literal")
        };
        let result = self
            .send("initialize", params, &[], self.timeout)
            .map_err(Failure::into_error)?
            .map_err(Rpc::into_error)?;
        self.protocol_version = result["protocolVersion"]
            .as_str()
            .ok_or_else(|| protocol("the server did not name a protocol version"))?
            .to_string();
        self.server_info = result["serverInfo"].clone();

        let ready = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let headers = [(
            "MCP-Protocol-Version".to_string(),
            self.protocol_version.clone(),
        )];
        match &mut self.connection {
            Connection::Stdio(s) => s.notify(&ready).map(|()| Value::Null),
            Connection::Http(h) => h.post(&ready, &headers, None, self.timeout),
        }
        .map_err(Failure::into_error)?;
        Ok(())
    }

    /// One request and its reply.
    fn send(
        &mut self,
        method: &str,
        mut params: Map<String, Value>,
        extra: &[(String, String)],
        timeout: Duration,
    ) -> Result<Result<Value, Rpc>, Failure> {
        self.next_id += 1;
        let id = Value::from(self.next_id);
        if self.modern {
            params.insert(
                "_meta".into(),
                json!({
                    "io.modelcontextprotocol/protocolVersion": MODERN,
                    "io.modelcontextprotocol/clientInfo": client_info(),
                    "io.modelcontextprotocol/clientCapabilities": {},
                }),
            );
        }
        let name = params.get("name").and_then(Value::as_str).map(header_value);
        let message = json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params});
        let reply = match &mut self.connection {
            Connection::Stdio(s) => s.request(&message, timeout)?,
            Connection::Http(h) => {
                let mut headers = extra.to_vec();
                if self.modern {
                    headers.push(("MCP-Protocol-Version".into(), MODERN.into()));
                    headers.push(("Mcp-Method".into(), method.into()));
                    headers.extend(name.map(|n| ("Mcp-Name".into(), n)));
                } else if method != "initialize" {
                    headers.push(("MCP-Protocol-Version".into(), self.protocol_version.clone()));
                }
                h.post(&message, &headers, Some(&id), timeout)?
            }
        };
        if let Some(error) = reply.get("error") {
            return Ok(Err(Rpc {
                code: error["code"].as_i64().unwrap_or_default(),
                message: error["message"]
                    .as_str()
                    .unwrap_or("unknown error")
                    .to_string(),
                data: error["data"].clone(),
            }));
        }
        match reply.get("result") {
            Some(result) => Ok(Ok(result.clone())),
            None => Err(Failure::Fatal(protocol(
                "a reply had neither result nor error",
            ))),
        }
    }

    fn request(
        &mut self,
        method: &str,
        params: Value,
        extra: &[(String, String)],
        timeout: Duration,
    ) -> Result<Value, Error> {
        let Value::Object(params) = params else {
            unreachable!("callers pass objects")
        };
        let result = self
            .send(method, params, extra, timeout)
            .map_err(Failure::into_error)?
            .map_err(Rpc::into_error)?;
        if result["resultType"] == "input_required" {
            return Err(auth(
                "the server asked for interactive input, which aifx cannot give",
            ));
        }
        Ok(result)
    }

    pub fn tools(&mut self) -> Result<Vec<Tool>, Error> {
        let mut tools = Vec::new();
        let mut cursor: Option<String> = None;
        // One limit for the whole list, however many pages it has.
        let deadline = Instant::now() + self.timeout;
        for _ in 0..MAX_PAGES {
            let params = match &cursor {
                Some(c) => json!({"cursor": c}),
                None => json!({}),
            };
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(Failure::Timeout.into_error());
            }
            let result = self.request("tools/list", params, &[], left)?;
            let page = result["tools"]
                .as_array()
                .ok_or_else(|| protocol("tools/list returned no list"))?;
            for tool in page {
                let name = tool["name"]
                    .as_str()
                    .ok_or_else(|| protocol("a tool has no name"))?;
                // Such a name could pass itself off as other output.
                if name.chars().any(|c| c.is_control() || c.is_whitespace()) {
                    continue;
                }
                let tool = Tool {
                    name: name.to_string(),
                    description: tool["description"].as_str().unwrap_or_default().to_string(),
                    input_schema: tool["inputSchema"].clone(),
                };
                // The specification requires dropping tools with bad header annotations.
                if matches!(self.connection, Connection::Stdio(_))
                    || header_params(&tool.input_schema).is_some()
                {
                    tools.push(tool);
                }
            }
            cursor = result["nextCursor"].as_str().map(str::to_string);
            if cursor.is_none() {
                return Ok(tools);
            }
        }
        Err(protocol("the tool list does not end"))
    }

    pub fn tool(&mut self, name: &str) -> Result<Tool, Error> {
        self.tools()?
            .into_iter()
            .find(|t| t.name == name)
            .ok_or_else(|| discovery(format!("the server has no tool `{name}`")))
    }

    pub fn call(&mut self, tool: &Tool, arguments: &Value) -> Result<Value, Error> {
        let mut headers = Vec::new();
        if self.modern && matches!(self.connection, Connection::Http(_)) {
            headers = param_headers(&tool.input_schema, arguments);
        }
        let params = json!({"name": tool.name, "arguments": arguments});
        self.request("tools/call", params, &headers, self.timeout)
    }
}

fn client_info() -> Value {
    json!({"name": "aifx", "version": env!("CARGO_PKG_VERSION")})
}

fn info(discovered: &Value) -> Value {
    let meta = &discovered["_meta"]["io.modelcontextprotocol/serverInfo"];
    if meta.is_null() {
        discovered["serverInfo"].clone()
    } else {
        meta.clone()
    }
}

/// Parameters that must also be sent as headers, or `None` if an annotation is invalid.
fn header_params(schema: &Value) -> Option<BTreeMap<String, Vec<String>>> {
    fn walk(
        schema: &Value,
        path: &mut Vec<String>,
        found: &mut BTreeMap<String, Vec<String>>,
    ) -> Option<()> {
        let Some(properties) = schema["properties"].as_object() else {
            return Some(());
        };
        for (key, property) in properties {
            path.push(key.clone());
            if let Some(header) = property.get("x-mcp-header") {
                let name = header.as_str()?;
                let token = !name.is_empty()
                    && name
                        .bytes()
                        .all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
                let primitive = matches!(
                    property["type"].as_str(),
                    Some("string" | "integer" | "boolean")
                );
                let duplicate = found.keys().any(|k| k.eq_ignore_ascii_case(name));
                if !token || !primitive || duplicate {
                    return None;
                }
                found.insert(name.to_string(), path.clone());
            }
            walk(property, path, found)?;
            path.pop();
        }
        Some(())
    }
    let mut found = BTreeMap::new();
    walk(schema, &mut Vec::new(), &mut found)?;
    Some(found)
}

/// Plain ASCII as it is; anything else in the specification's base64 form.
/// The `Mcp-Param-*` headers that a tool's schema asks for.
pub(super) fn param_headers(schema: &Value, arguments: &Value) -> Vec<(String, String)> {
    let mut headers = Vec::new();
    for (name, path) in header_params(schema).unwrap_or_default() {
        let value = path.iter().try_fold(arguments, |v, key| v.get(key));
        let text = match value {
            Some(Value::String(s)) => s.clone(),
            Some(v @ (Value::Bool(_) | Value::Number(_))) => v.to_string(),
            _ => continue,
        };
        headers.push((format!("Mcp-Param-{name}"), header_value(&text)));
    }
    headers
}

pub(super) fn header_value(value: &str) -> String {
    let plain = value.bytes().all(|b| (0x20..0x7f).contains(&b))
        && value.trim() == value
        && !(value.starts_with("=?base64?") && value.ends_with("?="));
    if plain {
        value.to_string()
    } else {
        format!("=?base64?{}?=", base64(value.as_bytes()))
    }
}

fn base64(data: &[u8]) -> String {
    const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in data.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(ALPHABET[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn encodes_header_values_as_the_specification_shows() {
        assert_eq!(header_value("us-west1"), "us-west1");
        assert_eq!(
            header_value("Hello, 世界"),
            "=?base64?SGVsbG8sIOS4lueVjA==?="
        );
        assert_eq!(header_value(" padded "), "=?base64?IHBhZGRlZCA=?=");
        assert_eq!(header_value("line1\nline2"), "=?base64?bGluZTEKbGluZTI=?=");
    }

    #[test]
    fn finds_header_parameters() {
        let schema = json!({"properties": {"a": {"properties": {"region": {"type": "string", "x-mcp-header": "Region"}}}}});
        assert_eq!(header_params(&schema).unwrap()["Region"], ["a", "region"]);
        let bad = json!({"properties": {"n": {"type": "number", "x-mcp-header": "N"}}});
        assert!(header_params(&bad).is_none());
    }
}
