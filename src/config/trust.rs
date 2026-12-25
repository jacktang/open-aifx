//! Which project configuration files the user has approved, by content hash.

use std::collections::BTreeMap;
use std::fs;
use std::io::ErrorKind;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::config_error;
use crate::exit::Error;
use crate::fsutil::Transaction;
use crate::paths::Dirs;

#[derive(Debug, Serialize, Deserialize)]
pub struct TrustStore {
    version: u32,
    files: BTreeMap<PathBuf, String>,
}

fn store_path(dirs: &Dirs) -> PathBuf {
    dirs.data.join("trust.json")
}

impl TrustStore {
    pub fn load(dirs: &Dirs) -> Result<TrustStore, Error> {
        let path = store_path(dirs);
        let fail = |e: String| config_error(&path.display().to_string(), e);
        let store = match fs::read(&path) {
            Ok(bytes) => {
                serde_json::from_slice::<TrustStore>(&bytes).map_err(|e| fail(e.to_string()))?
            }
            Err(e) if e.kind() == ErrorKind::NotFound => TrustStore {
                version: 1,
                files: BTreeMap::new(),
            },
            Err(e) => return Err(fail(e.to_string())),
        };
        if store.version != 1 {
            return Err(fail(format!("unsupported version {}", store.version)));
        }
        Ok(store)
    }

    pub fn is_trusted(&self, path: &Path, hash: &str) -> bool {
        self.files.get(path).is_some_and(|h| h == hash)
    }

    /// Records approval as part of `tx`.
    pub fn record(
        dirs: &Dirs,
        tx: &mut Transaction,
        files: &[(PathBuf, String)],
    ) -> Result<(), Error> {
        let mut store = TrustStore::load(dirs)?;
        for (path, hash) in files {
            store.files.insert(path.clone(), hash.clone());
        }
        let path = store_path(dirs);
        let bytes = serde_json::to_vec_pretty(&store)
            .map_err(|e| config_error(&path.display().to_string(), e))?;
        tx.write(&path, &bytes, 0o600)?;
        Ok(())
    }
}
