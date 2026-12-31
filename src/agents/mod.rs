//! What differs between coding agents (spec §12.3).

mod claude_code;
mod codex;
pub mod mcp_config;

use std::env;
use std::ffi::OsString;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Serialize;
use serde_json::Value;

use crate::exit::{Code, Error};

/// What aifx can do with an agent today, not what the agent itself can do.
#[derive(Debug, Clone, Copy, Serialize)]
pub struct Capabilities {
    pub supports_model: bool,
    pub supports_settings: bool,
    pub supports_skills: bool,
    pub supports_mcp: bool,
    pub supports_hooks: bool,
    pub supports_personas: bool,
}

const CURRENT: Capabilities = Capabilities {
    supports_model: true,
    supports_settings: true,
    supports_skills: true,
    supports_mcp: true,
    supports_hooks: false,
    supports_personas: false,
};

/// Leaves of `agents.<id>.settings`, as path segments and value.
pub type Settings = [(Vec<String>, Value)];

pub struct Agent {
    pub id: &'static str,
    pub name: &'static str,
    aliases: &'static [&'static str],
    pub binary: &'static str,
    /// Environment variable that points at a specific executable.
    pub binary_env: &'static str,
    pub capabilities: Capabilities,
    /// Skill directory relative to the home directory or a project.
    skills: &'static str,
    /// Environment variable that moves the agent's home configuration.
    home_env: Option<&'static str>,
    render: fn(Option<&str>, &Settings) -> Result<Vec<String>, Error>,
}

pub static AGENTS: [Agent; 2] = [claude_code::AGENT, codex::AGENT];

pub fn find(name: &str) -> Option<&'static Agent> {
    AGENTS
        .iter()
        .find(|a| a.id == name || a.aliases.contains(&name))
}

pub fn ids() -> String {
    AGENTS.iter().map(|a| a.id).collect::<Vec<_>>().join(", ")
}

impl Agent {
    /// Launch arguments that apply the configuration to this run only.
    pub fn render(&self, model: Option<&str>, settings: &Settings) -> Result<Vec<String>, Error> {
        (self.render)(model, settings)
    }

    /// Where the agent looks for skills under `base`.
    pub fn skills_dir(&self, base: &Path, project: bool) -> PathBuf {
        let moved = self
            .home_env
            .filter(|_| !project)
            .and_then(env::var_os)
            .map(PathBuf::from)
            .filter(|p| p.is_absolute());
        match moved {
            Some(home) => home.join("skills"),
            None => base.join(self.skills),
        }
    }

    /// The executable from the override variable, or else from `PATH`.
    pub fn locate(&self) -> Option<PathBuf> {
        let executable = |p: &PathBuf| {
            p.metadata()
                .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
        };
        if let Some(path) = env::var_os(self.binary_env).filter(|v| !v.is_empty()) {
            return Some(PathBuf::from(path)).filter(executable);
        }
        let path: OsString = env::var_os("PATH")?;
        env::split_paths(&path)
            // An empty or relative entry would run whatever the project directory holds.
            .filter(|d| d.is_absolute())
            .map(|d| d.join(self.binary))
            .find(executable)
    }

    pub fn detect(&self) -> Result<Installed, Error> {
        let path = self.locate().ok_or_else(|| {
            Error::new(
                Code::NotFound,
                format!(
                    "{} is not installed: `{}` was not found on PATH (or set {})",
                    self.name, self.binary, self.binary_env
                ),
            )
        })?;
        let output = Command::new(&path)
            .arg("--version")
            .stdin(Stdio::null())
            .output()
            .map_err(|e| Error::new(Code::Failure, format!("{}: {e}", path.display())))?;
        let version = output
            .status
            .success()
            .then(|| parse_version(&String::from_utf8_lossy(&output.stdout)))
            .flatten();
        Ok(Installed { path, version })
    }
}

#[derive(Debug, Serialize)]
pub struct Installed {
    pub path: PathBuf,
    pub version: Option<String>,
}

impl Installed {
    /// Enforces `agents.<id>.min_version`.
    pub fn require(&self, agent: &Agent, minimum: &str) -> Result<(), Error> {
        let wanted = numbers(minimum).ok_or_else(|| {
            Error::new(
                Code::Config,
                format!("min_version `{minimum}` is not like 1.2.3"),
            )
        })?;
        match self.version.as_deref().and_then(numbers) {
            Some(found) if found >= wanted => Ok(()),
            _ => Err(Error::new(
                Code::Config,
                format!(
                    "{} {} is older than the required {minimum}, or its version is unknown",
                    agent.name,
                    self.version.as_deref().unwrap_or("(unknown)")
                ),
            )),
        }
    }
}

fn numbers(version: &str) -> Option<[u64; 3]> {
    let mut parts = version.split('.').map(|p| p.parse().ok());
    let result = [parts.next()??, parts.next()??, parts.next()??];
    parts.next().is_none().then_some(result)
}

/// The first `x.y.z` in the output of `--version`.
fn parse_version(output: &str) -> Option<String> {
    output
        .split(|c: char| !(c.is_ascii_digit() || c == '.'))
        .map(|word| word.trim_matches('.'))
        .find(|word| numbers(word).is_some())
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_versions_from_agent_output() {
        assert_eq!(
            parse_version("2.1.200 (Claude Code)").as_deref(),
            Some("2.1.200")
        );
        assert_eq!(
            parse_version("codex-cli 0.134.0\n").as_deref(),
            Some("0.134.0")
        );
        assert_eq!(parse_version("unknown"), None);
        assert!(numbers("0.10.0") > numbers("0.9.9"));
    }
}
