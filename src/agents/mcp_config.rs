//! The MCP server lists inside each agent's own configuration files. Only the named
//! entry is touched; the rest of a file is kept as it was.

use std::fmt;
use std::marker::PhantomData;
use std::ops::Range;
use std::path::{Path, PathBuf};

use serde::de::{Deserialize, Deserializer, MapAccess, Visitor};
use serde_json::value::RawValue;
use serde_json::{Value, json};
use toml_edit::{Array, DocumentMut, Item, TableLike};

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

/// An agent's file, edited as text: only the bytes of the entry concerned change.
pub struct Document {
    format: Format,
    text: String,
}

/// The members of a JSON object, each value exactly as written.
struct Members<'a>(Vec<(String, &'a RawValue)>);

impl<'de: 'a, 'a> Deserialize<'de> for Members<'a> {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visit<'a>(PhantomData<&'a ()>);
        impl<'de: 'a, 'a> Visitor<'de> for Visit<'a> {
            type Value = Members<'a>;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("an object")
            }
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<Self::Value, A::Error> {
                let mut members = Vec::new();
                while let Some(member) = map.next_entry()? {
                    members.push(member);
                }
                Ok(Members(members))
            }
        }
        deserializer.deserialize_map(Visit(PhantomData))
    }
}

fn members(text: &str) -> Result<Members<'_>, String> {
    serde_json::from_str(text).map_err(|e| format!("not a JSON object (line {})", e.line()))
}

/// Where the value of the last `mcpServers` lies, which is the one that counts.
fn servers_span(text: &str) -> Result<Option<Range<usize>>, String> {
    let found = members(text)?.0;
    Ok(found
        .iter()
        .rev()
        .find(|(k, _)| k == "mcpServers")
        .map(|(_, raw)| {
            let start = raw.get().as_ptr() as usize - text.as_ptr() as usize;
            start..start + raw.get().len()
        }))
}

impl Document {
    pub fn parse(format: Format, text: Option<&str>) -> Result<Document, String> {
        let text = text.unwrap_or_default();
        let text = if format == Format::ClaudeJson && text.trim().is_empty() {
            "{}\n"
        } else {
            text
        };
        let document = Document {
            format,
            text: text.to_string(),
        };
        match format {
            Format::ClaudeJson => {
                if let Some(span) = servers_span(text)? {
                    members(&text[span]).map_err(|_| "`mcpServers` is not an object")?;
                }
            }
            Format::CodexToml => {
                let parsed = document.toml()?;
                if parsed
                    .get("mcp_servers")
                    .is_some_and(|i| !i.is_table_like())
                {
                    return Err("`mcp_servers` is not a table".into());
                }
            }
        }
        Ok(document)
    }

    fn toml(&self) -> Result<DocumentMut, String> {
        self.text.parse().map_err(|_| "not valid TOML".to_string())
    }

    pub fn get(&self, name: &str) -> Option<Value> {
        match self.format {
            Format::ClaudeJson => {
                let span = servers_span(&self.text).ok()??;
                let servers = members(&self.text[span]).ok()?.0;
                let (_, raw) = servers.iter().rev().find(|(k, _)| k == name)?;
                serde_json::from_str(raw.get()).ok()
            }
            Format::CodexToml => self
                .toml()
                .ok()?
                .get("mcp_servers")?
                .as_table_like()?
                .get(name)
                .map(to_json),
        }
    }

    /// Writes the entry, or says why the file cannot take it.
    pub fn set(&mut self, name: &str, entry: &Value) -> Result<(), String> {
        let before = self.text.clone();
        match self.format {
            Format::ClaudeJson => self.edit_json(name, Some(entry))?,
            Format::CodexToml => self.edit_toml(name, Some(entry)),
        }
        self.expect(name, Some(entry), before)
    }

    pub fn remove(&mut self, name: &str) -> Result<(), String> {
        let before = self.text.clone();
        match self.format {
            Format::ClaudeJson => self.edit_json(name, None)?,
            Format::CodexToml => self.edit_toml(name, None),
        }
        self.expect(name, None, before)
    }

    /// Never writes a result that does not read back as intended.
    fn expect(&mut self, name: &str, entry: Option<&Value>, before: String) -> Result<(), String> {
        let valid = Document::parse(self.format, Some(&self.text)).is_ok();
        if valid && self.get(name).as_ref() == entry {
            return Ok(());
        }
        self.text = before;
        Err(format!(
            "the entry `{name}` is written in a way aifx cannot edit"
        ))
    }

    fn edit_json(&mut self, name: &str, entry: Option<&Value>) -> Result<(), String> {
        let span = servers_span(&self.text)?;
        let current = span.clone().map_or("{}", |span| &self.text[span]);
        let mut lines: Vec<(String, String)> = members(current)?
            .0
            .into_iter()
            .map(|(k, v)| (k, v.get().to_string()))
            .collect();
        let at = lines.iter().position(|(k, _)| k == name);
        lines.retain(|(k, _)| k != name);
        if let Some(entry) = entry {
            let text = serde_json::to_string_pretty(entry).map_err(|e| e.to_string())?;
            let at = at.unwrap_or(lines.len()).min(lines.len());
            lines.insert(at, (name.to_string(), text.replace('\n', "\n    ")));
        }
        let block = if lines.is_empty() {
            "{}".to_string()
        } else {
            let lines: Vec<_> = lines
                .iter()
                .map(|(k, v)| format!("    {}: {v}", Value::from(k.as_str())))
                .collect();
            format!("{{\n{}\n  }}", lines.join(",\n"))
        };
        match span {
            Some(span) => self.text.replace_range(span, &block),
            None => {
                let end = self.text.rfind('}').ok_or("not a JSON object")?;
                let head = self.text[..end].trim_end();
                let comma = if head.ends_with('{') { "" } else { "," };
                self.text = format!(
                    "{head}{comma}\n  \"mcpServers\": {block}\n{}",
                    &self.text[end..]
                );
            }
        }
        Ok(())
    }

