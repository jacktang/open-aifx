//! Where aifx keeps its files (spec §7.4). The layout is the same on Linux and macOS.

use std::ffi::OsString;
use std::path::PathBuf;

use crate::exit::{Code, Error};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Dirs {
    pub config: PathBuf,
    pub data: PathBuf,
    pub state: PathBuf,
    pub cache: PathBuf,
}

impl Dirs {
    pub fn from_env() -> Result<Dirs, Error> {
        Dirs::resolve(|name| std::env::var_os(name))
    }

    /// Precedence: `AIFX_*_DIR`, then `XDG_*_HOME/aifx`, then a default under `HOME`.
    pub fn resolve(env: impl Fn(&str) -> Option<OsString>) -> Result<Dirs, Error> {
        let dir = |own: &str, xdg: &str, fallback: &str| -> Result<PathBuf, Error> {
            let get = |name: &str| env(name).filter(|v| !v.is_empty()).map(PathBuf::from);
            if let Some(path) = get(own) {
                if path.is_relative() {
                    return Err(Error::new(Code::Config, format!("{own} must be absolute")));
                }
                return Ok(path);
            }
            // The XDG specification says to ignore relative values.
            if let Some(path) = get(xdg).filter(|p| p.is_absolute()) {
                return Ok(path.join("aifx"));
            }
            match get("HOME").filter(|p| p.is_absolute()) {
                Some(home) => Ok(home.join(fallback).join("aifx")),
                None => Err(Error::new(
                    Code::Config,
                    format!("cannot locate files: set HOME or {own}"),
                )),
            }
        };
        Ok(Dirs {
            config: dir("AIFX_CONFIG_DIR", "XDG_CONFIG_HOME", ".config")?,
            data: dir("AIFX_DATA_DIR", "XDG_DATA_HOME", ".local/share")?,
            state: dir("AIFX_STATE_DIR", "XDG_STATE_HOME", ".local/state")?,
            cache: dir("AIFX_CACHE_DIR", "XDG_CACHE_HOME", ".cache")?,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn resolve(vars: &[(&str, &str)]) -> Result<Dirs, Error> {
        Dirs::resolve(|name| {
            vars.iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| OsString::from(v))
        })
    }

    #[test]
    fn defaults_live_under_home() {
        let dirs = resolve(&[("HOME", "/home/u")]).unwrap();
        assert_eq!(dirs.config, PathBuf::from("/home/u/.config/aifx"));
        assert_eq!(dirs.data, PathBuf::from("/home/u/.local/share/aifx"));
        assert_eq!(dirs.state, PathBuf::from("/home/u/.local/state/aifx"));
        assert_eq!(dirs.cache, PathBuf::from("/home/u/.cache/aifx"));
    }

    #[test]
    fn overrides_take_precedence() {
        let dirs = resolve(&[
            ("HOME", "/home/u"),
            ("XDG_CONFIG_HOME", "/xdg"),
            ("XDG_DATA_HOME", "/xdg"),
            ("AIFX_DATA_DIR", "/own"),
            ("XDG_STATE_HOME", "relative"),
        ])
        .unwrap();
        assert_eq!(dirs.config, PathBuf::from("/xdg/aifx"));
        assert_eq!(dirs.data, PathBuf::from("/own"));
        assert_eq!(dirs.state, PathBuf::from("/home/u/.local/state/aifx"));
    }

    #[test]
    fn relative_override_and_missing_home_are_errors() {
        let relative = resolve(&[("HOME", "/home/u"), ("AIFX_CONFIG_DIR", "x")]);
        assert_eq!(relative.unwrap_err().code, Code::Config);
        assert_eq!(resolve(&[]).unwrap_err().code, Code::Config);
    }
}
