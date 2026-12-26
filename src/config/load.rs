//! Finds and reads the configuration layers.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};

use serde::Serialize;

use super::schema::{Document, Source};
use super::{config_error, trust::TrustStore};
use crate::agents;
use crate::exit::Error;
use crate::fsutil::sha256;
use crate::git::Repo;
use crate::paths::Dirs;

const MAX_SIZE: u64 = 1 << 20;

/// Layers, lowest precedence first.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Organization,
    Team,
    Repository,
    Directory,
    User,
    Local,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Organization => "organization",
            Kind::Team => "team",
            Kind::Repository => "repository",
            Kind::Directory => "directory",
            Kind::User => "user",
            Kind::Local => "local",
        }
    }

    /// Comes from the project tree, so it may have been written by someone else.
    pub fn is_project(self) -> bool {
        matches!(self, Kind::Repository | Kind::Directory | Kind::Local)
    }

    /// Plugins declared here cannot be removed by another layer.
    pub fn is_shared(self) -> bool {
        !matches!(self, Kind::User | Kind::Local)
    }
}

#[derive(Debug)]
pub struct Layer {
    pub kind: Kind,
    /// File path, or `url@rev:config.yaml` for a Git source.
    pub source: String,
    pub path: Option<PathBuf>,
    pub text: String,
    pub hash: String,
    pub trusted: bool,
    pub doc: Document,
}

/// Where to look. `org_override` is `AIFX_ORG_CONFIG`, for managed machines.
pub struct Context {
    pub dirs: Dirs,
    pub cwd: PathBuf,
    pub org_override: Option<PathBuf>,
    /// Do not even read files from the project directory.
    pub skip_project: bool,
}

pub const PACKAGES: &str = "packages.yaml";

/// The nearest directory at or above `cwd` that holds `.git`.
pub fn project_root(cwd: &Path) -> Option<&Path> {
    cwd.ancestors().find(|d| d.join(".git").exists())
}

/// Reads every layer that exists, lowest precedence first.
pub fn load(ctx: &Context) -> Result<Vec<Layer>, Error> {
    let user_path = ctx.dirs.config.join("config.yaml");
    let user = read(Kind::User, &user_path)?;
    // Written by `aifx skill add` and `aifx plugin add`.
    let user_packages = read(Kind::User, &ctx.dirs.config.join(PACKAGES))?;
    let mut layers = Vec::new();

    let org = ctx.org_override.as_deref();
    match org {
        Some(path) => layers.push(required(Kind::Organization, path)?),
        None => {
            if let Some(source) = user
                .as_ref()
                .and_then(|u| u.doc.layers.organization.as_ref())
            {
                layers.push(from_source(ctx, Kind::Organization, source)?);
            }
        }
    }
    if let Some(source) = user.as_ref().and_then(|u| u.doc.layers.team.as_ref()) {
        layers.push(from_source(ctx, Kind::Team, source)?);
    }

    let root = project_root(&ctx.cwd);
    let mut project: Vec<&Path> = match root {
        Some(root) => ctx.cwd.ancestors().take_while(|d| *d != root).collect(),
        None => vec![ctx.cwd.as_path()],
    };
    project.extend(root);
    project.reverse();
    if ctx.skip_project {
        project.clear();
    }

    for dir in &project {
        let kind = if Some(*dir) == root {
            Kind::Repository
        } else {
            Kind::Directory
        };
        for name in ["config.yaml", PACKAGES] {
            let path = dir.join(".aifx").join(name);
            layers.extend(read_project(kind, &path, &ctx.dirs.config.join(name))?);
        }
    }
    layers.extend(user);
    layers.extend(user_packages);
    for dir in &project {
        let path = dir.join(".aifx/config.local.yaml");
        layers.extend(read_project(Kind::Local, &path, &user_path)?);
    }

    let trust = TrustStore::load(&ctx.dirs)?;
    for layer in &mut layers {
        if layer.kind.is_project() {
            layer.trusted = layer
                .path
                .as_deref()
                .is_some_and(|p| trust.is_trusted(p, &layer.hash));
        }
        check(layer)?;
    }
    Ok(layers)
}

fn check(layer: &Layer) -> Result<(), Error> {
    let fail = |message: String| Err(config_error(&layer.source, message));
    if layer.doc.version != 1 {
        return fail(format!("unsupported version {}", layer.doc.version));
    }
    let sources = &layer.doc.layers;
    if layer.kind != Kind::User && (sources.organization.is_some() || sources.team.is_some()) {
        return fail("`layers` is only allowed in the user configuration".into());
    }
    for server in &layer.doc.mcp.servers {
        crate::mcp::check_server(server).map_err(|e| config_error(&layer.source, e))?;
    }
    for gateway in &layer.doc.mcp.gateways {
        crate::mcp::check_gateway(gateway).map_err(|e| config_error(&layer.source, e))?;
    }
    if let Some(id) = layer
        .doc
        .agents
        .keys()
        .find(|id| agents::find(id).is_none())
    {
        return fail(format!("unknown agent `{id}` (known: {})", agents::ids()));
    }
    Ok(())
}

