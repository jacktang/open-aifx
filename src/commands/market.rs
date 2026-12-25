//! `marketplace` commands.

use std::path::Path;

use serde_json::{Value, json};

use super::package::refresh;
use super::workspace::Workspace;
use super::{Io, context};
use crate::exit::{Code, Error};
use crate::fsutil::Transaction;
use crate::packages::{Kind, Market, Origin, Registry, check_id};

/// An existing directory is used in place; anything else is a Git URL.
fn origin(location: &str) -> Result<Origin, Error> {
    let path = Path::new(location);
    if !location.contains("://") && path.is_dir() {
        let path = path
            .canonicalize()
            .map_err(|e| Error::new(Code::Failure, format!("{location}: {e}")))?;
        return Ok(Origin::Path(path));
    }
    if location.contains("://")
        && location.split("://").nth(1).is_some_and(|rest| {
            rest.split('/')
                .next()
                .is_some_and(|host| host.contains(':') && host.contains('@'))
        })
    {
        return Err(Error::new(
            Code::Usage,
            "do not put a password in the URL; use a Git credential helper or SSH",
        ));
    }
    Ok(Origin::Git(location.to_string()))
}

fn save(workspace: &Workspace, registry: &Registry) -> Result<(), Error> {
    let text =
        serde_yaml_ng::to_string(registry).map_err(|e| Error::new(Code::Failure, e.to_string()))?;
    let mut tx = Transaction::begin(&workspace.ctx.dirs.state)?;
    tx.write(&Registry::path(&workspace.ctx.dirs), text.as_bytes(), 0o600)?;
    Ok(tx.commit()?)
}

fn summary(market: &Market) -> Value {
    json!({
        "name": market.name,
        "source": market.origin.show(),
        "rev": market.rev,
        "skills": market.listings(Kind::Skill).len(),
        "plugins": market.listings(Kind::Plugin).len(),
    })
}

fn print(io: &mut Io, verb: &str, markets: &[Market]) -> Result<(), Error> {
    if io.json {
        let list: Vec<Value> = markets.iter().map(summary).collect();
        return io.value(&json!({"marketplaces": list}));
    }
    for m in markets {
        io.line(format!(
            "{verb} {}: {} skill(s), {} plugin(s) from {}",
            m.name,
            m.listings(Kind::Skill).len(),
            m.listings(Kind::Plugin).len(),
            m.origin.show()
        ))?;
    }
    Ok(())
}

pub fn market_add(io: &mut Io, name: &str, location: &str) -> Result<(), Error> {
    check_id(name)?;
    let workspace = Workspace::load(context()?)?;
    let origin = origin(location)?;
    let mut registry = Registry::load(&workspace.ctx.dirs)?;
    if registry
        .marketplaces
        .get(name)
        .is_some_and(|o| *o != origin)
    {
        return Err(Error::new(
            Code::Conflict,
            format!("marketplace `{name}` already exists; remove it first"),
        ));
    }
    // Fetching and reading the catalog first means a bad source is never recorded.
    let market = Market::open(&workspace.ctx.dirs, name, &origin, None, true)?;
    market.record(&workspace.ctx.dirs)?;
    registry.marketplaces.insert(name.to_string(), origin);
    save(&workspace, &registry)?;
    print(io, "added", &[market])
}

pub fn market_list(io: &mut Io) -> Result<(), Error> {
    let workspace = Workspace::load(context()?)?;
    let markets = workspace.markets(true)?;
    if io.json {
        let list: Vec<Value> = markets
            .iter()
            .map(|(name, origin)| json!({"name": name, "source": origin.show()}))
            .collect();
        return io.value(&json!({"marketplaces": list}));
    }
    if markets.is_empty() {
        return io.line("no marketplaces; add one with `aifx marketplace add <name> <location>`");
    }
    for (name, origin) in markets {
        io.line(format!("{name:<20} {}", origin.show()))?;
    }
    Ok(())
}

pub fn market_update(io: &mut Io, name: Option<&str>) -> Result<(), Error> {
    let workspace = Workspace::load(context()?)?;
    let markets = workspace.markets(true)?;
    if let Some(name) = name.filter(|n| !markets.contains_key(*n)) {
        return Err(Error::new(
            Code::NotFound,
            format!("no marketplace `{name}`"),
        ));
    }
    let updated = refresh(&workspace, &markets, name)?;
    for market in &updated {
        market.record(&workspace.ctx.dirs)?;
    }
    print(io, "updated", &updated)
}

pub fn market_remove(io: &mut Io, name: &str) -> Result<(), Error> {
    let workspace = Workspace::load(context()?)?;
    let mut registry = Registry::load(&workspace.ctx.dirs)?;
    if registry.marketplaces.remove(name).is_none() {
        return Err(Error::new(
            Code::NotFound,
            format!("no marketplace `{name}` was added with aifx"),
        ));
    }
    save(&workspace, &registry)?;
    if io.json {
        return io.value(&json!({"removed": name}));
    }
    io.line(format!("removed {name}"))
}
