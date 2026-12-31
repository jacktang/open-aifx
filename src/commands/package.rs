//! `skill` and `plugin` commands.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::Serialize;
use serde_json::{Value, json};

use super::workspace::{Plan, Renew, Workspace, home_is_project, same_dir, same_name, write_lock};
use super::{Io, context};
use crate::config::{self, PACKAGES, TrustStore, bare, config_error, merge};
use crate::exit::{Code, Error};
use crate::fsutil::{Transaction, sha256};
use crate::packages::{Fresh, Kind, Lock, Market, Origin, Package, Request, resolve, rev_file};

#[derive(Debug, Clone, Copy, PartialEq, Eq, clap::ValueEnum)]
pub enum Scope {
    /// Your own configuration, applied everywhere
    User,
    /// This project's `.aifx/`, shared through version control
    Project,
}

pub struct Options {
    pub scope: Option<Scope>,
    pub dry_run: bool,
    pub trust: bool,
}

#[derive(Serialize)]
struct PackagesFile {
    version: u32,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    plugins: Vec<crate::config::schema::Package>,
    #[serde(skip_serializing_if = "Vec::is_empty")]
    skills: Vec<crate::config::schema::Package>,
    #[serde(skip_serializing_if = "McpSection::is_empty")]
    mcp: McpSection,
}

#[derive(Default, Serialize)]
pub(super) struct McpSection {
    pub servers: Vec<crate::config::schema::Server>,
}

impl McpSection {
    fn is_empty(&self) -> bool {
        self.servers.is_empty()
    }
}

/// The `packages.yaml` of one scope, which aifx owns.
pub(super) struct Declarations {
    scope: Scope,
    pub path: PathBuf,
    file: PackagesFile,
}

impl Declarations {
    pub fn open(workspace: &Workspace, scope: Scope) -> Result<Declarations, Error> {
        let path = match scope {
            Scope::User => workspace.ctx.dirs.config.join(PACKAGES),
            Scope::Project => workspace.project_base().join(".aifx").join(PACKAGES),
        };
        let mut file = PackagesFile {
            version: 1,
            plugins: Vec::new(),
            skills: Vec::new(),
            mcp: McpSection::default(),
        };
        if let Some(layer) = workspace
            .layers
            .iter()
            .find(|l| l.path.as_deref() == Some(&path))
        {
            let doc: config::schema::Document =
                serde_yaml_ng::from_str(&layer.text).map_err(|e| config_error(&layer.source, e))?;
            let extra = !doc.agents.is_empty()
                || !doc.mcp.gateways.is_empty()
                || doc.mcp.servers.iter().any(|s| s.disabled)
                || !doc.marketplaces.is_empty()
                || doc.persona.is_some()
                || doc.telemetry.enabled.is_some()
                || doc.plugins.iter().chain(&doc.skills).any(|p| p.disabled);
            if extra {
                return Err(config_error(
                    &layer.source,
                    "aifx manages this file and will not rewrite hand-added settings; move them to config.yaml",
                ));
            }
            file.plugins = doc.plugins;
            file.skills = doc.skills;
            file.mcp.servers = doc.mcp.servers;
        }
        Ok(Declarations { scope, path, file })
    }

    pub fn servers(&mut self) -> &mut Vec<crate::config::schema::Server> {
        &mut self.file.mcp.servers
    }

    fn list(&mut self, kind: Kind) -> &mut Vec<crate::config::schema::Package> {
        match kind {
            Kind::Skill => &mut self.file.skills,
            Kind::Plugin => &mut self.file.plugins,
        }
    }

    pub fn text(&self) -> Result<String, Error> {
        let yaml = serde_yaml_ng::to_string(&self.file)
            .map_err(|e| Error::new(Code::Failure, e.to_string()))?;
        Ok(format!(
            "# Managed by `aifx skill`, `aifx plugin` and `aifx mcp`.\n{yaml}"
        ))
    }

    pub fn layer(&self) -> config::Kind {
        match self.scope {
            Scope::User => config::Kind::User,
            Scope::Project => config::Kind::Repository,
        }
    }
}

/// What a command changes, besides the declarations.
#[derive(Default)]
struct Affected {
    /// Packages that may stop being needed.
    affected: BTreeSet<(Kind, String)>,
    renew: Renew,
}

