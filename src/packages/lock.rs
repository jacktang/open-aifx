//! `lock.yaml` records exactly what was installed, so that others get the same.

use std::fs;
use std::path::Path;

use serde::{Deserialize, Serialize};

use super::manifest::{Kind, check_id};
use super::market::Origin;
use crate::config::config_error;
use crate::exit::Error;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Locked {
    pub kind: Kind,
    pub id: String,
    pub version: semver::Version,
    pub marketplace: String,
    pub source: Origin,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rev: Option<String>,
    pub path: String,
    pub checksum: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub agents: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lock {
    pub version: u32,
    #[serde(default)]
    pub packages: Vec<Locked>,
}

impl Default for Lock {
    fn default() -> Lock {
        Lock {
            version: 1,
            packages: Vec::new(),
        }
    }
}

impl Lock {
    pub fn parse(text: &str, path: &Path) -> Result<Lock, Error> {
        let shown = path.display().to_string();
        let lock: Lock = serde_yaml_ng::from_str(text).map_err(|e| config_error(&shown, e))?;
        if lock.version != 1 {
            return Err(config_error(&shown, "unsupported version"));
        }
        for p in &lock.packages {
            check_id(&p.id)?;
        }
        Ok(lock)
    }

    /// The text of the file, or `None` if there is none.
    pub fn read(path: &Path) -> Result<Option<String>, Error> {
        match fs::read_to_string(path) {
            Ok(text) => Ok(Some(text)),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(config_error(&path.display().to_string(), e)),
        }
    }

    pub fn get(&self, kind: Kind, id: &str) -> Option<&Locked> {
        self.packages.iter().find(|p| p.kind == kind && p.id == id)
    }
}
