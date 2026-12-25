//! Turns declared ids into exact packages, following dependencies.

use std::collections::{BTreeMap, VecDeque};

use semver::{Version, VersionReq};

use super::lock::{Lock, Locked};
use super::manifest::{Dependency, Kind, PluginManifest, SkillManifest, check_id};
use super::market::{Fresh, Market, Origin};
use super::payload::Payload;
use crate::config::{bare, config_error};
use crate::exit::{Code, Error};
use crate::paths::Dirs;

#[derive(Debug, Clone)]
pub struct Request {
    pub kind: Kind,
    /// `name` or `marketplace/name`.
    pub id: String,
    pub version: Option<String>,
}

pub struct Package {
    pub locked: Locked,
    pub payload: Payload,
    pub permissions: Vec<String>,
    pub description: String,
}

#[derive(Default)]
pub struct Resolution {
    pub packages: Vec<Package>,
}

impl Resolution {
    /// Lock entries in a stable order.
    pub fn lock(&self) -> Lock {
        let mut lock = Lock {
            packages: self.packages.iter().map(|p| p.locked.clone()).collect(),
            ..Lock::default()
        };
        lock.packages
            .sort_by(|a, b| (a.kind, &a.id).cmp(&(b.kind, &b.id)));
        lock
    }

    pub fn skills(&self) -> impl Iterator<Item = &Package> {
        self.packages
            .iter()
            .filter(|p| p.locked.kind == Kind::Skill)
    }
}

struct Resolver<'a> {
    dirs: &'a Dirs,
    markets: &'a BTreeMap<String, Origin>,
    /// Earlier choices, tried first. Entries of the first lock win.
    locks: &'a [&'a Lock],
    fresh: &'a Fresh,
    opened: BTreeMap<(String, Option<String>), Market>,
}

/// `locks` pin versions; anything they do not cover comes from the newest cached catalog.
pub fn resolve(
    dirs: &Dirs,
    markets: &BTreeMap<String, Origin>,
    locks: &[&Lock],
    requests: &[Request],
    fresh: &Fresh,
) -> Result<Resolution, Error> {
    let mut resolver = Resolver {
        dirs,
        markets,
        locks,
        fresh,
        opened: BTreeMap::new(),
    };
    let mut queue: VecDeque<(Request, Option<String>)> =
        requests.iter().map(|r| (r.clone(), None)).collect();
    let mut done = Resolution::default();
    let mut conflicts = Vec::new();

    while let Some((request, preferred)) = queue.pop_front() {
        let name = bare(&request.id);
        check_id(name)?;
        let market = request
            .id
            .strip_suffix(name)
            .map(|m| m.trim_end_matches('/'));
        let market = market.filter(|m| !m.is_empty());
        let wanted = requirement(&request)?;

        let chosen = done
            .packages
            .iter()
            .find(|p| p.locked.kind == request.kind && p.locked.id == name);
        if let Some(chosen) = chosen {
            let other = market.is_some_and(|m| m != chosen.locked.marketplace);
            if other || !wanted.matches(&chosen.locked.version) {
                return Err(conflict(
                    &request,
                    &chosen.locked.version,
                    &chosen.locked.marketplace,
                ));
            }
            continue;
        }

        let (package, dependencies) = resolver.one(&request, name, market, preferred, &wanted)?;
        for (kind, dependency) in dependencies.requires {
            let request = Request {
                kind,
                id: dependency.id,
                version: dependency.version,
            };
            queue.push_back((request, Some(package.locked.marketplace.clone())));
        }
        conflicts.extend(
            dependencies
                .conflicts
                .into_iter()
                .map(|c| (name.to_string(), c)),
        );
        done.packages.push(package);
    }

    for (by, id) in conflicts {
        if done
            .packages
            .iter()
            .any(|p| p.locked.kind == Kind::Plugin && p.locked.id == id)
        {
            return Err(Error::new(
                Code::Conflict,
                format!("plugin `{by}` conflicts with plugin `{id}`"),
            ));
        }
    }
    Ok(done)
}

