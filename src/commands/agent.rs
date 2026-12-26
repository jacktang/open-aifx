use std::ffi::OsString;
use std::io::{BufRead, IsTerminal};
use std::os::unix::process::CommandExt;
use std::process::Command;

use serde_json::{Value, json};

use super::workspace::{Renew, Untrusted, Workspace};
use super::{Io, context, warn};
use crate::agents::{self, AGENTS, Agent};
use crate::config::{TrustStore, merge};
use crate::exit::{Code, Error};
use crate::fsutil::Transaction;
use crate::text::printable;

pub struct RunOptions {
    pub agent: String,
    pub dry_run: bool,
    pub trust: bool,
    pub no_project_config: bool,
    /// Passed to the agent unchanged, after aifx's own arguments.
    pub args: Vec<OsString>,
}

pub(super) fn lookup(name: &str) -> Result<&'static Agent, Error> {
    agents::find(name).ok_or_else(|| {
        Error::new(
            Code::NotFound,
            format!("unknown agent `{name}` (known: {})", agents::ids()),
        )
    })
}

pub fn list(io: &mut Io) -> Result<(), Error> {
    let found: Vec<_> = AGENTS.iter().map(|a| (a, a.detect().ok())).collect();
    if io.json {
        let list: Value = found
            .iter()
            .map(|(a, installed)| {
                json!({"id": a.id, "name": a.name, "installed": installed, "capabilities": a.capabilities})
            })
            .collect();
        return io.value(&json!({"agents": list}));
    }
    for (agent, installed) in found {
        let state = match installed {
            Some(i) => format!(
                "{}  {}",
                i.version.as_deref().unwrap_or("unknown version"),
                i.path.display()
            ),
            None => "not installed".into(),
        };
        io.line(format!("{:<8} {:<12} {state}", agent.id, agent.name))?;
    }
    Ok(())
}

/// Prepares everything first; nothing is written or started unless all of it succeeds.
pub fn run(io: &mut Io, options: RunOptions) -> Result<(), Error> {
    let agent = lookup(&options.agent)?;
    let mut ctx = context()?;
    ctx.skip_project = options.no_project_config;
    let mut workspace = Workspace::load(ctx)?;

    let untrusted = workspace.untrusted();
    if !untrusted.is_empty() && !options.trust && !options.dry_run {
        confirm(io, &untrusted)?;
    }
    // A dry run approves nothing, so it does not fetch what an untrusted project names.
    let pending_trust = options.dry_run && !untrusted.is_empty() && !options.trust;
    let approved = if pending_trust {
        Vec::new()
    } else {
        workspace.approve()
    };
    let layers = &workspace.layers;
    let resolved = merge(layers);
    let id = agent.id;
    if resolved.get(&["agents", id, "enabled"]) == Some(&Value::Bool(false)) {
        return Err(Error::new(
            Code::Config,
            format!("{} is disabled by configuration", agent.name),
        ));
    }
    let installed = agent.detect()?;
    if let Some(Value::String(minimum)) = resolved.get(&["agents", id, "min_version"]) {
        installed.require(agent, minimum)?;
    }
    let model = resolved
        .get(&["agents", id, "model"])
        .and_then(Value::as_str);
    let args = agent.render(model, &resolved.below(&["agents", id, "settings"]))?;

    warn(io, &resolved);
    if !resolved.servers.is_empty() {
        io.note(
            "MCP servers are used through `aifx mcp`; they are not added to the agent itself yet",
        );
    }
    if resolved.get(&["persona"]).is_some() {
        io.note("warning: personas are not applied yet");
    }
    let plan = workspace.plan(!pending_trust, &Renew::default())?;
    let skills: Vec<String> = plan
        .home
        .skills()
        .chain(plan.project.skills())
        .map(|p| format!("{} {}", p.locked.id, p.locked.version))
        .collect();

    let applied: Vec<&str> = layers.iter().map(|l| l.kind.name()).collect();
    let untrusted: Vec<&str> = untrusted.iter().map(|u| u.source.as_str()).collect();
    if options.dry_run {
        let passthrough: Vec<_> = options.args.iter().map(|a| a.to_string_lossy()).collect();
        let all: Vec<&str> = args
            .iter()
            .map(String::as_str)
            .chain(passthrough.iter().map(AsRef::as_ref))
            .collect();
        if io.json {
            return io.value(&json!({
                "skills": skills,
                "program": installed.path,
                "args": all,
                "layers": applied,
                "untrusted": untrusted,
            }));
        }
        for source in untrusted {
            io.note(format!(
                "note: {source} is not trusted yet; a real run will ask"
            ));
        }
        io.line(format!("layers: {}", applied.join(", ")))?;
        if !skills.is_empty() {
            io.line(format!("skills: {}", skills.join(", ")))?;
        }
        io.line(format!("program: {}", installed.path.display()))?;
        for arg in all {
            io.line(format!("  {}", quote(arg)))?;
        }
        return Ok(());
    }

    let mut tx = Transaction::begin(&workspace.ctx.dirs.state)?;
    let done = workspace.apply(&mut tx, &plan, &[])?;
    if !approved.is_empty() {
        TrustStore::record(&workspace.ctx.dirs, &mut tx, &approved)?;
    }
    tx.commit()?;
    done.tidy();
    for warning in &done.warnings {
        io.note(format!("warning: {warning}"));
    }
    if !applied.is_empty() {
        io.note(format!(
            "applying configuration from: {}",
            applied.join(", ")
        ));
    }
    let _ = io.err.flush();

    // Replaces this process, so that signals and the exit status are the agent's own.
    let error = Command::new(&installed.path)
        .args(&args)
        .args(&options.args)
        .env("AIFX_AGENT", id)
        .exec();
    Err(Error::new(
        Code::Failure,
        format!("cannot start {}: {error}", installed.path.display()),
    ))
}

/// Shows new or changed project configuration and asks before using it.
fn confirm(io: &mut Io, files: &[Untrusted]) -> Result<(), Error> {
    let names: Vec<&str> = files.iter().map(|f| f.source.as_str()).collect();
    let refused = |why: &str| {
        Err(Error::new(
            Code::Config,
            format!(
                "{why}: {}. Review, then run with --trust, or with --no-project-config",
                names.join(", ")
            ),
        ))
    };
    if !std::io::stdin().is_terminal() {
        return refused("project configuration is not trusted");
    }
    io.note("this project has new or changed configuration. It can change what the agent is allowed to run.");
    for file in files {
        let _ = writeln!(io.err, "\n--- {}\n{}", file.source, printable(&file.text));
    }
    let _ = write!(io.err, "Trust these files? [y/N] ");
    let _ = io.err.flush();
    let mut answer = String::new();
    let read = std::io::stdin().lock().read_line(&mut answer);
    match (read, answer.trim().to_ascii_lowercase().as_str()) {
        (Ok(_), "y" | "yes") => Ok(()),
        _ => refused("not trusted"),
    }
}

/// For display only: single-quotes an argument that a shell would split or expand.
fn quote(arg: &str) -> String {
    let plain = !arg.is_empty()
        && arg
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_=./:,".contains(c));
    if plain {
        arg.to_string()
    } else {
        format!("'{}'", printable(arg).replace('\'', r"'\''"))
    }
}
