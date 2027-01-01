//! Records which files aifx created, so that it only changes or removes its own.
//! Ownership of blocks inside a user's file arrives with the agent adapters (M1).

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::{Error, Transaction, io_error, sha256};

const VERSION: u32 = 1;

#[derive(Debug, Serialize, Deserialize)]
pub struct Ledger {
    version: u32,
    files: BTreeMap<PathBuf, Record>,
    /// Entries aifx owns inside files that are otherwise someone else's: the hash of
    /// each by file and name.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    entries: BTreeMap<PathBuf, BTreeMap<String, String>>,
    /// Files with such entries that did not exist before, and so may be removed.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    created: BTreeSet<PathBuf>,
}

#[derive(Debug, Serialize, Deserialize)]
struct Record {
    owner: String,
    sha256: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Unowned,
    Clean,
    Modified,
    Missing,
}

impl Ledger {
    /// Load after `Transaction::begin`, so that no other process changes it meanwhile.
    pub fn load(path: &Path) -> Result<Ledger, Error> {
        let corrupt = |reason: String| Error::Corrupt {
            path: path.to_path_buf(),
            reason,
        };
        let ledger = match fs::read(path) {
            Ok(bytes) => {
                serde_json::from_slice::<Ledger>(&bytes).map_err(|e| corrupt(e.to_string()))?
            }
            Err(e) if e.kind() == ErrorKind::NotFound => Ledger {
                version: VERSION,
                files: BTreeMap::new(),
                entries: BTreeMap::new(),
                created: BTreeSet::new(),
            },
            Err(e) => return Err(io_error(path)(e)),
        };
        if ledger.version != VERSION {
            return Err(corrupt(format!(
                "unsupported ledger version {}",
                ledger.version
            )));
        }
        Ok(ledger)
    }

    pub fn save(&self, tx: &mut Transaction, path: &Path) -> Result<(), Error> {
        let bytes = serde_json::to_vec_pretty(self).map_err(|e| Error::Corrupt {
            path: path.to_path_buf(),
            reason: e.to_string(),
        })?;
        tx.write(path, &bytes, 0o600)
    }

    /// Records that `owner` wrote `data` to `path`.
    pub fn claim(&mut self, path: &Path, owner: &str, data: &[u8]) -> Result<(), Error> {
        if let Some(record) = self.files.get(path).filter(|r| r.owner != owner) {
            return Err(Error::Owned {
                path: path.to_path_buf(),
                owner: record.owner.clone(),
            });
        }
        let record = Record {
            owner: owner.to_string(),
            sha256: sha256(data),
        };
        self.files.insert(path.to_path_buf(), record);
        Ok(())
    }

    pub fn release(&mut self, path: &Path) {
        self.files.remove(path);
    }

    pub fn set_created(&mut self, path: &Path, created: bool) {
        if created {
            self.created.insert(path.to_path_buf());
        } else {
            self.created.remove(path);
        }
    }

    pub fn was_created(&self, path: &Path) -> bool {
        self.created.contains(path)
    }

    pub fn entry_hash(&self, path: &Path, name: &str) -> Option<String> {
        self.entries.get(path)?.get(name).cloned()
    }

    pub fn entry_names(&self, path: &Path) -> Vec<String> {
        self.entries
            .get(path)
            .into_iter()
            .flat_map(|e| e.keys().cloned())
            .collect()
    }

    pub fn claim_entry(&mut self, path: &Path, name: &str, hash: String) {
        let entries = self.entries.entry(path.to_path_buf()).or_default();
        entries.insert(name.to_string(), hash);
    }

    pub fn release_entry(&mut self, path: &Path, name: &str) {
        if let Some(entries) = self.entries.get_mut(path) {
            entries.remove(name);
            if entries.is_empty() {
                self.entries.remove(path);
            }
        }
    }

    pub fn owned_by<'a>(&'a self, owner: &'a str) -> impl Iterator<Item = &'a Path> {
        self.files
            .iter()
            .filter(move |(_, r)| r.owner == owner)
            .map(|(p, _)| p.as_path())
    }

    /// Every owned path with its owner.
    pub fn entries(&self) -> impl Iterator<Item = (&Path, &str)> {
        self.files
            .iter()
            .map(|(p, r)| (p.as_path(), r.owner.as_str()))
    }

    pub fn status(&self, path: &Path) -> Result<Status, Error> {
        let Some(record) = self.files.get(path) else {
            return Ok(Status::Unowned);
        };
        match fs::symlink_metadata(path) {
            // A symlink or directory in its place is not the file aifx wrote.
            Ok(meta) if !meta.is_file() => Ok(Status::Modified),
            Ok(_) if sha256(&fs::read(path).map_err(io_error(path))?) == record.sha256 => {
                Ok(Status::Clean)
            }
            Ok(_) => Ok(Status::Modified),
            Err(e) if e.kind() == ErrorKind::NotFound => Ok(Status::Missing),
            Err(e) => Err(io_error(path)(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tracks_ownership_with_the_files() {
        let dir = tempfile::tempdir().unwrap();
        let (file, store) = (dir.path().join("f"), dir.path().join("ledger.json"));

        let mut tx = Transaction::begin(dir.path()).unwrap();
        let mut ledger = Ledger::load(&store).unwrap();
        tx.write(&file, b"v1", 0o600).unwrap();
        ledger.claim(&file, "plugin/a", b"v1").unwrap();
        ledger.save(&mut tx, &store).unwrap();
        tx.commit().unwrap();

        let mut ledger = Ledger::load(&store).unwrap();
        assert_eq!(
            ledger.owned_by("plugin/a").collect::<Vec<_>>(),
            [file.as_path()]
        );
        assert_eq!(ledger.status(&file).unwrap(), Status::Clean);
        let taken = ledger.claim(&file, "plugin/b", b"x");
        assert!(matches!(taken, Err(Error::Owned { .. })));

        fs::write(&file, "edited").unwrap();
        assert_eq!(ledger.status(&file).unwrap(), Status::Modified);
        fs::remove_file(&file).unwrap();
        std::os::unix::fs::symlink(&store, &file).unwrap();
        assert_eq!(ledger.status(&file).unwrap(), Status::Modified);
        fs::remove_file(&file).unwrap();
        assert_eq!(ledger.status(&file).unwrap(), Status::Missing);
        ledger.release(&file);
        assert_eq!(ledger.status(&file).unwrap(), Status::Unowned);
    }

    #[test]
    fn rollback_undoes_the_ledger_too() {
        let dir = tempfile::tempdir().unwrap();
        let store = dir.path().join("ledger.json");
        let mut tx = Transaction::begin(dir.path()).unwrap();
        let mut ledger = Ledger::load(&store).unwrap();
        ledger
            .claim(&dir.path().join("f"), "skill/a", b"x")
            .unwrap();
        ledger.save(&mut tx, &store).unwrap();
        tx.rollback().unwrap();
        assert!(!store.exists());
    }
}
