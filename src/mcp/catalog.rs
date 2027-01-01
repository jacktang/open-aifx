//! Where servers come from: local configuration, and gateways that list more.

use std::collections::BTreeMap;
use std::time::Duration;

use serde::{Deserialize, Serialize};

use super::client::{Client, Connection};
use super::http::{Http, check_url, get_json, origin};
use super::secrets::{expand, is_sensitive};
use super::stdio::Server;
use super::{discovery, protocol};
use crate::config::{Item, schema};
use crate::exit::{Code, Error};
use crate::packages::check_id;

const GATEWAY_TIMEOUT: Duration = Duration::from_secs(15);
/// The most servers taken from one gateway.
const MAX_LISTED: usize = 200;

fn check_values(what: &str, values: &BTreeMap<String, String>) -> Result<(), String> {
    for (name, value) in values {
        // Never repeat the value: it may be the secret.
        if is_sensitive(name) && !only_references(value) {
            return Err(format!(
                "{what}: `{name}` looks like a credential; use ${{VARIABLE}} or ${{keychain:NAME}}"
            ));
        }
    }
    Ok(())
}

/// Whether nothing but an authentication scheme or cookie names surrounds the `${...}`
/// references, so that no literal credential can be in the value.
fn only_references(value: &str) -> bool {
    let mut literal = String::new();
    let mut rest = value;
    while let Some((before, after)) = rest.split_once("${") {
        let Some((_, after)) = after.split_once('}') else {
            return false;
        };
        literal.push_str(before);
        rest = after;
    }
    literal.push_str(rest);
    rest != value
        && literal.split_whitespace().all(|word| {
            let word = word.trim_end_matches(';');
            word.is_empty()
                || word.ends_with('=')
                || ["bearer", "basic", "token", "apikey"]
                    .contains(&word.to_ascii_lowercase().as_str())
        })
}

/// Rules for a server in a configuration file.
pub fn check_server(server: &schema::Server) -> Result<(), String> {
    let what = format!("MCP server `{}`", server.id.escape_default());
    check_id(&server.id).map_err(|e| e.message)?;
    if let Some(url) = &server.url {
        check_url(url).map_err(|e| format!("{what}: {e}"))?;
    }
    let kind = server.transport.as_deref();
    let expected = match (&server.command, &server.url) {
        (Some(_), None) => Some("stdio"),
        (None, Some(_)) => Some("http"),
        (Some(_), Some(_)) => return Err(format!("{what}: give `command` or `url`, not both")),
        (None, None) => None,
    };
    if kind.is_some_and(|k| expected.is_some_and(|e| e != k)) {
        return Err(format!(
            "{what}: `transport` does not match `command` or `url`"
        ));
    }
    check_values(&what, server.env.as_ref().unwrap_or(&BTreeMap::new()))?;
    check_values(&what, server.headers.as_ref().unwrap_or(&BTreeMap::new()))
}

pub fn check_gateway(gateway: &schema::Gateway) -> Result<(), String> {
    let what = format!("MCP gateway `{}`", gateway.id.escape_default());
    check_id(&gateway.id).map_err(|e| e.message)?;
    check_url(&gateway.url).map_err(|e| format!("{what}: {e}"))?;
    check_values(&what, &gateway.headers)
}

#[derive(Debug, Clone, Serialize)]
pub struct Entry {
    pub id: String,
    /// The configuration layer, or `gateway:<id>`.
    pub source: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub description: String,
    #[serde(flatten)]
    pub target: Target,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "transport", rename_all = "lowercase")]
pub enum Target {
    Stdio {
        command: String,
        args: Vec<String>,
        /// Unexpanded, and not shown.
        #[serde(skip)]
        env: BTreeMap<String, String>,
    },
    Http {
        url: String,
        #[serde(skip)]
        headers: BTreeMap<String, String>,
    },
}

/// What a gateway returns: `{"servers": [{"id", "url", "description"}]}`.
#[derive(Deserialize)]
struct Listing {
    servers: Vec<Listed>,
}

#[derive(Deserialize)]
struct Listed {
    id: String,
    url: String,
    #[serde(default)]
    description: String,
}

#[derive(Default)]
pub struct Catalog {
    pub entries: Vec<Entry>,
    pub warnings: Vec<String>,
}

impl Catalog {
    /// Configured servers, then what the gateways list. A configured id wins.
    pub fn load(servers: &[Item], gateways: &[Item]) -> Catalog {
        let mut catalog = Catalog::default();
        for item in servers {
            match entry(item) {
                Ok(entry) => catalog.entries.push(entry),
                Err(warning) => catalog.warnings.push(warning),
            }
        }
        for item in gateways {
            if let Err(e) = catalog.add_gateway(item) {
                catalog
                    .warnings
                    .push(format!("gateway `{}`: {}", item.id, e.message));
            }
        }
        catalog
    }

