//! Combines layers (spec §7.2) and remembers where every value came from.

use std::collections::BTreeMap;

use serde::Serialize;
use serde_json::{Map, Value};

use super::load::{Kind, Layer};
use crate::agents;

#[derive(Debug, Clone, Serialize)]
pub struct Leaf {
    pub value: Value,
    pub layer: Kind,
    pub source: String,
    /// Lower layers whose value this one replaced.
    pub overrides: Vec<Kind>,
}

#[derive(Debug, Clone, Serialize)]
pub struct Item {
    pub id: String,
    pub spec: Value,
    pub layer: Kind,
    pub source: String,
    /// A shared layer declares it, so it cannot be disabled.
    #[serde(skip)]
    shared: bool,
}

#[derive(Debug, Default)]
pub struct Resolved {
    /// Scalar and map settings, keyed by their path segments.
    pub values: BTreeMap<Vec<String>, Leaf>,
    pub plugins: Vec<Item>,
    pub skills: Vec<Item>,
    pub servers: Vec<Item>,
    pub gateways: Vec<Item>,
    /// Marketplaces declared by layers, by name.
    pub marketplaces: BTreeMap<String, (Kind, crate::packages::Origin)>,
    pub warnings: Vec<String>,
}

impl Resolved {
    pub fn get(&self, path: &[&str]) -> Option<&Value> {
        let key: Vec<String> = path.iter().map(|s| s.to_string()).collect();
        self.values.get(&key).map(|leaf| &leaf.value)
    }

    /// The leaves below `prefix`, with the prefix removed from their paths.
    pub fn below(&self, prefix: &[&str]) -> Vec<(Vec<String>, Value)> {
        self.values
            .iter()
            .filter(|(k, _)| k.len() > prefix.len() && k.iter().zip(prefix).all(|(a, b)| a == b))
            .map(|(k, leaf)| (k[prefix.len()..].to_vec(), leaf.value.clone()))
            .collect()
    }

    /// The effective configuration as one document.
    pub fn document(&self) -> Value {
        let mut root = nest(
            self.values
                .iter()
                .map(|(k, leaf)| (k.clone(), leaf.value.clone())),
        );
        let specs = |items: &[Item]| -> Value { items.iter().map(|i| i.spec.clone()).collect() };
        for (key, items) in [("plugins", &self.plugins), ("skills", &self.skills)] {
            if !items.is_empty() {
                root.insert(key.into(), specs(items));
            }
        }
        let mut mcp = Map::new();
        for (key, items) in [("servers", &self.servers), ("gateways", &self.gateways)] {
            if !items.is_empty() {
                mcp.insert(key.into(), specs(items));
            }
        }
        if !mcp.is_empty() {
            root.insert("mcp".into(), mcp.into());
        }
        root.into()
    }

    fn set(&mut self, path: Vec<String>, value: Value, layer: &Layer) {
        if let Value::Object(map) = value {
            for (key, value) in map {
                let mut path = path.clone();
                path.push(key);
                self.set(path, value, layer);
            }
            return;
        }
        // A value replaces a map at the same path, and the other way round.
        let mut overrides = Vec::new();
        self.values.retain(|k, old| {
            let conflicts = k.starts_with(&path) || path.starts_with(k);
            if conflicts {
                overrides.extend(old.overrides.iter().copied());
                overrides.push(old.layer);
            }
            !conflicts
        });
        self.values.insert(
            path,
            Leaf {
                value,
                layer: layer.kind,
                source: layer.source.clone(),
                overrides,
            },
        );
    }
}

/// Rebuilds nested maps from path segments.
pub fn nest(leaves: impl Iterator<Item = (Vec<String>, Value)>) -> Map<String, Value> {
    fn insert(map: &mut Map<String, Value>, path: &[String], value: Value) {
        match path {
            [] => {}
            [last] => {
                map.insert(last.clone(), value);
            }
            [first, rest @ ..] => {
                let child = map
                    .entry(first.clone())
                    .or_insert_with(|| Map::new().into());
                if let Value::Object(child) = child {
                    insert(child, rest, value);
                }
            }
        }
    }
    let mut root = Map::new();
    for (path, value) in leaves {
        insert(&mut root, &path, value);
    }
    root
}

