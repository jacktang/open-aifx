//! A set of file changes that is applied completely or undone.
//!
//! Before a file is touched, its original is backed up and the intended change
//! is journalled. Removing the journal is the commit point. A journal left by a
//! crashed process is rolled back by the next `Transaction::begin`.
//!
//! The journal and backups live in `<state>/tx/current/`, so that a conflicted
//! rollback can be set aside with a single rename.

use std::collections::BTreeMap;
use std::fs::{self, File, OpenOptions, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use super::atomic::{create_dirs, existing_mode, parent_of, replace, sync_dir, temp_prefix};
use super::{Error, io_error, sha256};

const VERSION: u32 = 1;

#[derive(Serialize, Deserialize)]
struct Journal {
    version: u32,
    entries: Vec<Entry>,
}

#[derive(Serialize, Deserialize)]
struct Entry {
    path: PathBuf,
    /// Hash of the original content; `None` if the file did not exist.
    original: Option<String>,
    /// Name of the backup under `backups/`.
    backup: Option<String>,
    mode: u32,
    /// Every content this transaction may have left behind; `None` means removed.
    written: Vec<Option<String>>,
    /// Directories to create for this file, deepest first.
    created_dirs: Vec<PathBuf>,
}

pub struct Transaction {
    dir: PathBuf,
    journal: Journal,
    index: BTreeMap<PathBuf, usize>,
    finished: bool,
    _lock: File,
}

impl Transaction {
    /// Takes the lock under `state_dir` and rolls back any interrupted transaction.
    pub fn begin(state_dir: &Path) -> Result<Transaction, Error> {
        let dir = state_dir.join("tx");
        create_dirs(&dir, 0o700)?;

        let lock_path = dir.join("lock");
        let lock = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(&lock_path)
            .map_err(io_error(&lock_path))?;
        match lock.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => return Err(Error::Locked),
            Err(TryLockError::Error(e)) => return Err(io_error(&lock_path)(e)),
        }

        recover(&dir)?;
        Ok(Transaction {
            dir,
            journal: Journal {
                version: VERSION,
                entries: Vec::new(),
            },
            index: BTreeMap::new(),
            finished: false,
            _lock: lock,
        })
    }

    /// Creates or replaces a file, creating parent directories as needed.
    pub fn write(&mut self, path: &Path, data: &[u8], mode: u32) -> Result<(), Error> {
        let mode = existing_mode(path)?.unwrap_or(mode);
        self.record(path, Some(sha256(data)))?;
        create_dirs(parent_of(path), 0o777)?;
        replace(path, data, mode)
    }

    /// Removes a file. Removing a missing file does nothing.
    pub fn remove(&mut self, path: &Path) -> Result<(), Error> {
        if existing_mode(path)?.is_none() {
            return Ok(());
        }
        self.record(path, None)?;
        fs::remove_file(path).map_err(io_error(path))?;
        sync_dir(parent_of(path))
    }

    pub fn commit(mut self) -> Result<(), Error> {
        discard(&self.dir)?;
        self.finished = true;
        Ok(())
    }

    pub fn rollback(mut self) -> Result<(), Error> {
        self.finished = true;
        recover(&self.dir)
    }

    fn record(&mut self, path: &Path, next: Option<String>) -> Result<(), Error> {
        if path.is_relative() {
            return Err(Error::RelativePath(path.to_path_buf()));
        }
        let index = match self.index.get(path) {
            Some(&i) => i,
            None => {
                let entry = self.back_up(path)?;
                self.journal.entries.push(entry);
                let i = self.journal.entries.len() - 1;
                self.index.insert(path.to_path_buf(), i);
                i
            }
        };
        self.journal.entries[index].written.push(next);

        let current = self.dir.join("current");
        create_dirs(&current, 0o700)?;
        let journal = current.join("journal.json");
        let bytes = serde_json::to_vec(&self.journal).map_err(|e| Error::Corrupt {
            path: journal.clone(),
            reason: e.to_string(),
        })?;
        replace(&journal, &bytes, 0o600)
    }

    fn back_up(&self, path: &Path) -> Result<Entry, Error> {
        let mut entry = Entry {
            path: path.to_path_buf(),
            original: None,
            backup: None,
            mode: 0o600,
            written: Vec::new(),
            created_dirs: path
                .ancestors()
                .skip(1)
                .take_while(|p| fs::symlink_metadata(p).is_err())
                .map(Path::to_path_buf)
                .collect(),
        };
        if let Some(mode) = existing_mode(path)? {
            let data = fs::read(path).map_err(io_error(path))?;
            let backups = self.dir.join("current/backups");
            create_dirs(&backups, 0o700)?;
            let name = self.journal.entries.len().to_string();
            replace(&backups.join(&name), &data, 0o600)?;
            entry.original = Some(sha256(&data));
            entry.backup = Some(name);
            entry.mode = mode;
        }
        Ok(entry)
    }
}