fn requirement(request: &Request) -> Result<VersionReq, Error> {
    let text = request.version.as_deref().unwrap_or("*");
    // A bare `1.2.3` means that version, not "compatible with".
    let parsed = match Version::parse(text) {
        Ok(_) => VersionReq::parse(&format!("={text}")),
        Err(_) => VersionReq::parse(text),
    };
    parsed.map_err(|e| config_error(&request.id, format!("bad version `{text}`: {e}")))
}

fn conflict(request: &Request, have: &Version, market: &str) -> Error {
    Error::new(
        Code::Conflict,
        format!(
            "{} `{}` {} is needed, but {have} from {market} is already selected",
            request.kind.name(),
            request.id,
            request.version.as_deref().unwrap_or("(any version)")
        ),
    )
}

#[derive(Default)]
struct Needs {
    requires: Vec<(Kind, Dependency)>,
    conflicts: Vec<String>,
}

impl Resolver<'_> {
    fn open(&mut self, name: &str, origin: &Origin, rev: Option<&str>) -> Result<&Market, Error> {
        let rev = rev.or_else(|| match origin {
            Origin::Git(url) => self.fresh.get(url).map(String::as_str),
            Origin::Path(_) => None,
        });
        let key = (origin.show(), rev.map(str::to_string));
        if !self.opened.contains_key(&key) {
            let market = Market::open(self.dirs, name, origin, rev, false)?;
            self.opened.insert(key.clone(), market);
        }
        Ok(&self.opened[&key])
    }

    fn one(
        &mut self,
        request: &Request,
        name: &str,
        market: Option<&str>,
        preferred: Option<String>,
        wanted: &VersionReq,
    ) -> Result<(Package, Needs), Error> {
        let kind = request.kind;
        let locked = self
            .locks
            .iter()
            .filter_map(|lock| lock.get(kind, name))
            .find(|l| wanted.matches(&l.version) && market.is_none_or(|m| m == l.marketplace))
            .cloned();
        if let Some(locked) = locked {
            let store = self.dirs.data.join("packages");
            let payload = match Payload::stored(&store, &locked.checksum) {
                Some(payload) => payload,
                None => {
                    let market =
                        self.open(&locked.marketplace, &locked.source, locked.rev.as_deref())?;
                    let payload = market.payload(&locked.path)?;
                    if payload.checksum() != locked.checksum {
                        return Err(Error::new(
                            Code::Conflict,
                            format!(
                                "{} `{name}` no longer matches its locked checksum; run `aifx {} update {name}`",
                                kind.name(),
                                kind.name()
                            ),
                        ));
                    }
                    payload
                }
            };
            return package(locked, payload);
        }

        let mut found = Vec::new();
        for (market_name, origin) in self.markets {
            if market.is_some_and(|m| m != market_name) {
                continue;
            }
            let opened = self.open(market_name, origin, None)?;
            if let Some(listing) = opened.listings(kind).iter().find(|l| l.id == name) {
                found.push((
                    market_name.clone(),
                    origin.clone(),
                    opened.rev.clone(),
                    listing.clone(),
                ));
            }
        }
        // A dependency comes from the marketplace of whatever needs it, if it is there.
        if let Some(preferred) = preferred.filter(|p| found.iter().any(|f| &f.0 == p)) {
            found.retain(|f| f.0 == preferred);
        }
        let (market_name, origin, rev, listing) = match found.len() {
            1 => found.remove(0),
            0 => {
                return Err(Error::new(
                    Code::NotFound,
                    format!("no marketplace has the {} `{}`", kind.name(), request.id),
                ));
            }
            _ => {
                let names: Vec<_> = found.iter().map(|f| format!("{}/{name}", f.0)).collect();
                return Err(Error::new(
                    Code::Conflict,
                    format!("`{name}` is ambiguous; use one of: {}", names.join(", ")),
                ));
            }
        };
        if !wanted.matches(&listing.version) {
            return Err(Error::new(
                Code::NotFound,
                format!(
                    "{market_name} offers {name} {}, not {}",
                    listing.version,
                    request.version.as_deref().unwrap_or("*")
                ),
            ));
        }
        let payload = self
            .open(&market_name, &origin, rev.as_deref())?
            .payload(&listing.path)?;
        let locked = Locked {
            kind,
            id: name.to_string(),
            version: listing.version.clone(),
            marketplace: market_name,
            source: origin,
            rev,
            path: listing.path.clone(),
            checksum: payload.checksum(),
            agents: listing.agents.clone(),
        };
        package(locked, payload)
    }
}