pub fn merge<'a>(layers: impl IntoIterator<Item = &'a Layer>) -> Resolved {
    let mut out = Resolved::default();
    for layer in layers {
        let doc = &layer.doc;
        for (name, origin) in &doc.marketplaces {
            out.marketplaces
                .insert(name.clone(), (layer.kind, origin.clone()));
        }
        let path = |parts: &[&str]| parts.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        for (name, agent) in &doc.agents {
            // Aliases such as `claude-code` share one entry.
            let id = agents::find(name).map_or(name.as_str(), |a| a.id);
            if let Some(v) = agent.enabled {
                out.set(path(&["agents", id, "enabled"]), v.into(), layer);
            }
            if let Some(v) = &agent.model {
                out.set(path(&["agents", id, "model"]), v.clone().into(), layer);
            }
            if let Some(v) = &agent.min_version {
                out.set(
                    path(&["agents", id, "min_version"]),
                    v.clone().into(),
                    layer,
                );
            }
            for (key, value) in &agent.settings {
                out.set(path(&["agents", id, "settings", key]), value.clone(), layer);
            }
        }
        if let Some(persona) = &doc.persona {
            out.set(path(&["persona"]), persona.clone().into(), layer);
        }
        match doc.telemetry.enabled {
            // Opting in is for the user or the organization, not for a repository.
            Some(true) if matches!(layer.kind, Kind::Repository | Kind::Directory) => {
                out.warnings.push(format!(
                    "{}: a project cannot enable telemetry; ignored",
                    layer.source
                ));
            }
            Some(v) => out.set(path(&["telemetry", "enabled"]), v.into(), layer),
            None => {}
        }

        for p in &doc.plugins {
            let spec = serde_json::to_value(p).unwrap_or_default();
            apply(
                &mut out.plugins,
                &mut out.warnings,
                layer,
                &p.id,
                spec,
                p.disabled,
                true,
            );
        }
        for s in &doc.skills {
            let spec = serde_json::to_value(s).unwrap_or_default();
            apply(
                &mut out.skills,
                &mut out.warnings,
                layer,
                &s.id,
                spec,
                s.disabled,
                false,
            );
        }
        for s in &doc.mcp.servers {
            let spec = serde_json::to_value(s).unwrap_or_default();
            // A new definition replaces the old one whole. Merging fields would let one
            // layer send another layer's credentials somewhere else.
            if s.command.is_some() || s.url.is_some() {
                out.servers.retain(|i| i.id != s.id);
            }
            apply(
                &mut out.servers,
                &mut out.warnings,
                layer,
                &s.id,
                spec,
                s.disabled,
                false,
            );
        }
        for g in &doc.mcp.gateways {
            let spec = serde_json::to_value(g).unwrap_or_default();
            out.gateways.retain(|i| i.id != g.id);
            apply(
                &mut out.gateways,
                &mut out.warnings,
                layer,
                &g.id,
                spec,
                false,
                false,
            );
        }
    }
    out
}

/// The package name without its marketplace.
pub fn bare(id: &str) -> &str {
    id.rsplit('/').next().unwrap_or(id)
}

/// Adds, updates or (with `disabled`) removes one list item.
fn apply(
    items: &mut Vec<Item>,
    warnings: &mut Vec<String>,
    layer: &Layer,
    id: &str,
    spec: Value,
    disabled: bool,
    protected: bool,
) {
    // `market/name` and `name` are the same package, installed under `name`.
    let found = items.iter().position(|i| bare(&i.id) == bare(id));
    if disabled {
        match found {
            Some(i) if protected && items[i].shared => warnings.push(format!(
                "{}: plugin `{id}` comes from a shared layer and cannot be disabled",
                layer.source
            )),
            Some(i) => {
                items.remove(i);
            }
            None => {}
        }
        return;
    }
    match found {
        Some(i) => {
            let item = &mut items[i];
            if let (Value::Object(old), Value::Object(new)) = (&mut item.spec, spec) {
                old.extend(new);
            }
            item.layer = layer.kind;
            item.source = layer.source.clone();
            item.shared |= layer.kind.is_shared();
        }
        None => items.push(Item {
            id: id.to_string(),
            spec,
            layer: layer.kind,
            source: layer.source.clone(),
            shared: layer.kind.is_shared(),
        }),
    }
}