impl Drop for Transaction {
    fn drop(&mut self) {
        // Covers early returns and panics. A failure here leaves the journal,
        // so the next `begin` tries again and reports it.
        if !self.finished {
            let _ = recover(&self.dir);
        }
    }
}

/// Deletes the journal (the commit point), then the backups.
fn discard(dir: &Path) -> Result<(), Error> {
    let current = dir.join("current");
    let journal = current.join("journal.json");
    match fs::remove_file(&journal) {
        Ok(()) => sync_dir(&current)?,
        Err(e) if e.kind() == ErrorKind::NotFound => {}
        Err(e) => return Err(io_error(&journal)(e)),
    }
    ignore_missing(fs::remove_dir_all(&current)).map_err(io_error(&current))
}

fn ignore_missing(result: std::io::Result<()>) -> std::io::Result<()> {
    match result {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        other => other,
    }
}

fn recover(dir: &Path) -> Result<(), Error> {
    let path = dir.join("current/journal.json");
    let bytes = match fs::read(&path) {
        Ok(bytes) => bytes,
        Err(e) if e.kind() == ErrorKind::NotFound => return discard(dir),
        Err(e) => return Err(io_error(&path)(e)),
    };
    let corrupt = |reason: String| Error::Corrupt {
        path: path.clone(),
        reason,
    };
    let journal: Journal = serde_json::from_slice(&bytes).map_err(|e| corrupt(e.to_string()))?;
    if journal.version != VERSION {
        return Err(corrupt(format!(
            "unsupported journal version {}",
            journal.version
        )));
    }

    let mut conflicts = Vec::new();
    for entry in journal.entries.iter().rev() {
        if !restore(dir, entry)? {
            conflicts.push(entry.path.clone());
        }
    }
    if conflicts.is_empty() {
        return discard(dir);
    }
    conflicts.reverse();
    Err(Error::Conflict {
        paths: conflicts,
        backups: set_aside(dir)?,
    })
}

/// Undoes one change. Returns `false` if someone else has since changed the file.
fn restore(dir: &Path, entry: &Entry) -> Result<bool, Error> {
    remove_temp_files(&entry.path)?;
    let current = match existing_mode(&entry.path) {
        Ok(Some(_)) => Some(sha256(
            &fs::read(&entry.path).map_err(io_error(&entry.path))?,
        )),
        Ok(None) => None,
        Err(Error::UnsafeTarget(_)) => return Ok(false),
        Err(e) => return Err(e),
    };
    if current != entry.original {
        if !entry.written.contains(&current) {
            return Ok(false);
        }
        match &entry.backup {
            Some(name) => {
                let backup = dir.join("current/backups").join(name);
                let data = fs::read(&backup).map_err(io_error(&backup))?;
                if Some(sha256(&data)) != entry.original {
                    return Err(Error::Corrupt {
                        path: backup,
                        reason: "backup does not match the original".into(),
                    });
                }
                create_dirs(parent_of(&entry.path), 0o777)?;
                replace(&entry.path, &data, entry.mode)?;
            }
            None => {
                fs::remove_file(&entry.path).map_err(io_error(&entry.path))?;
                sync_dir(parent_of(&entry.path))?;
            }
        }
    }
    for created in &entry.created_dirs {
        // Fails harmlessly if the directory is not empty or was never made.
        let _ = fs::remove_dir(created);
    }
    Ok(true)
}

fn remove_temp_files(path: &Path) -> Result<(), Error> {
    let parent = parent_of(path);
    let prefix = temp_prefix(path);
    let entries = match fs::read_dir(parent) {
        Ok(entries) => entries,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(io_error(parent)(e)),
    };
    for entry in entries {
        let entry = entry.map_err(io_error(parent))?;
        let name = entry.file_name();
        if name
            .as_encoded_bytes()
            .starts_with(prefix.as_encoded_bytes())
        {
            fs::remove_file(entry.path()).map_err(io_error(&entry.path()))?;
        }
    }
    Ok(())
}