/// A declared package and everything it pulled in, as locked for the project.
fn closure(workspace: &Workspace, kind: Kind, name: &str) -> BTreeSet<(Kind, String)> {
    let own = (kind, bare(name).to_string());
    let mut set = BTreeSet::new();
    if let Some(lock) = &workspace.project_lock {
        let request = Request {
            kind,
            id: own.1.clone(),
            version: None,
        };
        let markets = workspace.markets(true).unwrap_or_default();
        let dirs = &workspace.ctx.dirs;
        if let Ok(found) = resolve(dirs, &markets, &[&lock.lock], &[request], &Fresh::new()) {
            set.extend(
                found
                    .packages
                    .into_iter()
                    .map(|p| (p.locked.kind, p.locked.id)),
            );
        }
    }
    set.insert(own);
    set
}

/// Changing a project's files means approving what is already in them.
/// Returns the approvals to record.
pub(super) fn require_trust(
    workspace: &mut Workspace,
    scope: Scope,
    trust: bool,
) -> Result<Vec<(PathBuf, String)>, Error> {
    let untrusted = workspace.untrusted();
    if scope == Scope::User {
        return Ok(Vec::new());
    }
    if trust || untrusted.is_empty() {
        return Ok(workspace.approve());
    }
    let names: Vec<_> = untrusted.iter().map(|u| u.source.as_str()).collect();
    Err(Error::new(
        Code::Config,
        format!(
            "project configuration is not trusted: {}. Review, then run with --trust",
            names.join(", ")
        ),
    ))
}

/// Resolves the new declarations, then writes them, the lock and the files together.
fn commit(
    io: &mut Io,
    mut workspace: Workspace,
    declarations: Declarations,
    options: &Options,
    approved: Vec<(PathBuf, String)>,
    summary: Value,
    change: Affected,
) -> Result<(), Error> {
    let project = declarations.scope == Scope::Project;
    let text = declarations.text()?;
    workspace.layers = config::with_file(
        std::mem::take(&mut workspace.layers),
        declarations.layer(),
        &declarations.path,
        text.clone(),
    )?;
    if project {
        let home = std::env::var_os("HOME").map(PathBuf::from);
        if home.is_some_and(|h| same_dir(&h, &workspace.project_base())) {
            return Err(home_is_project());
        }
    }
    let renew = change.renew;
    let plan = workspace.plan(project, &renew)?;
    // What the change no longer needs. The rest of the project's lock is kept, since a
    // subdirectory may declare packages that were not read this time.
    let mut lock = plan.project.lock();
    let mut dropped = Vec::new();
    if let Some(old) = &workspace.project_lock {
        for p in &old.lock.packages {
            if lock.get(p.kind, &p.id).is_some() {
                continue;
            }
            if change.affected.contains(&(p.kind, p.id.clone())) {
                if p.kind == Kind::Skill {
                    dropped.push(p.id.clone());
                }
            } else {
                lock.packages.push(p.clone());
            }
        }
        lock.packages
            .sort_by(|a, b| (a.kind, &a.id).cmp(&(b.kind, &b.id)));
    }
    let warnings = agent_notes(&plan);

    if options.dry_run {
        return report(io, summary, &plan, project, None, warnings);
    }

    let mut tx = Transaction::begin(&workspace.ctx.dirs.state)?;
    tx.write(&declarations.path, text.as_bytes(), 0o644)?;
    let applied = workspace.apply(&mut tx, &plan, &dropped, &[])?;
    for (url, rev) in &renew.fresh {
        tx.write(&rev_file(&workspace.ctx.dirs, url), rev.as_bytes(), 0o600)?;
    }
    if project {
        let lock_path = workspace.project_lock_path();
        let lock = write_lock(&mut tx, &lock_path, &lock)?;
        let mut trusted = approved;
        trusted.push((declarations.path.clone(), sha256(text.as_bytes())));
        trusted.push((lock_path, sha256(lock.as_bytes())));
        TrustStore::record(&workspace.ctx.dirs, &mut tx, &trusted)?;
    }
    tx.commit()?;
    applied.tidy();
    let mut warnings = warnings;
    warnings.extend(applied.warnings.clone());
    let changed = json!({
        "written": applied.written().collect::<Vec<_>>(),
        "removed": applied.removed().collect::<Vec<_>>(),
    });
    report(io, summary, &plan, project, Some(changed), warnings)
}

fn agent_notes(plan: &Plan) -> Vec<String> {
    let for_codex = plan
        .home
        .skills()
        .chain(plan.project.skills())
        .any(|p| p.locked.agents.is_empty() || p.locked.agents.iter().any(|a| a == "codex"));
    let mut notes = Vec::new();
    if for_codex {
        notes.push(
            "Codex 0.176 and later do not show skill descriptions up front: name a skill as `$name`, \
             or set omit_skill_descriptions = false under [features]"
                .to_string(),
        );
    }
    notes
}

