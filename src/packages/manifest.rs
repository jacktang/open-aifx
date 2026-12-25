//! `marketplace.yaml`, `skill.yaml` and `plugin.yaml` (spec §8).

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::config::config_error;
use crate::exit::Error;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Kind {
    Skill,
    Plugin,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::Skill => "skill",
            Kind::Plugin => "plugin",
        }
    }
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Catalog {
    pub schema_version: u32,
    pub id: String,
    pub name: Option<String>,
    pub publisher: Option<String>,
    #[serde(default)]
    pub packages: Packages,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Packages {
    #[serde(default)]
    pub skills: Vec<Listing>,
    #[serde(default)]
    pub plugins: Vec<Listing>,
}

/// One entry of the catalog index.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Listing {
    pub id: String,
    pub path: String,
    pub version: semver::Version,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub tags: Vec<String>,
    /// Empty means every agent.
    #[serde(default)]
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Dependency {
    pub id: String,
    pub version: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SkillManifest {
    pub id: String,
    pub name: String,
    pub version: semver::Version,
    pub description: String,
    pub publisher: String,
    #[serde(default)]
    pub agents: Vec<String>,
    /// Path to `SKILL.md` relative to the skill directory.
    pub entry: Option<String>,
    #[serde(default)]
    pub tags: Vec<String>,
    pub license: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    /// Other skills this one needs.
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PluginManifest {
    pub id: String,
    pub name: String,
    pub version: semver::Version,
    pub description: String,
    pub publisher: String,
    #[serde(default)]
    pub tags: Vec<String>,
    pub license: Option<String>,
    #[serde(default)]
    pub permissions: Vec<String>,
    #[serde(default)]
    pub skills: Vec<Dependency>,
    /// Other plugins this one needs.
    #[serde(default)]
    pub dependencies: Vec<Dependency>,
    #[serde(default)]
    pub conflicts: Vec<String>,
    pub mcp: Option<Value>,
}

/// Ids become directory names, so they are restricted.
pub fn check_id(id: &str) -> Result<(), Error> {
    let ok = id.len() <= 64
        && id.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && id
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || "-_.".contains(c));
    ok.then_some(()).ok_or_else(|| {
        config_error(
            &id.escape_default().to_string(),
            "ids use a-z, 0-9, `-`, `_` and `.`, start with a letter or digit, and are at most 64 long",
        )
    })
}
