use std::ffi::OsString;
use std::fs::{self, DirBuilder, File, Permissions};
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::path::Path;

use super::{Error, io_error};

/// Replaces `path` so that readers see either the old or the new content.
/// An existing file keeps its permissions; `mode` applies to new files.
pub fn write_file(path: &Path, data: &[u8], mode: u32) -> Result<(), Error> {
    let mode = existing_mode(path)?.unwrap_or(mode);
    replace(path, data, mode)
}

/// Permissions of the file at `path`, or `None` if nothing is there.
pub(super) fn existing_mode(path: &Path) -> Result<Option<u32>, Error> {
    match fs::symlink_metadata(path) {
        Ok(meta) if meta.is_file() => Ok(Some(meta.permissions().mode() & 0o7777)),
        Ok(_) => Err(Error::UnsafeTarget(path.to_path_buf())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io_error(path)(e)),
    }
}

pub(super) fn temp_prefix(path: &Path) -> OsString {
    let mut prefix = OsString::from(".");
    prefix.push(path.file_name().unwrap_or_default());
    prefix.push(".aifx-tmp-");
    prefix
}

pub(super) fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    }
}

pub(super) fn sync_dir(dir: &Path) -> Result<(), Error> {
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(io_error(dir))
}

/// Like `create_dir_all`, and makes the new directory entries durable.
pub(super) fn create_dirs(dir: &Path, mode: u32) -> Result<(), Error> {
    let missing: Vec<_> = dir
        .ancestors()
        .take_while(|p| !p.as_os_str().is_empty() && !p.exists())
        .collect();
    DirBuilder::new()
        .recursive(true)
        .mode(mode)
        .create(dir)
        .map_err(io_error(dir))?;
    missing.iter().try_for_each(|p| sync_dir(parent_of(p)))
}

/// Atomic replacement with exactly `mode`.
pub(super) fn replace(path: &Path, data: &[u8], mode: u32) -> Result<(), Error> {
    let dir = parent_of(path);
    let mut temp = tempfile::Builder::new()
        .prefix(&temp_prefix(path))
        .tempfile_in(dir)
        .map_err(io_error(dir))?;
    temp.write_all(data).map_err(io_error(path))?;
    temp.as_file()
        .set_permissions(Permissions::from_mode(mode))
        .map_err(io_error(path))?;
    temp.as_file().sync_all().map_err(io_error(path))?;
    #[cfg(test)]
    tests::before_rename();
    temp.persist(path).map_err(|e| io_error(path)(e.error))?;
    sync_dir(dir)
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;
    use crate::fsutil::testing::{crash_child, is_crash_child};

    pub(super) fn before_rename() {
        if std::env::var_os("AIFX_TEST_ABORT_BEFORE_RENAME").is_some() {
            std::process::abort();
        }
    }

    #[test]
    fn creates_and_replaces_keeping_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        write_file(&path, b"one", 0o600).unwrap();
        assert_eq!(existing_mode(&path).unwrap(), Some(0o600));
        write_file(&path, b"two", 0o644).unwrap();
        assert_eq!(fs::read(&path).unwrap(), b"two");
        assert_eq!(existing_mode(&path).unwrap(), Some(0o600));
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[test]
    fn refuses_symlinks_and_directories() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        let link = dir.path().join("link");
        fs::write(&target, "safe").unwrap();
        std::os::unix::fs::symlink(&target, &link).unwrap();
        for path in [link.as_path(), dir.path()] {
            let result = write_file(path, b"x", 0o600);
            assert!(matches!(result, Err(Error::UnsafeTarget(_))));
        }
        assert_eq!(fs::read(&target).unwrap(), b"safe");
    }

    /// The M0 exit criterion: a process killed mid-write leaves the original intact.
    #[test]
    fn interrupted_write_leaves_original() {
        if is_crash_child() {
            let path = std::env::var_os("AIFX_TEST_PATH").unwrap();
            let _ = write_file(Path::new(&path), b"half-done", 0o600);
            unreachable!("the process should have aborted");
        }
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("f");
        fs::write(&path, "original").unwrap();
        crash_child(
            "fsutil::atomic::tests::interrupted_write_leaves_original",
            &[
                ("AIFX_TEST_PATH", path.as_os_str()),
                ("AIFX_TEST_ABORT_BEFORE_RENAME", "1".as_ref()),
            ],
        );
        assert_eq!(fs::read(&path).unwrap(), b"original");
    }
}
