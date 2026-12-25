//! `doctor`, `agent doctor` and `status`.

use serde::Serialize;
use serde_json::{Value, json};

use super::agent::lookup;
use super::{Io, context, layer_lines, layer_values};
use crate::agents::{AGENTS, Agent};
use crate::config::{Resolved, load, merge};
use crate::exit::{Code, Error};

#[derive(Serialize)]
struct Check {
    name: String,
    status: &'static str,
    detail: String,
}

fn check(name: impl Into<String>, status: &'static str, detail: impl Into<String>) -> Check {
    Check {
        name: name.into(),
        status,
        detail: detail.into(),
    }
}

/// `required` makes a missing agent a failure rather than a warning.
fn agent_check(agent: &Agent, resolved: Option<&Resolved>, required: bool) -> Check {
    let installed = match agent.detect() {
        Ok(installed) => installed,
        Err(e) => return check(agent.id, if required { "fail" } else { "warn" }, e.message),
    };
    let minimum = resolved
        .and_then(|r| r.get(&["agents", agent.id, "min_version"]))
        .and_then(Value::as_str);
    if let Some(Err(e)) = minimum.map(|m| installed.require(agent, m)) {
        return check(agent.id, "fail", e.message);
    }
    match &installed.version {
        Some(v) => check(
            agent.id,
            "ok",
            format!("{v} at {}", installed.path.display()),
        ),
        None => check(
            agent.id,
            "warn",
            format!("{} did not report a version", installed.path.display()),
        ),
    }
}

fn config_checks() -> (Vec<Check>, Option<Resolved>) {
    let layers = match context().and_then(|ctx| load(&ctx)) {
        Ok(layers) => layers,
        Err(e) => return (vec![check("config", "fail", e.message)], None),
    };
    let resolved = merge(&layers);
    let mut checks = vec![check("config", "ok", format!("{} layer(s)", layers.len()))];
    checks.extend(
        layers
            .iter()
            .filter(|l| !l.trusted)
            .map(|l| check("trust", "warn", format!("{} is not trusted yet", l.source))),
    );
    checks.extend(
        resolved
            .warnings
            .iter()
            .map(|w| check("config", "warn", w.clone())),
    );
    for agent in &AGENTS {
        let settings = resolved.below(&["agents", agent.id, "settings"]);
        if let Err(e) = agent.render(None, &settings) {
            checks.push(check("config", "fail", e.message));
        }
    }
    (checks, Some(resolved))
}

fn report(io: &mut Io, checks: Vec<Check>) -> Result<(), Error> {
    let failed = checks.iter().filter(|c| c.status == "fail").count();
    if io.json {
        io.value(&json!({"checks": checks}))?;
    } else {
        for c in &checks {
            io.line(format!("{:<4} {:<8} {}", c.status, c.name, c.detail))?;
        }
    }
    match failed {
        0 => Ok(()),
        n => Err(Error::new(Code::Failure, format!("{n} check(s) failed"))),
    }
}

pub fn doctor(io: &mut Io) -> Result<(), Error> {
    let (mut checks, resolved) = config_checks();
    checks.extend(
        AGENTS
            .iter()
            .map(|a| agent_check(a, resolved.as_ref(), false)),
    );
    report(io, checks)
}

pub fn agent_doctor(io: &mut Io, name: &str) -> Result<(), Error> {
    let agent = lookup(name)?;
    let (mut checks, resolved) = config_checks();
    checks.push(agent_check(agent, resolved.as_ref(), true));
    report(io, checks)
}

pub fn status(io: &mut Io) -> Result<(), Error> {
    let layers = load(&context()?)?;
    let resolved = merge(&layers);
    let persona = resolved.get(&["persona"]).and_then(Value::as_str);
    let telemetry = resolved.get(&["telemetry", "enabled"]) == Some(&Value::Bool(true));
    let agents: Vec<_> = AGENTS.iter().map(|a| (a.id, a.detect().ok())).collect();
    if io.json {
        return io.value(&json!({
            "layers": layer_values(&layers),
            "persona": persona,
            "telemetry_enabled": telemetry,
            "declared": {
                "plugins": resolved.plugins.len(),
                "skills": resolved.skills.len(),
                "mcp_servers": resolved.servers.len(),
            },
            "agents": agents
                .iter()
                .map(|(id, i)| json!({"id": id, "installed": i}))
                .collect::<Vec<_>>(),
        }));
    }
    io.line("Configuration:")?;
    if layers.is_empty() {
        io.line("  none")?;
    }
    for line in layer_lines(&layers) {
        io.line(format!("  {line}"))?;
    }
    io.line(format!(
        "Persona: {}",
        persona.unwrap_or("none").escape_default()
    ))?;
    io.line(format!(
        "Telemetry: {}",
        if telemetry { "on" } else { "off" }
    ))?;
    io.line(format!(
        "Declared: {} plugin(s), {} skill(s), {} MCP server(s)",
        resolved.plugins.len(),
        resolved.skills.len(),
        resolved.servers.len()
    ))?;
    io.line("Agents:")?;
    for (id, installed) in agents {
        let state = installed.map_or("not installed".into(), |i| {
            i.version.unwrap_or_else(|| "unknown version".into())
        });
        io.line(format!("  {id:<8} {state}"))?;
    }
    Ok(())
}
