//! Safe changes to files: atomic writes, recoverable transactions and ownership.

mod atomic;
mod ledger;
#[cfg(test)]
mod testing;
mod tx;

pub use atomic::write_file;
pub use ledger::{Ledger, Status};
pub use tx::Transaction;

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use sha2::{Digest, Sha256};

use crate::exit::{self, Code};

#[derive(Debug)]
pub enum Error {
    Io {
        path: PathBuf,
        source: io::Error,
    },
    /// The target is a symlink or not a regular file.
    UnsafeTarget(PathBuf),
    RelativePath(PathBuf),
    /// Another aifx process holds the transaction lock.
    Locked,
    /// Files changed since aifx wrote them; they were left alone.
    Conflict {
        paths: Vec<PathBuf>,
        backups: PathBuf,
    },
    Corrupt {
        path: PathBuf,
        reason: String,
    },
    Owned {
        path: PathBuf,
        owner: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io { path, source } => write!(f, "{}: {source}", path.display()),
            Error::UnsafeTarget(p) => {
                write!(
                    f,
                    "{}: refusing to replace a symlink or special file",
                    p.display()
                )
            }
            Error::RelativePath(p) => write!(f, "{}: path must be absolute", p.display()),
            Error::Locked => write!(f, "another aifx process is changing files"),
            Error::Conflict { paths, backups } => {
                let list: Vec<_> = paths.iter().map(|p| p.display().to_string()).collect();
                write!(
                    f,
                    "not restored because they changed since aifx wrote them: {}; originals are in {}",
                    list.join(", "),
                    backups.display()
                )
            }
            Error::Corrupt { path, reason } => write!(f, "{}: {reason}", path.display()),
            Error::Owned { path, owner } => {
                write!(f, "{}: already owned by {owner}", path.display())
            }
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Error::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

impl From<Error> for exit::Error {
    fn from(e: Error) -> Self {
        let code = match e {
            Error::Locked | Error::Conflict { .. } | Error::Owned { .. } => Code::Conflict,
            _ => Code::Failure,
        };
        exit::Error::new(code, e.to_string())
    }
}

fn io_error(path: &Path) -> impl FnOnce(io::Error) -> Error + '_ {
    move |source| Error::Io {
        path: path.to_path_buf(),
        source,
    }
}

pub(crate) fn sha256(data: &[u8]) -> String {
    Sha256::digest(data)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}