fn describe(package: &Package) -> Value {
    let locked = &package.locked;
    let executables: Vec<_> = package
        .payload
        .files
        .iter()
        .filter(|f| f.executable)
        .map(|f| f.path.as_str())
        .collect();
    json!({
        "kind": locked.kind,
        "id": locked.id,
        "version": locked.version,
        "description": package.description,
        "marketplace": locked.marketplace,
        "source": locked.source.show(),
        "rev": locked.rev,
        "checksum": locked.checksum,
        "agents": locked.agents,
        "permissions": package.permissions,
        "allowed_tools": allowed_tools(package),
        "files": package.payload.files.iter().map(|f| f.path.as_str()).collect::<Vec<_>>(),
        "executables": executables,
    })
}

/// `allowed-tools` in SKILL.md lets an agent use tools without asking.
fn allowed_tools(package: &Package) -> Option<Value> {
    let text = std::str::from_utf8(&package.payload.get("SKILL.md")?.data).ok()?;
    let (front, _) = text.strip_prefix("---\n")?.split_once("\n---")?;
    let front: Value = serde_yaml_ng::from_str(front).ok()?;
    front.get("allowed-tools").cloned()
}

fn describe_lines(value: &Value) -> Vec<String> {
    let text = |key: &str| value[key].as_str().unwrap_or_default().to_string();
    let joined = |key: &str| {
        value[key]
            .as_array()
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(", ")
            })
            .unwrap_or_default()
    };
    let mut lines = vec![
        format!("{} {} {}", text("kind"), text("id"), text("version")),
        format!("  {}", text("description")),
        format!(
            "  from:        {} ({})",
            text("marketplace"),
            text("source")
        ),
    ];
    if value["rev"].is_string() {
        lines.push(format!("  revision:    {}", text("rev")));
    }
    lines.push(format!("  checksum:    {}", text("checksum")));
    let agents = joined("agents");
    lines.push(format!(
        "  agents:      {}",
        if agents.is_empty() { "all" } else { &agents }
    ));
    if !joined("permissions").is_empty() {
        lines.push(format!("  permissions: {}", joined("permissions")));
    }
    if !value["allowed_tools"].is_null() {
        lines.push(format!(
            "  allows without asking: {}",
            value["allowed_tools"]
        ));
    }
    lines.push(format!("  files:       {}", joined("files")));
    if !joined("executables").is_empty() {
        lines.push(format!("  executable:  {}", joined("executables")));
    }
    lines
}

fn report(
    io: &mut Io,
    mut summary: Value,
    plan: &Plan,
    project: bool,
    changed: Option<Value>,
    warnings: Vec<String>,
) -> Result<(), Error> {
    let resolution = if project { &plan.project } else { &plan.home };
    let described: Vec<Value> = resolution.packages.iter().map(describe).collect();
    if io.json {
        summary["dry_run"] = changed.is_none().into();
        summary["packages"] = described.into();
        summary["changed"] = changed.unwrap_or_default();
        summary["warnings"] = json!(warnings);
        return io.value(&summary);
    }
    for package in &described {
        for line in describe_lines(package) {
            io.line(line)?;
        }
    }
    match changed {
        None => io.line("dry run: nothing was changed")?,
        Some(changed) => {
            for (key, verb) in [("written", "wrote"), ("removed", "removed")] {
                for path in changed[key].as_array().into_iter().flatten() {
                    io.line(format!("{verb} {}", path.as_str().unwrap_or_default()))?;
                }
            }
        }
    }
    for warning in warnings {
        io.note(format!("warning: {warning}"));
    }
    Ok(())
}

pub fn add(
    io: &mut Io,
    kind: Kind,
    name: &str,
    version: Option<String>,
    options: Options,
) -> Result<(), Error> {
    let mut workspace = Workspace::load(context()?)?;
    let scope = options.scope.unwrap_or(Scope::User);
    let approved = require_trust(&mut workspace, scope, options.trust)?;
    let mut declarations = Declarations::open(&workspace, scope)?;

    // Find which marketplace has it, so that the declaration says so.
    let request = Request {
        kind,
        id: name.to_string(),
        version: version.clone(),
    };
    let markets = workspace.markets(scope == Scope::Project)?;
    let mut locks: Vec<&Lock> = Vec::new();
    if let (Scope::Project, Some(lock)) = (scope, &workspace.project_lock) {
        locks.push(&lock.lock);
    }
    locks.push(&workspace.user_lock);
    let found = resolve(
        &workspace.ctx.dirs,
        &markets,
        &locks,
        &[request],
        &Fresh::new(),
    )?;
    let id = found
        .packages
        .first()
        .map(|p| format!("{}/{}", p.locked.marketplace, p.locked.id))
        .ok_or_else(|| Error::new(Code::NotFound, format!("`{name}` was not found")))?;

    let list = declarations.list(kind);
    let version = version.or_else(|| {
        let same = list.iter().find(|p| same_name(&p.id, &id));
        same.and_then(|p| p.version.clone())
    });
    list.retain(|p| !same_name(&p.id, &id));
    list.push(crate::config::schema::Package {
        id: id.clone(),
        version,
        disabled: false,
    });
    let summary = json!({"added": id, "scope": format!("{scope:?}").to_lowercase()});
    // A different version of a plugin may need less than the old one did.
    let change = Affected {
        affected: closure(&workspace, kind, &id),
        ..Affected::default()
    };
    commit(
        io,
        workspace,
        declarations,
        &options,
        approved,
        summary,
        change,
    )
}

