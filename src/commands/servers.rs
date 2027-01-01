//! Keeps the MCP entries in the agents' configuration files in step with what is declared.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use serde_json::Value;

use super::workspace::{Workspace, same_dir};
use crate::agents::mcp_config::{Document, Format, file};
use crate::agents::{AGENTS, Agent};
use crate::config::{self, merge, reject_symlinks, schema};
use crate::exit::{Code, Error};
use crate::fsutil::{Ledger, Transaction, sha256};

/// Variables `aifx __mcp` itself may need, beyond those the server refers to.
const OWN_ENV: [&str; 10] = [
    "AIFX_CONFIG_DIR",
    "AIFX_DATA_DIR",
    "AIFX_STATE_DIR",
    "AIFX_CACHE_DIR",
    "AIFX_ORG_CONFIG",
    "XDG_CONFIG_HOME",
    "XDG_DATA_HOME",
    "XDG_STATE_HOME",
    "XDG_CACHE_HOME",
    // For the Linux keychain.
    "DBUS_SESSION_BUS_ADDRESS",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Configured,
    /// Not in the file, or out of date: a repair writes it.
    Missing,
    /// No longer declared: a repair removes it.
    Stale,
    /// Someone else's entry, or one edited by hand: left alone.
    Blocked,
}

pub struct Installation {
    pub agent: &'static str,
    pub name: String,
    pub file: PathBuf,
    pub state: State,
}

/// The entry names of a scope with the variables each one's server refers to.
fn declared(workspace: &Workspace, project: bool) -> BTreeMap<String, Vec<String>> {
    let resolved =
        merge(workspace.layers.iter().filter(|l| {
            l.trusted && l.kind.is_project() == project && l.kind != config::Kind::Local
        }));
    resolved
        .servers
        .iter()
        .filter_map(|item| {
            let server: schema::Server = serde_json::from_value(item.spec.clone()).ok()?;
            let usable = server.command.is_some() || server.url.is_some();
            (usable && server.install != Some(false)).then(|| {
                let mut env: Vec<String> = [server.env, server.headers]
                    .into_iter()
                    .flatten()
                    .flat_map(|values| values.into_values())
                    .flat_map(|value| references(&value))
                    .chain(OWN_ENV.map(String::from))
                    .collect();
                env.sort();
                env.dedup();
                (server.id, env)
            })
        })
        .collect()
}

/// The environment variables named by `${...}` in a configured value.
pub fn references(value: &str) -> Vec<String> {
    value
        .split("${")
        .skip(1)
        .filter_map(|part| part.split_once('}'))
        .map(|(name, _)| name.to_string())
        .filter(|name| !name.starts_with("keychain:"))
        .collect()
}

/// The command agents run. A project file is shared, so it names no local path.
fn command(project: bool) -> Result<String, Error> {
    if project {
        return Ok("aifx".into());
    }
    let exe = std::env::current_exe()
        .map_err(|e| Error::new(Code::Failure, format!("cannot find aifx itself: {e}")))?;
    exe.to_str()
        .map(str::to_string)
        .ok_or_else(|| Error::new(Code::Failure, "the path of aifx is not UTF-8"))
}

/// A canonical form, so that reordered keys are not an edit.
fn hash(value: &Value) -> String {
    fn sorted(value: &Value) -> Value {
        match value {
            Value::Object(map) => {
                let ordered: BTreeMap<_, _> = map.iter().collect();
                ordered
                    .into_iter()
                    .map(|(k, v)| (k.clone(), sorted(v)))
                    .collect::<serde_json::Map<_, _>>()
                    .into()
            }
            Value::Array(items) => items.iter().map(sorted).collect::<Vec<_>>().into(),
            other => other.clone(),
        }
    }
    sha256(sorted(value).to_string().as_bytes())
}

struct Target<'a> {
    agent: &'static Agent,
    path: PathBuf,
    format: Format,
    project: bool,
    wanted: &'a BTreeMap<String, Vec<String>>,
}

