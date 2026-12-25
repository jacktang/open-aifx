//! A marketplace is a Git repository or a local directory with `marketplace.yaml`.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::manifest::{Catalog, Kind, Listing, check_id};
use super::payload::{File, Payload, check_path};
use crate::config::config_error;
use crate::exit::{Code, Error};
use crate::git::Repo;
use crate::paths::Dirs;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(try_from = "Location", into = "Location")]
pub enum Origin {
    Git(String),
    /// An absolute directory.
    Path(PathBuf),
}

/// `{git: <url>}` or `{path: <directory>}` in files.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Location {
    #[serde(skip_serializing_if = "Option::is_none")]
    git: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    path: Option<PathBuf>,
}

impl TryFrom<Location> for Origin {
    type Error = &'static str;

    fn try_from(location: Location) -> Result<Origin, Self::Error> {
        match (location.git, location.path) {
            (Some(url), None) => Ok(Origin::Git(url)),
            (None, Some(path)) => Ok(Origin::Path(path)),
            _ => Err("give either `git` or `path`"),
        }
    }
}

impl From<Origin> for Location {
    fn from(origin: Origin) -> Location {
        match origin {
            Origin::Git(url) => Location {
                git: Some(url),
                path: None,
            },
            Origin::Path(path) => Location {
                git: None,
                path: Some(path),
            },
        }
    }
}

impl Origin {
    pub fn show(&self) -> String {
        match self {
            Origin::Git(url) => url.clone(),
            Origin::Path(path) => path.display().to_string(),
        }
    }
}

/// Newly fetched revisions, by Git URL, that are not recorded yet.
pub type Fresh = BTreeMap<String, String>;

/// Marketplaces added with `aifx marketplace add`.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Registry {
    pub version: u32,
    #[serde(default)]
    pub marketplaces: BTreeMap<String, Origin>,
}

impl Registry {
    pub fn path(dirs: &Dirs) -> PathBuf {
        dirs.config.join("marketplaces.yaml")
    }

    pub fn load(dirs: &Dirs) -> Result<Registry, Error> {
        let path = Registry::path(dirs);
        let shown = path.display().to_string();
        let registry: Registry = match fs::read_to_string(&path) {
            Ok(text) => serde_yaml_ng::from_str(&text).map_err(|e| config_error(&shown, e))?,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Registry {
                version: 1,
                marketplaces: BTreeMap::new(),
            },
            Err(e) => return Err(config_error(&shown, e)),
        };
        if registry.version != 1 {
            return Err(config_error(&shown, "unsupported version"));
        }
        Ok(registry)
    }
}

/// A marketplace opened at one revision.
pub struct Market {
    pub name: String,
    pub origin: Origin,
    /// Commit ID for Git marketplaces.
    pub rev: Option<String>,
    pub catalog: Catalog,
    repo: Option<Repo>,
}

fn cache(dirs: &Dirs) -> PathBuf {
    dirs.cache.join("marketplaces")
}

/// Records which revision of a Git marketplace is current.
pub fn rev_file(dirs: &Dirs, url: &str) -> PathBuf {
    cache(dirs).join(format!("{}.rev", crate::fsutil::sha256(url.as_bytes())))
}

impl Market {
    /// Makes this the revision that later commands use.
    pub fn record(&self, dirs: &Dirs) -> Result<(), Error> {
        if let (Origin::Git(url), Some(rev)) = (&self.origin, &self.rev) {
            crate::fsutil::write_file(&rev_file(dirs, url), rev.as_bytes(), 0o600)?;
        }
        Ok(())
    }