    fn add_gateway(&mut self, item: &Item) -> Result<(), Error> {
        let gateway: schema::Gateway =
            serde_json::from_value(item.spec.clone()).map_err(|e| protocol(e.to_string()))?;
        let listing = get_json(
            &gateway.url,
            &expand_all(&gateway.headers)?,
            GATEWAY_TIMEOUT,
        )?;
        let listing: Listing = serde_json::from_value(listing)
            .map_err(|e| protocol(format!("unexpected catalog: {e}")))?;
        let home = origin(&gateway.url);
        if listing.servers.len() > MAX_LISTED {
            self.warnings.push(format!(
                "gateway `{}` lists more than {MAX_LISTED} servers; the rest are ignored",
                gateway.id
            ));
        }
        for server in listing.servers.into_iter().take(MAX_LISTED) {
            if check_id(&server.id).is_err() || check_url(&server.url).is_err() {
                self.warnings.push(format!(
                    "gateway `{}` lists an unusable server; skipped",
                    gateway.id
                ));
                continue;
            }
            // A gateway chooses URLs, so it gets no say in which credentials go there:
            // its own headers are sent only back to itself.
            let headers = if origin(&server.url) == home {
                gateway.headers.clone()
            } else {
                BTreeMap::new()
            };
            self.entries.push(Entry {
                id: server.id,
                source: format!("gateway:{}", gateway.id),
                description: server.description,
                target: Target::Http {
                    url: server.url,
                    headers,
                },
            });
        }
        Ok(())
    }

    /// What to type to reach `entry`: its id, unless another server has the same one.
    pub fn reference(&self, entry: &Entry) -> String {
        let shared = self.entries.iter().filter(|e| e.id == entry.id).count() > 1;
        match entry.source.strip_prefix("gateway:") {
            Some(gateway) if shared => format!("{gateway}/{}", entry.id),
            _ => entry.id.clone(),
        }
    }

    /// `name`, or `gateway/name` where several gateways list the same one.
    pub fn find(&self, name: &str) -> Result<&Entry, Error> {
        let (gateway, id) = match name.split_once('/') {
            Some((gateway, id)) => (Some(format!("gateway:{gateway}")), id),
            None => (None, name),
        };
        let found: Vec<&Entry> = self
            .entries
            .iter()
            .filter(|e| e.id == id && gateway.as_ref().is_none_or(|g| *g == e.source))
            .collect();
        match found.as_slice() {
            [] => Err(discovery(format!(
                "no MCP server `{name}`; see `aifx mcp list`"
            ))),
            [one] => Ok(one),
            // Configuration comes first in the list.
            [first, ..] if !first.source.starts_with("gateway:") => Ok(first),
            _ => Err(Error::new(
                Code::Conflict,
                format!("several gateways list `{id}`; use gateway/{id}"),
            )),
        }
    }
}

fn entry(item: &Item) -> Result<Entry, String> {
    let server: schema::Server = serde_json::from_value(item.spec.clone())
        .map_err(|e| format!("MCP server `{}`: {e}", item.id))?;
    let target = match (server.command, server.url) {
        (Some(command), _) => Target::Stdio {
            command,
            args: server.args.unwrap_or_default(),
            env: server.env.unwrap_or_default(),
        },
        (None, Some(url)) => Target::Http {
            url,
            headers: server.headers.unwrap_or_default(),
        },
        (None, None) => {
            return Err(format!(
                "MCP server `{}` has no `command` or `url`",
                item.id
            ));
        }
    };
    Ok(Entry {
        id: item.id.clone(),
        source: item.layer.name().to_string(),
        description: server.description.unwrap_or_default(),
        target,
    })
}

pub(super) fn expand_all(
    values: &BTreeMap<String, String>,
) -> Result<Vec<(String, String)>, Error> {
    values
        .iter()
        .map(|(k, v)| Ok((k.clone(), expand(v)?)))
        .collect()
}

impl Entry {
    /// Starts or reaches the server. Credentials are looked up only now.
    pub fn connect(&self, timeout: Duration) -> Result<Client, Error> {
        let connection = match &self.target {
            Target::Stdio { command, args, env } => {
                let env = expand_all(env)?.into_iter().collect();
                Connection::Stdio(Server::start(command, args, &env)?)
            }
            Target::Http { url, headers } => {
                Connection::Http(Http::new(url.clone(), expand_all(headers)?))
            }
        };
        Client::connect(connection, timeout)
            .map_err(|e| Error::new(e.code, format!("{}: {}", self.id, e.message)))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn credentials_must_be_references_only() {
        for ok in ["Bearer ${T}", "${keychain:t}", "session=${A}; id=${B}"] {
            assert!(only_references(ok), "{ok}");
        }
        for bad in [
            "Bearer sk-1 ${X}",
            "sk-1${X}",
            "plain",
            "${X",
            "key=abc ${X}",
        ] {
            assert!(!only_references(bad), "{bad}");
        }
    }
}
