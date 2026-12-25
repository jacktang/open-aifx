use serde_json::{Value, json};

use super::{Io, context, layer_lines, layer_values, warn};
use crate::agents::AGENTS;
use crate::config::{Item, Resolved, load, merge};
use crate::exit::{Code, Error};

pub fn show(io: &mut Io) -> Result<(), Error> {
    let layers = load(&context()?)?;
    let resolved = merge(&layers);
    if io.json {
        return io.value(&json!({
            "config": resolved.document(),
            "layers": layer_values(&layers),
            "warnings": resolved.warnings,
        }));
    }
    warn(io, &resolved);
    for line in layer_lines(&layers) {
        io.line(format!("# {line}"))?;
    }
    let document = resolved.document();
    if document.as_object().is_some_and(|m| m.is_empty()) {
        return io.line("# no configuration");
    }
    let yaml = serde_yaml_ng::to_string(&document)
        .map_err(|e| Error::new(Code::Failure, e.to_string()))?;
    io.line(yaml.trim_end())
}

/// Parses and merges every layer, and renders the result for each agent.
pub fn validate(io: &mut Io) -> Result<(), Error> {
    let layers = load(&context()?)?;
    let resolved = merge(&layers);
    for agent in &AGENTS {
        render_settings(&resolved, agent)?;
    }
    if io.json {
        return io.value(&json!({
            "valid": true,
            "layers": layer_values(&layers),
            "warnings": resolved.warnings,
        }));
    }
    warn(io, &resolved);
    for line in layer_lines(&layers) {
        io.line(line)?;
    }
    io.line("configuration is valid")
}

fn render_settings(resolved: &Resolved, agent: &crate::agents::Agent) -> Result<(), Error> {
    let settings = resolved.below(&["agents", agent.id, "settings"]);
    agent.render(None, &settings).map(drop)
}

pub fn explain(io: &mut Io, key: Option<&str>) -> Result<(), Error> {
    let resolved = merge(&load(&context()?)?);
    let wanted = |name: &str| {
        key.is_none_or(|k| {
            name == k
                || name
                    .strip_prefix(k)
                    .is_some_and(|rest| rest.starts_with('.'))
        })
    };

    let mut rows: Vec<(String, Value, String, String, Vec<&str>)> = resolved
        .values
        .iter()
        .map(|(path, leaf)| {
            (
                path.join("."),
                leaf.value.clone(),
                leaf.layer.name().to_string(),
                leaf.source.clone(),
                leaf.overrides.iter().map(|k| k.name()).collect(),
            )
        })
        .collect();
    let lists: [(&str, &[Item]); 3] = [
        ("plugins", &resolved.plugins),
        ("skills", &resolved.skills),
        ("mcp.servers", &resolved.servers),
    ];
    for (prefix, items) in lists {
        rows.extend(items.iter().map(|i| {
            (
                format!("{prefix}.{}", i.id),
                i.spec.clone(),
                i.layer.name().to_string(),
                i.source.clone(),
                Vec::new(),
            )
        }));
    }
    rows.retain(|r| wanted(&r.0));
    if let Some(key) = key.filter(|_| rows.is_empty()) {
        return Err(Error::new(Code::NotFound, format!("`{key}` is not set")));
    }

    if io.json {
        let values: Value = rows
            .iter()
            .map(|(key, value, layer, source, overrides)| {
                json!({"key": key, "value": value, "layer": layer, "source": source, "overrides": overrides})
            })
            .collect();
        return io.value(&json!({"values": values, "warnings": resolved.warnings}));
    }
    warn(io, &resolved);
    for (key, value, layer, source, overrides) in rows {
        let replaced = if overrides.is_empty() {
            String::new()
        } else {
            format!(", overrides {}", overrides.join(", "))
        };
        io.line(format!("{key} = {value}  [{layer}{replaced}] {source}"))?;
    }
    Ok(())
}