fn read_project(kind: Kind, path: &Path, user_path: &Path) -> Result<Option<Layer>, Error> {
    if path == user_path {
        return Ok(None);
    }
    reject_symlinks(path)?;
    read(kind, path)
}

/// A repository must not be able to point aifx at some other file on this machine.
pub fn reject_symlinks(path: &Path) -> Result<(), Error> {
    for part in [path.parent().unwrap_or(path), path] {
        if fs::symlink_metadata(part).is_ok_and(|m| m.is_symlink()) {
            let shown = part.display().to_string();
            return Err(config_error(
                &shown,
                "symlinks are not allowed in project configuration",
            ));
        }
    }
    Ok(())
}

fn read(kind: Kind, path: &Path) -> Result<Option<Layer>, Error> {
    let shown = path.display().to_string();
    let meta = match fs::metadata(path) {
        Ok(meta) => meta,
        Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => {
            return Ok(None);
        }
        Err(e) => return Err(config_error(&shown, e)),
    };
    if !meta.is_file() {
        return Err(config_error(&shown, "not a regular file"));
    }
    let mut text = String::new();
    fs::File::open(path)
        .and_then(|f| f.take(MAX_SIZE + 1).read_to_string(&mut text))
        .map_err(|e| config_error(&shown, e))?;
    parse(kind, shown, Some(path.to_path_buf()), text).map(Some)
}

/// Replaces or adds the layer read from `path` with `text` that is about to be written.
pub fn with_file(
    mut layers: Vec<Layer>,
    kind: Kind,
    path: &Path,
    text: String,
) -> Result<Vec<Layer>, Error> {
    let layer = parse(
        kind,
        path.display().to_string(),
        Some(path.to_path_buf()),
        text,
    )?;
    check(&layer)?;
    match layers.iter().position(|l| l.path.as_deref() == Some(path)) {
        Some(i) => layers[i] = layer,
        None => {
            // After the last layer of the same or a lower kind.
            let at = layers
                .iter()
                .position(|l| l.kind as u8 > kind as u8)
                .unwrap_or(layers.len());
            layers.insert(at, layer);
        }
    }
    Ok(layers)
}

/// A parse error quotes a value of the wrong type, which may be a credential.
fn hide_values(message: &str) -> String {
    let Some((before, after)) = message.split_once("string \"") else {
        return message.to_string();
    };
    let mut escaped = false;
    let end = after.char_indices().find(|(_, c)| {
        let closes = *c == '"' && !escaped;
        escaped = *c == '\\' && !escaped;
        closes
    });
    let rest = end.map_or("", |(i, _)| &after[i + 1..]);
    format!("{before}a string{}", hide_values(rest))
}

fn required(kind: Kind, path: &Path) -> Result<Layer, Error> {
    read(kind, path)?.ok_or_else(|| config_error(&path.display().to_string(), "file not found"))
}

fn parse(kind: Kind, source: String, path: Option<PathBuf>, text: String) -> Result<Layer, Error> {
    if text.len() as u64 > MAX_SIZE {
        return Err(config_error(&source, "larger than 1 MiB"));
    }
    let doc = serde_yaml_ng::from_str(&text)
        .map_err(|e| config_error(&source, hide_values(&e.to_string())))?;
    Ok(Layer {
        kind,
        hash: sha256(text.as_bytes()),
        source,
        path,
        text,
        trusted: true,
        doc,
    })
}

fn from_source(ctx: &Context, kind: Kind, source: &Source) -> Result<Layer, Error> {
    let what = format!("layers.{}", kind.name());
    match (&source.path, &source.git, &source.rev) {
        (Some(path), None, None) => {
            // Relative paths are relative to the user configuration directory.
            required(kind, &ctx.dirs.config.join(path))
        }
        (None, Some(url), Some(rev)) => from_git(&ctx.dirs, kind, url, rev),
        _ => Err(config_error(
            &what,
            "give either `path`, or `git` and `rev`",
        )),
    }
}

/// Reads `config.yaml` at an exact commit. Fetches once, then works offline.
fn from_git(dirs: &Dirs, kind: Kind, url: &str, rev: &str) -> Result<Layer, Error> {
    let shown = format!("{url}@{rev}:config.yaml");
    let repo = Repo::cached(&dirs.cache.join("layers"), url)?;
    repo.ensure(rev)?;
    let bytes = repo.blob(rev, "config.yaml")?;
    let text = String::from_utf8(bytes).map_err(|e| config_error(&shown, e))?;
    parse(kind, shown, None, text)
}
