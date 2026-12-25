//! Finds and reads the configuration layers.

use std::fs;
use std::io::{ErrorKind, Read};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use super::schema::{Document, Source};
use super::{config_error, trust::TrustStore};
use crate::agents;
use crate::exit::Error;
use crate::fsutil::sha256;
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

/// Reads every layer that exists, lowest precedence first.
pub fn load(ctx: &Context) -> Result<Vec<Layer>, Error> {
    let user_path = ctx.dirs.config.join("config.yaml");
    let user = read(Kind::User, &user_path)?;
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

    let root = ctx.cwd.ancestors().find(|d| d.join(".git").exists());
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
        layers.extend(read_project(
            kind,
            &dir.join(".aifx/config.yaml"),
            &user_path,
        )?);
    }
    layers.extend(user);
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
    // A repository must not be able to point aifx at some other file on this machine.
    for part in [path.parent().unwrap_or(path), path] {
        if fs::symlink_metadata(part).is_ok_and(|m| m.is_symlink()) {
            let shown = part.display().to_string();
            return Err(config_error(
                &shown,
                "symlinks are not allowed in project configuration",
            ));
        }
    }
    read(kind, path)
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

fn required(kind: Kind, path: &Path) -> Result<Layer, Error> {
    read(kind, path)?.ok_or_else(|| config_error(&path.display().to_string(), "file not found"))
}

fn parse(kind: Kind, source: String, path: Option<PathBuf>, text: String) -> Result<Layer, Error> {
    if text.len() as u64 > MAX_SIZE {
        return Err(config_error(&source, "larger than 1 MiB"));
    }
    let doc = serde_yaml_ng::from_str(&text).map_err(|e| config_error(&source, e))?;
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
    if rev.len() != 40 || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(config_error(
            &shown,
            "`rev` must be a full 40-character commit ID",
        ));
    }
    if url.starts_with('-') {
        return Err(config_error(&shown, "invalid Git URL"));
    }
    let repo = dirs.cache.join("layers").join(sha256(url.as_bytes()));
    let git = |args: &[&str]| {
        Command::new("git")
            .arg("--git-dir")
            .arg(&repo)
            .args(args)
            // Excludes transports such as `ext::` that run commands.
            .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
            .env("GIT_TERMINAL_PROMPT", "0")
            .output()
            .map_err(|e| config_error(&shown, format!("cannot run git: {e}")))
    };
    let failed = |out: &std::process::Output| {
        config_error(&shown, String::from_utf8_lossy(&out.stderr).trim())
    };

    let commit = format!("{rev}^{{commit}}");
    if !git(&["cat-file", "-e", &commit])?.status.success() {
        fs::create_dir_all(&repo).map_err(|e| config_error(&shown, e))?;
        for args in [
            &["init", "--quiet", "--bare"][..],
            &["fetch", "--quiet", "--depth", "1", url, rev],
        ] {
            let out = git(args)?;
            if !out.status.success() {
                return Err(failed(&out));
            }
        }
    }
    let out = git(&["cat-file", "blob", &format!("{rev}:config.yaml")])?;
    if !out.status.success() {
        return Err(failed(&out));
    }
    let text = String::from_utf8(out.stdout).map_err(|e| config_error(&shown, e))?;
    parse(kind, shown, None, text)
}