pub struct Sync {
    pub installations: Vec<Installation>,
    pub written: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

/// Compares the agents' files with what is declared and, given a transaction, makes them
/// agree. At home every entry aifx owns and no longer wants is removed; in a project only
/// those in `dropped`, since not everything it declares may have been read.
pub fn sync(
    workspace: &Workspace,
    home: &Path,
    ledger: &mut Ledger,
    mut tx: Option<&mut Transaction>,
    dropped: &[String],
) -> Result<Sync, Error> {
    let base = workspace.project_base();
    let in_home = same_dir(&base, home);
    let user = declared(workspace, false);
    let project = if workspace.ctx.skip_project || in_home {
        BTreeMap::new()
    } else {
        declared(workspace, true)
    };
    // A project may switch an agent off for itself, never for your other projects.
    let everyone = merge(workspace.layers.iter().filter(|l| l.trusted));
    let personal = merge(workspace.layers.iter().filter(|l| !l.kind.is_project()));

    let mut done = Sync {
        installations: Vec::new(),
        written: Vec::new(),
        warnings: Vec::new(),
    };
    for agent in &AGENTS {
        for (is_project, wanted, root) in [(false, &user, home), (true, &project, base.as_path())] {
            if is_project && (in_home || workspace.ctx.skip_project) {
                continue;
            }
            let resolved = if is_project { &everyone } else { &personal };
            let enabled =
                resolved.get(&["agents", agent.id, "enabled"]) != Some(&Value::Bool(false));
            let Some((path, format)) = file(agent.id, root, is_project) else {
                continue;
            };
            // Do not create home files for an agent that is not here.
            let present = is_project || path.exists() || agent.locate().is_some();
            let empty = BTreeMap::new();
            let wanted = if enabled && present { wanted } else { &empty };
            let target = Target {
                agent,
                path,
                format,
                project: is_project,
                wanted,
            };
            one(target, ledger, tx.as_deref_mut(), dropped, &mut done)?;
        }
    }
    Ok(done)
}

fn one(
    target: Target,
    ledger: &mut Ledger,
    tx: Option<&mut Transaction>,
    dropped: &[String],
    done: &mut Sync,
) -> Result<(), Error> {
    let Target {
        agent,
        mut path,
        format,
        project,
        wanted,
    } = target;
    if project {
        // A repository must not be able to point aifx at some other file.
        if let Err(e) = reject_symlinks(&path) {
            done.warnings.push(e.message);
            return Ok(());
        }
    } else {
        // Home files are often links into a dotfiles directory; edit what they point at.
        path = follow(path);
    }
    let owned = ledger.entry_names(&path);
    if wanted.is_empty() && owned.is_empty() {
        return Ok(());
    }

    let text = match std::fs::read_to_string(&path) {
        Ok(text) => Some(text),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
        Err(e) => {
            done.warnings.push(format!("{}: {e}", path.display()));
            return Ok(());
        }
    };
    let mut document = match Document::parse(format, text.as_deref()) {
        Ok(document) => document,
        Err(why) => {
            done.warnings.push(format!(
                "{}: {why}; MCP servers were not written to it",
                path.display()
            ));
            return Ok(());
        }
    };

    let writer = command(project)?;
    let mut changed = false;
    let installation = |name: &str, state| Installation {
        agent: agent.id,
        name: name.to_string(),
        file: path.clone(),
        state,
    };
    for (name, env) in wanted {
        if !format.accepts(name) {
            done.warnings.push(format!(
                "MCP server `{name}` has a `.` in its name, which agents do not accept; use it through `aifx mcp`"
            ));
            continue;
        }
        let args: &[&str] = if project {
            &["__mcp", name]
        } else {
            &["__mcp", "--user", name]
        };
        let entry = format.entry(&writer, args, env);
        let ours = ledger.entry_hash(&path, name);
        let state = match document.get(name) {
            None => State::Missing,
            Some(found) if found == entry => State::Configured,
            Some(found) if ours.is_some_and(|h| h == hash(&found)) => State::Missing,
            Some(_) => State::Blocked,
        };
        match state {
            State::Blocked => done.warnings.push(format!(
                "{}: the entry `{name}` was not written by aifx or was edited; it is left as it is",
                path.display()
            )),
            State::Missing if tx.is_some() => {
                if let Err(why) = document.set(name, &entry) {
                    done.warnings.push(format!("{}: {why}", path.display()));
                    continue;
                }
                ledger.claim_entry(&path, name, hash(&entry));
                changed = true;
                done.installations
                    .push(installation(name, State::Configured));
                continue;
            }
            // An identical entry, say one a teammate committed, is aifx's to remove later.
            State::Configured if tx.is_some() => {
                ledger.claim_entry(&path, name, hash(&entry));
            }
            _ => {}
        }
        done.installations.push(installation(name, state));
    }

    for name in owned {
        if wanted.contains_key(&name) || (project && !dropped.contains(&name)) {
            continue;
        }
        match document.get(&name) {
            Some(found) if ledger.entry_hash(&path, &name) == Some(hash(&found)) => {
                if tx.is_none() {
                    done.installations.push(installation(&name, State::Stale));
                    continue;
                }
                if let Err(why) = document.remove(&name) {
                    done.warnings.push(format!("{}: {why}", path.display()));
                    continue;
                }
                changed = true;
            }
            Some(_) => done.warnings.push(format!(
                "{}: the entry `{name}` was edited, so it is kept and no longer managed",
                path.display()
            )),
            None => {}
        }
        if tx.is_some() {
            ledger.release_entry(&path, &name);
        }
    }

    if let Some(tx) = tx.filter(|_| changed) {
        // Only a file aifx made is aifx's to remove.
        if document.is_empty() && ledger.was_created(&path) {
            tx.remove(&path)?;
            ledger.set_created(&path, false);
        } else {
            let mode = if project { 0o644 } else { 0o600 };
            tx.write(&path, document.text().as_bytes(), mode)?;
            if text.is_none() {
                ledger.set_created(&path, true);
            }
        }
        done.written.push(path.clone());
    }
    Ok(())
}

/// Where a chain of links ends, whether or not anything is there yet.
fn follow(mut path: PathBuf) -> PathBuf {
    for _ in 0..16 {
        let Ok(target) = std::fs::read_link(&path) else {
            break;
        };
        path = path
            .parent()
            .map_or(target.clone(), |dir| dir.join(&target));
    }
    path.canonicalize().unwrap_or(path)
}