    /// Opens the cached revision; fetches only if there is none, or if `update` is set.
    /// What `update` fetches becomes current only once it is recorded.
    /// `pinned` opens one particular commit, as a lock file requires.
    pub fn open(
        dirs: &Dirs,
        name: &str,
        origin: &Origin,
        pinned: Option<&str>,
        update: bool,
    ) -> Result<Market, Error> {
        let (rev, repo) = match origin {
            Origin::Git(url) => {
                let repo = Repo::cached(&cache(dirs), url)?;
                let rev = match pinned {
                    Some(rev) => rev.to_string(),
                    None => match fs::read_to_string(rev_file(dirs, url)) {
                        Ok(rev) if !update => rev,
                        Ok(_) => repo.fetch_head()?,
                        // Nothing is current yet, so the first fetch is recorded at once.
                        Err(_) => {
                            let rev = repo.fetch_head()?;
                            let file = rev_file(dirs, url);
                            crate::fsutil::write_file(&file, rev.as_bytes(), 0o600)?;
                            rev
                        }
                    },
                };
                repo.ensure(&rev)?;
                (Some(rev), Some(repo))
            }
            Origin::Path(path) => {
                if path.is_relative() {
                    return Err(config_error(name, "a marketplace path must be absolute"));
                }
                (None, None)
            }
        };
        let mut market = Market {
            name: name.to_string(),
            origin: origin.clone(),
            rev,
            repo,
            catalog: Catalog {
                schema_version: 1,
                id: String::new(),
                name: None,
                publisher: None,
                packages: Default::default(),
            },
        };
        market.catalog = market.read_catalog()?;
        Ok(market)
    }

    fn what(&self) -> String {
        format!("marketplace {}", self.name)
    }

    fn read_catalog(&self) -> Result<Catalog, Error> {
        let bytes = match (&self.origin, &self.repo, &self.rev) {
            (_, Some(repo), Some(rev)) => repo.blob(rev, "marketplace.yaml")?,
            (Origin::Path(root), ..) => fs::read(root.join("marketplace.yaml"))
                .map_err(|e| Error::new(Code::Unavailable, format!("{}: {e}", self.what())))?,
            _ => return Err(config_error(&self.what(), "not available")),
        };
        let catalog: Catalog =
            serde_yaml_ng::from_slice(&bytes).map_err(|e| config_error(&self.what(), e))?;
        if catalog.schema_version != 1 {
            return Err(config_error(&self.what(), "unsupported schema_version"));
        }
        let packages = &catalog.packages;
        for list in [&packages.skills, &packages.plugins] {
            for (i, listing) in list.iter().enumerate() {
                check_id(&listing.id)?;
                check_path(&listing.path, &self.what())?;
                if list[..i].iter().any(|other| other.id == listing.id) {
                    return Err(config_error(
                        &self.what(),
                        format!("`{}` is listed twice", listing.id),
                    ));
                }
            }
        }
        Ok(catalog)
    }

    pub fn listings(&self, kind: Kind) -> &[Listing] {
        match kind {
            Kind::Skill => &self.catalog.packages.skills,
            Kind::Plugin => &self.catalog.packages.plugins,
        }
    }

    /// The files in one package directory.
    pub fn payload(&self, path: &str) -> Result<Payload, Error> {
        let what = format!("{}:{path}", self.what());
        check_path(path, &what)?;
        match (&self.origin, &self.repo, &self.rev) {
            (_, Some(repo), Some(rev)) => {
                let entries = repo.files(rev, path)?;
                let bytes = entries.iter().map(|e| e.size).sum();
                Payload::check_size(entries.len(), bytes, &what)?;
                let files = entries
                    .into_iter()
                    .map(|e| {
                        check_path(&e.path, &what)?;
                        Ok(File {
                            data: repo.blob(rev, &format!("{path}/{}", e.path))?,
                            executable: e.executable,
                            path: e.path,
                        })
                    })
                    .collect::<Result<Vec<_>, Error>>()?;
                Payload::new(files, &what)
            }
            (Origin::Path(root), ..) => {
                // No component of the listed path may be a symlink out of the marketplace.
                let mut dir = root.clone();
                for part in path.split('/') {
                    dir.push(part);
                    if fs::symlink_metadata(&dir).is_ok_and(|m| m.is_symlink()) {
                        return Err(config_error(&what, "symlinks are not allowed"));
                    }
                }
                Payload::from_dir(Path::new(&dir))
            }
            _ => Err(config_error(&what, "not available")),
        }
    }
}