pub fn remove(io: &mut Io, kind: Kind, name: &str, options: Options) -> Result<(), Error> {
    let mut workspace = Workspace::load(context()?)?;
    let scopes = match options.scope {
        Some(scope) => vec![scope],
        None => vec![Scope::Project, Scope::User],
    };
    for scope in scopes {
        let mut declarations = Declarations::open(&workspace, scope)?;
        let list = declarations.list(kind);
        let before = list.len();
        list.retain(|p| !same_name(&p.id, name));
        if list.len() == before {
            continue;
        }
        let approved = require_trust(&mut workspace, scope, options.trust)?;
        let summary = json!({"removed": bare(name), "scope": format!("{scope:?}").to_lowercase()});
        let change = Affected {
            affected: closure(&workspace, kind, name),
            ..Affected::default()
        };
        return commit(
            io,
            workspace,
            declarations,
            &options,
            approved,
            summary,
            change,
        );
    }
    let resolved = merge(&workspace.layers);
    let items = match kind {
        Kind::Skill => &resolved.skills,
        Kind::Plugin => &resolved.plugins,
    };
    Err(match items.iter().find(|i| same_name(&i.id, name)) {
        Some(item) => Error::new(
            Code::Conflict,
            format!(
                "`{name}` is declared in {}, which aifx does not edit",
                item.source
            ),
        ),
        None => Error::new(
            Code::NotFound,
            format!("no {} `{name}` was added with aifx here", kind.name()),
        ),
    })
}

pub fn update(io: &mut Io, kind: Kind, name: Option<&str>, options: Options) -> Result<(), Error> {
    let mut workspace = Workspace::load(context()?)?;
    let scope = options.scope.unwrap_or(Scope::User);
    let approved = require_trust(&mut workspace, scope, options.trust)?;
    let project = scope == Scope::Project;
    let declarations = Declarations::open(&workspace, scope)?;

    let empty = Lock::default();
    let locked = match (project, &workspace.project_lock) {
        (true, Some(lock)) => &lock.lock,
        (true, None) => &empty,
        (false, _) => &workspace.user_lock,
    };
    let targets: BTreeSet<(Kind, String)> = match name {
        None => locked
            .packages
            .iter()
            .map(|p| (p.kind, p.id.clone()))
            .collect(),
        Some(name) => {
            let own = (kind, bare(name).to_string());
            if locked.get(kind, &own.1).is_none() {
                return Err(Error::new(
                    Code::NotFound,
                    format!("{} `{name}` is not installed in this scope", kind.name()),
                ));
            }
            // What it pulls in is updated with it. If the locked version can no longer be
            // read, updating it alone is what repairs that.
            let request = Request {
                kind,
                id: own.1.clone(),
                version: None,
            };
            let markets = workspace.markets(project)?;
            let dirs = &workspace.ctx.dirs;
            let mut targets: BTreeSet<_> =
                resolve(dirs, &markets, &[locked], &[request], &Fresh::new())
                    .map(|r| {
                        r.packages
                            .into_iter()
                            .map(|p| (p.locked.kind, p.locked.id))
                            .collect()
                    })
                    .unwrap_or_default();
            targets.insert(own);
            targets
        }
    };
    let fresh = refresh(&workspace, &workspace.markets(project)?, None)?
        .into_iter()
        .filter_map(|m| match m.origin {
            Origin::Git(url) => Some((url, m.rev?)),
            Origin::Path(_) => None,
        })
        .collect();
    let summary = json!({"updated": name, "scope": format!("{scope:?}").to_lowercase()});
    let change = Affected {
        // Only what is declared from here is re-resolved, so only that can be dropped.
        affected: match name {
            Some(_) => targets.clone(),
            None => workspace
                .requests(project)
                .iter()
                .flat_map(|r| closure(&workspace, r.kind, &r.id))
                .collect(),
        },
        renew: Renew {
            project,
            unpin: targets,
            fresh,
        },
    };
    commit(
        io,
        workspace,
        declarations,
        &options,
        approved,
        summary,
        change,
    )
}

