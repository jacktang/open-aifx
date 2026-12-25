//! Claude Code takes `--model` and an inline `--settings` JSON document.

use serde_json::Value;

use super::{Agent, CURRENT, Settings};
use crate::config::nest;
use crate::exit::Error;

pub(super) const AGENT: Agent = Agent {
    id: "claude",
    name: "Claude Code",
    aliases: &["claude-code", "claude_code"],
    binary: "claude",
    binary_env: "AIFX_CLAUDE_BIN",
    capabilities: CURRENT,
    skills: ".claude/skills",
    home_env: Some("CLAUDE_CONFIG_DIR"),
    render,
};

fn render(model: Option<&str>, settings: &Settings) -> Result<Vec<String>, Error> {
    let mut args = Vec::new();
    if let Some(model) = model {
        args.extend(["--model".to_string(), model.to_string()]);
    }
    if !settings.is_empty() {
        let json = Value::Object(nest(settings.iter().cloned()));
        args.extend(["--settings".to_string(), json.to_string()]);
    }
    Ok(args)
}