    /// Replaces the lines of `[mcp_servers.<name>]`. Comments around them stay.
    fn edit_toml(&mut self, name: &str, entry: Option<&Value>) {
        let eol = if self.text.contains("\r\n") {
            "\r\n"
        } else {
            "\n"
        };
        let block = entry.map(|entry| {
            let mut block = format!("[mcp_servers.{name}]{eol}");
            for (key, field) in entry.as_object().into_iter().flatten() {
                let value = match field {
                    Value::Array(items) => {
                        let items: Array = items.iter().filter_map(Value::as_str).collect();
                        toml_edit::value(items)
                    }
                    other => toml_edit::value(other.as_str().unwrap_or_default()),
                };
                block.push_str(&format!("{key} = {}{eol}", value.to_string().trim()));
            }
            block
        });

        let lines: Vec<&str> = self.text.split_inclusive('\n').collect();
        let headers = [
            format!("[mcp_servers.{name}]"),
            format!("[mcp_servers.\"{name}\"]"),
        ];
        let start = lines.iter().position(|line| {
            let line = line.split('#').next().unwrap_or_default().trim();
            headers.iter().any(|h| h == line)
        });
        let Some(start) = start else {
            if let Some(block) = block {
                if !self.text.is_empty() {
                    if !self.text.ends_with('\n') {
                        self.text.push_str(eol);
                    }
                    self.text.push_str(eol);
                }
                self.text.push_str(&block);
            }
            return;
        };

        // The table ends at its last line of content before the next header.
        let mut end = start + 1;
        for (i, line) in lines.iter().enumerate().skip(start + 1) {
            let complete = lines[start..i].concat().parse::<DocumentMut>().is_ok();
            let line = line.trim();
            if complete && line.starts_with('[') {
                break;
            }
            if !complete || !(line.is_empty() || line.starts_with('#')) {
                end = i + 1;
            }
        }
        let mut head = lines[..start].concat();
        let tail = lines[end..].concat();
        match block {
            Some(block) => head.push_str(&block),
            // Take back the blank line that set the table apart.
            None => {
                if let Some(shorter) = head.strip_suffix(eol)
                    && (shorter.is_empty() || shorter.ends_with('\n'))
                {
                    head.truncate(shorter.len());
                }
            }
        }
        self.text = head + &tail;
    }

    /// Whether nothing but an empty server list is left.
    pub fn is_empty(&self) -> bool {
        match self.format {
            Format::ClaudeJson => members(&self.text).is_ok_and(|root| {
                root.0.iter().all(|(k, v)| {
                    k == "mcpServers" && members(v.get()).is_ok_and(|m| m.0.is_empty())
                })
            }),
            Format::CodexToml => self.text.trim().is_empty(),
        }
    }

    pub fn text(&self) -> &str {
        &self.text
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
    fn only_the_entry_changes() {
        let entry = Format::CodexToml.entry("aifx", &["__mcp", "a"], &["T".into()]);
        for toml in [
            "# mine\nmodel = \"m\" # why\n\n[mcp_servers.theirs]\ncommand = \"x\"\n",
            "model = \"m\"\r\n",
        ] {
            let mut doc = Document::parse(Format::CodexToml, Some(toml)).unwrap();
            doc.set("a", &entry).unwrap();
            assert_eq!(doc.get("a").as_ref(), Some(&entry));
            assert!(doc.text().starts_with(toml), "{}", doc.text());
            doc.remove("a").unwrap();
            assert_eq!(doc.text(), toml);
        }

        // Comments written around the table stay.
        let toml = "model = \"m\"\n# note\n[mcp_servers.a]\ncommand = \"aifx\"\nargs = [\n  \"x\",\n]\n\n# next\n[other]\nk = 1\n";
        let mut doc = Document::parse(Format::CodexToml, Some(toml)).unwrap();
        doc.remove("a").unwrap();
        assert_eq!(
            doc.text(),
            "model = \"m\"\n# note\n\n# next\n[other]\nk = 1\n"
        );

        // A form that cannot be edited is left as it was.
        let inline = "mcp_servers = { b = { command = \"x\" } }\n";
        let mut doc = Document::parse(Format::CodexToml, Some(inline)).unwrap();
        assert!(doc.set("a", &entry).is_err());
        assert_eq!(doc.text(), inline);

        let json = "{\"big\": 123456789012345678901234567890, \"f\": 1.0715660000000001,\n \"mcpServers\": {\"theirs\": {\"n\": 2.50}}, \"big\": 1}";
        let mut doc = Document::parse(Format::ClaudeJson, Some(json)).unwrap();
        let entry = Format::ClaudeJson.entry("aifx", &["x"], &[]);
        doc.set("a", &entry).unwrap();
        assert_eq!(doc.get("a").as_ref(), Some(&entry));
        for kept in [
            "123456789012345678901234567890",
            "1.0715660000000001",
            "{\"n\": 2.50}",
            "\"big\": 1}",
        ] {
            assert!(doc.text().contains(kept), "{}", doc.text());
        }
        doc.remove("a").unwrap();
        assert!(!doc.is_empty());

        let mut doc = Document::parse(Format::ClaudeJson, None).unwrap();
        doc.set("a", &entry).unwrap();
        doc.remove("a").unwrap();
        assert!(doc.is_empty());
    }
}