/// Fetches the newest revision of the Git marketplaces.
pub(super) fn refresh(
    workspace: &Workspace,
    markets: &std::collections::BTreeMap<String, Origin>,
    only: Option<&str>,
) -> Result<Vec<Market>, Error> {
    markets
        .iter()
        .filter(|(name, _)| only.is_none_or(|o| o == name.as_str()))
        .map(|(name, origin)| Market::open(&workspace.ctx.dirs, name, origin, None, true))
        .collect()
}

pub fn list(io: &mut Io, kind: Kind) -> Result<(), Error> {
    let workspace = Workspace::load(context()?)?;
    let resolved = merge(&workspace.layers);
    let items = match kind {
        Kind::Skill => &resolved.skills,
        Kind::Plugin => &resolved.plugins,
    };
    let locked = |layer: &config::Kind, id: &str| {
        let project = workspace
            .project_lock
            .as_ref()
            .filter(|_| layer.is_project());
        project
            .and_then(|l| l.lock.get(kind, bare(id)))
            .or_else(|| workspace.user_lock.get(kind, bare(id)))
    };
    if io.json {
        let list: Vec<Value> = items
            .iter()
            .map(|i| {
                let l = locked(&i.layer, &i.id);
                json!({
                    "id": i.id,
                    "layer": i.layer,
                    "version": l.map(|l| &l.version),
                    "marketplace": l.map(|l| &l.marketplace),
                })
            })
            .collect();
        return io.value(&json!({ format!("{}s", kind.name()): list }));
    }
    if items.is_empty() {
        return io.line(format!("no {}s are declared here", kind.name()));
    }
    for item in items {
        let version = locked(&item.layer, &item.id)
            .map_or("not installed yet".into(), |l| l.version.to_string());
        io.line(format!(
            "{:<28} {version:<18} {}",
            item.id,
            item.layer.name()
        ))?;
    }
    Ok(())
}

/// Every marketplace available here, opened from cache.
fn open_all(workspace: &Workspace) -> Result<Vec<Market>, Error> {
    workspace
        .markets(true)?
        .iter()
        .map(|(name, origin)| Market::open(&workspace.ctx.dirs, name, origin, None, false))
        .collect()
}

pub fn search(io: &mut Io, kind: Kind, query: &str, agent: Option<&str>) -> Result<(), Error> {
    let workspace = Workspace::load(context()?)?;
    let agent = agent
        .map(|a| super::agent::lookup(a).map(|a| a.id))
        .transpose()?;
    let query = query.to_lowercase();
    let mut hits = Vec::new();
    for market in open_all(&workspace)? {
        for l in market.listings(kind) {
            let publisher = market.catalog.publisher.as_deref().unwrap_or_default();
            let haystack = format!(
                "{} {} {} {publisher}",
                l.id,
                l.description,
                l.tags.join(" ")
            );
            let suits =
                agent.is_none_or(|a| l.agents.is_empty() || l.agents.iter().any(|x| x == a));
            if suits
                && query
                    .split_whitespace()
                    .all(|w| haystack.to_lowercase().contains(w))
            {
                hits.push(json!({
                    "id": format!("{}/{}", market.name, l.id),
                    "version": l.version,
                    "description": l.description,
                }));
            }
        }
    }
    if io.json {
        return io.value(&json!({"results": hits}));
    }
    if hits.is_empty() {
        return io.line("no matches");
    }
    for hit in hits {
        io.line(format!(
            "{:<28} {:<10} {}",
            hit["id"].as_str().unwrap_or_default(),
            hit["version"].as_str().unwrap_or_default(),
            hit["description"].as_str().unwrap_or_default()
        ))?;
    }
    Ok(())
}

pub fn inspect(io: &mut Io, kind: Kind, name: &str) -> Result<(), Error> {
    let workspace = Workspace::load(context()?)?;
    let request = Request {
        kind,
        id: name.to_string(),
        version: None,
    };
    let found = resolve(
        &workspace.ctx.dirs,
        &workspace.markets(true)?,
        &[],
        &[request],
        &Fresh::new(),
    )?;
    let described: Vec<Value> = found.packages.iter().map(describe).collect();
    if io.json {
        return io.value(&json!({"packages": described}));
    }
    for package in &described {
        for line in describe_lines(package) {
            io.line(line)?;
        }
    }
    Ok(())
}
