//! The files of one package, held in memory, checked and checksummed.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use sha2::{Digest, Sha256};

use crate::config::config_error;
use crate::exit::Error;

const MAX_FILES: usize = 500;
const MAX_BYTES: u64 = 10 << 20;

#[derive(Debug, Clone)]
pub struct File {
    /// Relative, `/`-separated and already checked.
    pub path: String,
    pub data: Vec<u8>,
    pub executable: bool,
}

#[derive(Debug, Clone)]
pub struct Payload {
    pub files: Vec<File>,
}

impl Payload {
    pub fn new(mut files: Vec<File>, what: &str) -> Result<Payload, Error> {
        for file in &files {
            check_path(&file.path, what)?;
        }
        files.sort_by(|a, b| a.path.cmp(&b.path));
        Ok(Payload { files })
    }

    /// Fails before reading if a package is unreasonably large.
    pub fn check_size(count: usize, bytes: u64, what: &str) -> Result<(), Error> {
        if count > MAX_FILES || bytes > MAX_BYTES {
            return Err(config_error(
                what,
                "a package is limited to 500 files and 10 MiB",
            ));
        }
        Ok(())
    }

    pub fn get(&self, path: &str) -> Option<&File> {
        self.files.iter().find(|f| f.path == path)
    }

    pub fn checksum(&self) -> String {
        let mut hash = Sha256::new();
        for file in &self.files {
            // Lengths keep neighbouring fields from running into each other.
            hash.update((file.path.len() as u64).to_le_bytes());
            hash.update(file.path.as_bytes());
            hash.update([u8::from(file.executable)]);
            hash.update((file.data.len() as u64).to_le_bytes());
            hash.update(&file.data);
        }
        hash.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Reads a directory, refusing symlinks and special files.
    pub fn from_dir(root: &Path) -> Result<Payload, Error> {
        let what = root.display().to_string();
        let fail = |e: std::io::Error| config_error(&what, e);
        let mut files = Vec::new();
        let mut total = 0;
        let mut pending = vec![String::new()];
        while let Some(prefix) = pending.pop() {
            for entry in fs::read_dir(root.join(&prefix)).map_err(fail)? {
                let entry = entry.map_err(fail)?;
                let name = entry.file_name();
                let name = name
                    .to_str()
                    .ok_or_else(|| config_error(&what, "file name is not UTF-8"))?;
                let path = if prefix.is_empty() {
                    name.to_string()
                } else {
                    format!("{prefix}/{name}")
                };
                let meta = entry.metadata().map_err(fail)?;
                if meta.is_dir() {
                    check_path(&path, &what)?;
                    pending.push(path);
                } else if meta.is_file() {
                    total += meta.len();
                    Payload::check_size(files.len() + 1, total, &what)?;
                    files.push(File {
                        data: fs::read(entry.path()).map_err(fail)?,
                        executable: meta.permissions().mode() & 0o111 != 0,
                        path,
                    });
                } else {
                    return Err(config_error(
                        &what,
                        "symlinks and special files are not allowed",
                    ));
                }
            }
        }
        Payload::new(files, &what)
    }

    /// The copy kept under `store/<checksum>`, if it is intact.
    pub fn stored(store: &Path, checksum: &str) -> Option<Payload> {
        if checksum.len() != 64 || !checksum.bytes().all(|b| b.is_ascii_hexdigit()) {
            return None;
        }
        Payload::from_dir(&store.join(checksum))
            .ok()
            .filter(|p| p.checksum() == checksum)
    }

    /// Keeps a copy, so that a locked version stays available offline.
    pub fn save(&self, store: &Path) -> Result<(), Error> {
        let checksum = self.checksum();
        if Payload::stored(store, &checksum).is_some() {
            return Ok(());
        }
        let what = store.display().to_string();
        let fail = |e: std::io::Error| config_error(&what, e);
        fs::create_dir_all(store).map_err(fail)?;
        let temp = tempfile::tempdir_in(store).map_err(fail)?;
        for file in &self.files {
            let path = temp.path().join(&file.path);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).map_err(fail)?;
            }
            fs::write(&path, &file.data).map_err(fail)?;
            let mode = if file.executable { 0o755 } else { 0o644 };
            fs::set_permissions(&path, fs::Permissions::from_mode(mode)).map_err(fail)?;
        }
        let target = store.join(&checksum);
        match fs::remove_dir_all(&target) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(fail(e)),
            _ => {}
        }
        fs::rename(temp.path(), target).map_err(fail)
    }
}

/// Refuses anything that could leave the package directory or act as configuration.
pub fn check_path(path: &str, what: &str) -> Result<(), Error> {
    let shown = path.escape_default();
    for part in path.split('/') {
        let bad = matches!(part, "" | "." | "..")
            || part.eq_ignore_ascii_case(".git")
            || part.contains('\\')
            || part.chars().any(char::is_control);
        if bad {
            return Err(config_error(what, format!("unsafe path `{shown}`")));
        }
        if part.eq_ignore_ascii_case(".mcp.json") {
            return Err(config_error(
                what,
                "`.mcp.json` is not allowed; MCP servers are declared in plugin.yaml",
            ));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn refuses_unsafe_paths() {
        for path in [
            "../x",
            "a/../x",
            "/x",
            "a//b",
            ".git/config",
            "a/.MCP.json",
            "a\\b",
        ] {
            assert!(check_path(path, "t").is_err(), "{path}");
        }
        check_path("scripts/.gitignore", "t").unwrap();
    }

    #[test]
    fn stored_copies_are_verified() {
        let dir = tempfile::tempdir().unwrap();
        let file = File {
            path: "a/b".into(),
            data: b"x".to_vec(),
            executable: true,
        };
        let payload = Payload::new(vec![file], "t").unwrap();
        payload.save(dir.path()).unwrap();
        let checksum = payload.checksum();
        assert!(Payload::stored(dir.path(), &checksum).is_some());
        fs::write(dir.path().join(&checksum).join("a/b"), "tampered").unwrap();
        assert!(Payload::stored(dir.path(), &checksum).is_none());
    }
}