/// Keeps the journal and backups of a conflicted rollback without blocking later work.
fn set_aside(dir: &Path) -> Result<PathBuf, Error> {
    let conflicts = dir.join("conflicts");
    create_dirs(&conflicts, 0o700)?;
    let kept = (1..)
        .map(|n: u32| conflicts.join(n.to_string()))
        .find(|p| !p.exists())
        .expect("unbounded range");
    let current = dir.join("current");
    fs::rename(&current, &kept).map_err(io_error(&current))?;
    sync_dir(&conflicts)?;
    sync_dir(dir)?;
    Ok(kept)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::fsutil::testing::{crash_child, is_crash_child};

    struct Fixture {
        _temp: tempfile::TempDir,
        root: PathBuf,
    }

    impl Fixture {
        /// `old` and `gone` exist; `sub/new` does not.
        fn new() -> Fixture {
            let temp = tempfile::tempdir().unwrap();
            let root = temp.path().to_path_buf();
            fs::write(root.join("old"), "original").unwrap();
            fs::write(root.join("gone"), "keep me").unwrap();
            Fixture { _temp: temp, root }
        }

        fn assert_untouched(&self) {
            assert_eq!(fs::read(self.root.join("old")).unwrap(), b"original");
            assert_eq!(fs::read(self.root.join("gone")).unwrap(), b"keep me");
            assert!(!self.root.join("sub").exists());
        }
    }

    fn change(tx: &mut Transaction, root: &Path) {
        tx.write(&root.join("old"), b"first", 0o600).unwrap();
        tx.write(&root.join("old"), b"second", 0o600).unwrap();
        tx.write(&root.join("sub/deep/new"), b"new", 0o600).unwrap();
        tx.remove(&root.join("gone")).unwrap();
    }

    #[test]
    fn commit_keeps_changes() {
        let f = Fixture::new();
        let mut tx = Transaction::begin(&f.root.join("state")).unwrap();
        change(&mut tx, &f.root);
        tx.commit().unwrap();
        Transaction::begin(&f.root.join("state")).unwrap();
        assert_eq!(fs::read(f.root.join("old")).unwrap(), b"second");
        assert_eq!(fs::read(f.root.join("sub/deep/new")).unwrap(), b"new");
        assert!(!f.root.join("gone").exists());
        assert!(!f.root.join("state/tx/current").exists());
    }

    #[test]
    fn rollback_and_drop_restore() {
        let f = Fixture::new();
        let mut tx = Transaction::begin(&f.root.join("state")).unwrap();
        change(&mut tx, &f.root);
        tx.rollback().unwrap();
        f.assert_untouched();

        let mut tx = Transaction::begin(&f.root.join("state")).unwrap();
        change(&mut tx, &f.root);
        drop(tx);
        f.assert_untouched();
    }

    #[test]
    fn crashed_transaction_is_rolled_back_by_the_next() {
        if is_crash_child() {
            let root = PathBuf::from(std::env::var_os("AIFX_TEST_ROOT").unwrap());
            let mut tx = Transaction::begin(&root.join("state")).unwrap();
            change(&mut tx, &root);
            std::process::abort();
        }
        let f = Fixture::new();
        crash_child(
            "fsutil::tx::tests::crashed_transaction_is_rolled_back_by_the_next",
            &[("AIFX_TEST_ROOT", f.root.as_os_str())],
        );
        assert_eq!(fs::read(f.root.join("old")).unwrap(), b"second");
        Transaction::begin(&f.root.join("state")).unwrap();
        f.assert_untouched();
    }

    #[test]
    fn later_user_edits_are_not_overwritten() {
        let f = Fixture::new();
        let state = f.root.join("state");
        let mut tx = Transaction::begin(&state).unwrap();
        change(&mut tx, &f.root);
        fs::write(f.root.join("old"), "edited by the user").unwrap();

        let Err(Error::Conflict { paths, backups }) = tx.rollback() else {
            panic!("expected a conflict");
        };
        assert_eq!(paths, [f.root.join("old")]);
        assert_eq!(fs::read(f.root.join("old")).unwrap(), b"edited by the user");
        assert_eq!(fs::read(f.root.join("gone")).unwrap(), b"keep me");
        assert_eq!(fs::read(backups.join("backups/0")).unwrap(), b"original");
        // Reported once; later transactions are not blocked.
        Transaction::begin(&state).unwrap();
    }

    #[test]
    fn only_one_transaction_at_a_time() {
        let dir = tempfile::tempdir().unwrap();
        let _first = Transaction::begin(dir.path()).unwrap();
        assert!(matches!(Transaction::begin(dir.path()), Err(Error::Locked)));
    }
}
