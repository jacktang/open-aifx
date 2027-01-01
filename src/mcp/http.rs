//! Streamable HTTP: each message is a POST, answered by JSON or an event stream.

use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

use serde_json::Value;
use ureq::Agent;
use ureq::tls::{RootCerts, TlsConfig};

use super::client::{Failure, MAX_MESSAGE};
use super::{auth, protocol, transport};
use crate::exit::Error;

#[derive(Clone)]
pub struct Http {
    url: String,
    headers: Vec<(String, String)>,
    /// Set by servers that use sessions (before 2026-07-28).
    pub session: Option<String>,
}

/// Only HTTPS may carry anything off this machine.
pub fn check_url(url: &str) -> Result<(), String> {
    if url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("the URL contains spaces or control characters".into());
    }
    let (scheme, rest) = url.split_once("://").ok_or("the URL needs https://")?;
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err("do not put credentials in a URL".into());
    }
    match scheme {
        "https" => Ok(()),
        "http" if is_loopback(url) => Ok(()),
        _ => Err("the URL must use https (http only for localhost)".into()),
    }
}

/// `scheme://host:port`, for deciding where credentials may be sent.
pub fn origin(url: &str) -> Option<String> {
    let (scheme, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#']).next()?;
    Some(format!("{scheme}://{authority}").to_ascii_lowercase())
}

fn is_loopback(url: &str) -> bool {
    let rest = url.split_once("://").map_or("", |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    let host = match authority.strip_prefix('[') {
        Some(v6) => v6.split(']').next().unwrap_or_default(),
        None => authority.split(':').next().unwrap_or_default(),
    };
    matches!(host, "localhost" | "127.0.0.1" | "::1")
}

fn agent(url: &str, timeout: Duration) -> Agent {
    let tls = TlsConfig::builder()
        .root_certs(RootCerts::PlatformVerifier)
        .build();
    let mut config = Agent::config_builder()
        .tls_config(tls)
        .timeout_global(Some(timeout))
        .http_status_as_error(false)
        // A redirect could carry credentials to another host.
        .max_redirects(0)
        .max_redirects_will_error(false);
    if is_loopback(url) {
        config = config.proxy(None);
    }
    config.build().into()
}

fn status_error(url: &str, status: u16) -> Error {
    match status {
        401 | 403 => auth(format!("{url} refused the credentials (HTTP {status})")),
        300..=399 => transport(format!(
            "{url} redirects (HTTP {status}); use the final URL"
        )),
        _ => transport(format!("{url} answered HTTP {status}")),
    }
}

/// Fetches a JSON document, as gateways serve their catalog.
pub fn get_json(
    url: &str,
    headers: &[(String, String)],
    timeout: Duration,
) -> Result<Value, Error> {
    let mut request = agent(url, timeout)
        .get(url)
        .header("Accept", "application/json");
    for (name, value) in headers {
        request = request.header(name, value);
    }
    let mut response = request
        .call()
        .map_err(|e| transport(format!("{url}: {e}")))?;
    if response.status().as_u16() != 200 {
        return Err(status_error(url, response.status().as_u16()));
    }
    let mut body = String::new();
    response
        .body_mut()
        .as_reader()
        .take(MAX_MESSAGE)
        .read_to_string(&mut body)
        .map_err(|e| transport(format!("{url}: {e}")))?;
    serde_json::from_str(&body).map_err(|e| protocol(format!("{url}: not JSON: {e}")))
}

impl Http {
    pub fn new(url: String, headers: Vec<(String, String)>) -> Http {
        Http {
            url,
            headers,
            session: None,
        }
    }

    /// Posts one message. `id` is `None` for notifications, which get no reply.
    pub fn post(
        &mut self,
        message: &Value,
        extra: &[(String, String)],
        id: Option<&Value>,
        timeout: Duration,
    ) -> Result<Value, Failure> {
        self.post_with(message, extra, id, timeout, &mut |_| {})
    }

    /// Like `post`, and hands over whatever else the server sends before the reply.
    pub fn post_with(
        &mut self,
        message: &Value,
        extra: &[(String, String)],
        id: Option<&Value>,
        timeout: Duration,
        other: &mut dyn FnMut(Value),
    ) -> Result<Value, Failure> {
        let fatal = |e: Error| Failure::Fatal(e);
        let mut request = agent(&self.url, timeout)
            .post(&self.url)
            .header("Content-Type", "application/json")
            .header("Accept", "application/json, text/event-stream");
        if let Some(session) = &self.session {
            request = request.header("Mcp-Session-Id", session);
        }
        for (name, value) in self.headers.iter().chain(extra) {
            request = request.header(name, value);
        }
        let mut response = request.send(message.to_string()).map_err(|e| match e {
            ureq::Error::Timeout(_) => Failure::Timeout,
            e => fatal(transport(format!("{}: {e}", self.url))),
        })?;
        let status = response.status().as_u16();
        let header = |name: &str| {
            response
                .headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .map(str::to_string)
        };
        if let Some(session) = header("mcp-session-id") {
            self.session = Some(session);
        }
        let stream = header("content-type").is_some_and(|t| t.starts_with("text/event-stream"));
        if status == 401 || status == 403 {
            return Err(fatal(status_error(&self.url, status)));
        }
        // With a session, this means the server has forgotten it.
        if status == 404 && self.session.is_some() {
            return Err(Failure::Status(status, status_error(&self.url, status)));
        }
        let Some(id) = id else {
            return if (200..300).contains(&status) {
                Ok(Value::Null)
            } else {
                Err(fatal(status_error(&self.url, status)))
            };
        };
        let reader = response.body_mut().as_reader().take(MAX_MESSAGE);
        if (200..300).contains(&status) && stream {
            return read_events(BufReader::new(reader), id, other).map_err(fatal);
        }
        let mut body = String::new();
        BufReader::new(reader)
            .read_to_string(&mut body)
            .map_err(|e| fatal(transport(format!("{}: {e}", self.url))))?;
        let reply: Option<Value> = serde_json::from_str(&body).ok();
        match reply {
            // A JSON-RPC error explains itself better than the status does.
            Some(reply) if reply.get("error").is_some() => Ok(reply),
            Some(reply) if (200..300).contains(&status) => Ok(reply),
            _ if (200..300).contains(&status) => Err(fatal(protocol(format!(
                "{} did not answer with JSON",
                self.url
            )))),
            _ => Err(Failure::Status(status, status_error(&self.url, status))),
        }
    }
}

/// Reads server-sent events until the response to `id`.
fn read_events(
    mut reader: impl BufRead,
    id: &Value,
    other: &mut dyn FnMut(Value),
) -> Result<Value, Error> {
    let mut data = String::new();
    loop {
        let mut line = String::new();
        let read = reader
            .read_line(&mut line)
            .map_err(|e| transport(format!("the event stream broke: {e}")))?;
        let line = line.trim_end_matches(['\n', '\r']);
        if let Some(value) = line.strip_prefix("data:") {
            if !data.is_empty() {
                data.push('\n');
            }
            data.push_str(value.strip_prefix(' ').unwrap_or(value));
        } else if line.is_empty() && !data.is_empty() {
            let message: Option<Value> = serde_json::from_str(&data).ok();
            data.clear();
            match message {
                Some(message) if message.get("method").is_some() => other(message),
                Some(message) if message.get("id") == Some(id) => return Ok(message),
                _ => {}
            }
        }
        if read == 0 {
            return Err(protocol("the event stream ended without a response"));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_https_leaves_the_machine() {
        for url in [
            "https://x/y",
            "http://localhost:1/",
            "http://127.0.0.1",
            "http://[::1]:2/",
        ] {
            check_url(url).unwrap();
        }
        for url in [
            "http://example.com",
            "ftp://x",
            "x",
            "https://u:p@x",
            "http://localhost.evil.com",
            "https://x/\nprod",
        ] {
            assert!(check_url(url).is_err(), "{url}");
        }
    }

    #[test]
    fn finds_the_response_among_events() {
        let stream = ": keep-alive\n\nevent: message\ndata: {\"method\":\"n\"}\n\ndata: {\"id\":1,\ndata: \"result\":{}}\n\n";
        let reply = read_events(stream.as_bytes(), &1.into(), &mut |_| {}).unwrap();
        assert!(reply.get("result").is_some());
        assert!(read_events("".as_bytes(), &1.into(), &mut |_| {}).is_err());
    }
}
