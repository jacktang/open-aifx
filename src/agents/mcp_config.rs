//! The MCP server lists inside each agent's own configuration files. Only the named
//! entry is touched; the rest of a file is kept as it was.

use std::path::{Path, PathBuf};

use serde_json::{Map, Value, json};
use toml_edit::{Array, DocumentMut, Item, Table, TableLike, value};

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Format {
    /// `{"mcpServers": {...}}`, as in `~/.claude.json` and `.mcp.json`.
    ClaudeJson,
    /// `[mcp_servers.<name>]`, as in `config.toml`.
    CodexToml,
}

impl Format {
    /// The entry that runs `command args` under this agent. `env` names the variables
    /// the server needs; Codex passes on only those it is told about.
    pub fn entry(self, command: &str, args: &[&str], env: &[String]) -> Value {
        match self {
            Format::ClaudeJson => json!({"type": "stdio", "command": command, "args": args}),
            Format::CodexToml => json!({"command": command, "args": args, "env_vars": env}),
        }
    }

    /// Agents restrict server names; aifx uses the server's id or nothing.
    pub fn accepts(self, name: &str) -> bool {
        name.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    }
}

pub enum Document {
    Json(Map<String, Value>),
    Toml(Box<DocumentMut>),
}

impl Document {
    pub fn parse(format: Format, text: Option<&str>) -> Result<Document, String> {
        let text = text.filter(|t| !t.trim().is_empty());
        match format {
            Format::ClaudeJson => {
                let root = match text {
                    None => Map::new(),
                    Some(text) => match serde_json::from_str(text) {
                        Ok(Value::Object(map)) => map,
                        Ok(_) => return Err("not a JSON object".into()),
                        Err(e) => return Err(format!("not valid JSON (line {})", e.line())),
                    },
                };
                if root.get("mcpServers").is_some_and(|v| !v.is_object()) {
                    return Err("`mcpServers` is not an object".into());
                }
                Ok(Document::Json(root))
            }
            Format::CodexToml => {
                let doc: DocumentMut = text
                    .unwrap_or_default()
                    .parse()
                    .map_err(|_| "not valid TOML".to_string())?;
                if doc.get("mcp_servers").is_some_and(|i| !i.is_table_like()) {
                    return Err("`mcp_servers` is not a table".into());
                }
                Ok(Document::Toml(Box::new(doc)))
            }
        }
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        match self {
            Document::Json(root) => root.get("mcpServers")?.get(name).cloned(),
            Document::Toml(doc) => doc
                .get("mcp_servers")?
                .as_table_like()?
                .get(name)
                .map(to_json),
        }
    }

    pub fn set(&mut self, name: &str, entry: &Value) {
        match self {
            Document::Json(root) => {
                let servers = root
                    .entry("mcpServers")
                    .or_insert_with(|| Value::Object(Map::new()));
                if let Value::Object(servers) = servers {
                    servers.insert(name.to_string(), entry.clone());
                }
            }
            Document::Toml(doc) => {
                let servers = doc.entry("mcp_servers").or_insert_with(|| {
                    let mut table = Table::new();
                    table.set_implicit(true);
                    Item::Table(table)
                });
                let Some(servers) = servers.as_table_like_mut() else {
                    return;
                };
                let mut table = Table::new();
                for (key, field) in entry.as_object().into_iter().flatten() {
                    match field {
                        Value::String(s) => table[key.as_str()] = value(s.as_str()),
                        Value::Array(items) => {
                            let items: Array = items.iter().filter_map(Value::as_str).collect();
                            table[key.as_str()] = value(items);
                        }
                        _ => {}
                    }
                }
                servers.insert(name, Item::Table(table));
            }
        }
    }

    pub fn remove(&mut self, name: &str) {
        match self {
            Document::Json(root) => {
                if let Some(Value::Object(servers)) = root.get_mut("mcpServers") {
                    servers.shift_remove(name);
                }
            }
            Document::Toml(doc) => {
                if let Some(servers) = doc.get_mut("mcp_servers").and_then(Item::as_table_like_mut)
                {
                    servers.remove(name);
                }
            }
        }
    }

    /// Whether nothing but an empty server list is left.
    pub fn is_empty(&self) -> bool {
        match self {
            Document::Json(root) => root
                .iter()
                .all(|(k, v)| k == "mcpServers" && v.as_object().is_some_and(Map::is_empty)),
            Document::Toml(doc) => doc.to_string().trim().is_empty(),
        }
    }

    pub fn text(&self) -> String {
        match self {
            Document::Json(root) => {
                let mut text = serde_json::to_string_pretty(root).unwrap_or_default();
                text.push('\n');
                text
            }
            Document::Toml(doc) => doc.to_string(),
        }
    }
}

fn to_json(item: &Item) -> Value {
    fn table(table: &dyn TableLike) -> Value {
        Value::Object(
            table
                .iter()
                .map(|(k, v)| (k.to_string(), to_json(v)))
                .collect(),
        )
    }
    fn scalar(v: &toml_edit::Value) -> Value {
        use toml_edit::Value as T;
        match v {
            T::String(s) => s.value().as_str().into(),
            T::Integer(n) => (*n.value()).into(),
            T::Float(n) => (*n.value()).into(),
            T::Boolean(b) => (*b.value()).into(),
            T::Datetime(d) => d.value().to_string().into(),
            T::Array(a) => a.iter().map(scalar).collect::<Vec<_>>().into(),
            T::InlineTable(t) => table(t),
        }
    }
    match item {
        Item::Value(v) => scalar(v),
        other => other.as_table_like().map_or(Value::Null, table),
    }
}

/// The file in `base` that holds an agent's servers: the home directory, or a project.
pub fn file(agent: &str, base: &Path, project: bool) -> Option<(PathBuf, Format)> {
    let moved = |variable: &str| {
        std::env::var_os(variable)
            .map(PathBuf::from)
            .filter(|p| !project && p.is_absolute())
    };
    match agent {
        "claude" if project => Some((base.join(".mcp.json"), Format::ClaudeJson)),
        "claude" => Some((
            moved("CLAUDE_CONFIG_DIR")
                .unwrap_or_else(|| base.to_path_buf())
                .join(".claude.json"),
            Format::ClaudeJson,
        )),
        "codex" => Some((
            moved("CODEX_HOME")
                .unwrap_or_else(|| base.join(".codex"))
                .join("config.toml"),
            Format::CodexToml,
        )),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn other_content_survives_an_edit() {
        let toml = "# mine\nmodel = \"m\" # why\n\n[mcp_servers.theirs]\ncommand = \"x\"\n";
        let mut doc = Document::parse(Format::CodexToml, Some(toml)).unwrap();
        let entry = Format::CodexToml.entry("aifx", &["__mcp", "a"], &["T".into()]);
        doc.set("a", &entry);
        assert_eq!(doc.get("a"), Some(entry));
        assert!(doc.text().starts_with(toml), "{}", doc.text());
        doc.remove("a");
        assert_eq!(doc.text(), toml);

        let json = r#"{"z": 1, "mcpServers": {"theirs": {"command": "x"}}, "a": 2}"#;
        let mut doc = Document::parse(Format::ClaudeJson, Some(json)).unwrap();
        doc.set("a", &Format::ClaudeJson.entry("aifx", &[], &[]));
        doc.remove("a");
        let text = doc.text();
        assert!(text.find("\"z\"").unwrap() < text.find("\"a\"").unwrap());
        assert!(!doc.is_empty());
    }
}