/// Reads and checks the manifest inside a package.
fn package(mut locked: Locked, payload: Payload) -> Result<(Package, Needs), Error> {
    let what = format!(
        "{} {}/{}",
        locked.kind.name(),
        locked.marketplace,
        locked.id
    );
    let file = |name: &str| {
        payload
            .get(name)
            .ok_or_else(|| config_error(&what, format!("{name} is missing")))
    };
    let matches = |id: &str, version: &Version| {
        (id == locked.id && *version == locked.version)
            .then_some(())
            .ok_or_else(|| config_error(&what, "id or version differs from the catalog"))
    };
    let mut needs = Needs::default();
    let (permissions, description) = match locked.kind {
        Kind::Skill => {
            let m: SkillManifest = serde_yaml_ng::from_slice(&file("skill.yaml")?.data)
                .map_err(|e| config_error(&what, e))?;
            matches(&m.id, &m.version)?;
            let entry = m.entry.as_deref().unwrap_or("SKILL.md");
            if entry != "SKILL.md" {
                return Err(config_error(
                    &what,
                    "`entry` must be SKILL.md, which agents look for",
                ));
            }
            check_skill_md(&file(entry)?.data, &what)?;
            if !m.agents.is_empty() {
                locked.agents = m.agents;
            }
            needs.requires = m
                .dependencies
                .into_iter()
                .map(|d| (Kind::Skill, d))
                .collect();
            (m.permissions, m.description)
        }
        Kind::Plugin => {
            let m: PluginManifest = serde_yaml_ng::from_slice(&file("plugin.yaml")?.data)
                .map_err(|e| config_error(&what, e))?;
            matches(&m.id, &m.version)?;
            if m.mcp.is_some() {
                return Err(config_error(
                    &what,
                    "it declares MCP servers, which this version of aifx cannot install yet",
                ));
            }
            let skills = m.skills.into_iter().map(|d| (Kind::Skill, d));
            let plugins = m.dependencies.into_iter().map(|d| (Kind::Plugin, d));
            needs.requires = skills.chain(plugins).collect();
            needs.conflicts = m.conflicts;
            (m.permissions, m.description)
        }
    };
    let package = Package {
        locked,
        payload,
        permissions,
        description,
    };
    Ok((package, needs))
}

/// Codex requires `name` and `description` in the frontmatter.
fn check_skill_md(data: &[u8], what: &str) -> Result<(), Error> {
    let text =
        std::str::from_utf8(data).map_err(|_| config_error(what, "SKILL.md is not UTF-8"))?;
    let front = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"))
        .and_then(|(front, _)| serde_yaml_ng::from_str::<serde_json::Value>(front).ok());
    let has = |key: &str| {
        front
            .as_ref()
            .and_then(|f| f.get(key))
            .and_then(|v| v.as_str())
            .is_some_and(|v| !v.is_empty())
    };
    if !has("name") || !has("description") {
        return Err(config_error(
            what,
            "SKILL.md needs frontmatter with `name` and `description`",
        ));
    }
    Ok(())
}
