//! Bare Git caches, read without ever checking files out.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use crate::config::config_error;
use crate::exit::{Code, Error};
use crate::fsutil::sha256;

pub struct Repo {
    dir: PathBuf,
    url: String,
}

/// One file in a tree, with its path relative to the listed directory.
pub struct Entry {
    pub path: String,
    pub executable: bool,
    pub size: u64,
}

impl Repo {
    pub fn cached(cache: &Path, url: &str) -> Result<Repo, Error> {
        if url.starts_with('-') {
            return Err(config_error(url, "invalid Git URL"));
        }
        Ok(Repo {
            dir: cache.join(sha256(url.as_bytes())),
            url: url.to_string(),
        })
    }

    fn run(&self, args: &[&str]) -> Result<Output, Error> {
        Command::new("git")
            .arg("--git-dir")
            .arg(&self.dir)
            .args(args)
            // Excludes transports such as `ext::` that run commands.
            .env("GIT_ALLOW_PROTOCOL", "file:git:http:https:ssh")
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GIT_LITERAL_PATHSPECS", "1")
            .output()
            .map_err(|e| config_error(&self.url, format!("cannot run git: {e}")))
    }

    fn ok(&self, args: &[&str]) -> Result<Vec<u8>, Error> {
        let out = self.run(args)?;
        if out.status.success() {
            return Ok(out.stdout);
        }
        Err(Error::new(
            Code::Unavailable,
            format!(
                "{}: {}",
                self.url,
                String::from_utf8_lossy(&out.stderr).trim()
            ),
        ))
    }

    fn fetch(&self, what: &str) -> Result<(), Error> {
        fs::create_dir_all(&self.dir).map_err(|e| config_error(&self.url, e))?;
        self.ok(&["init", "--quiet", "--bare"])?;
        self.ok(&["fetch", "--quiet", "--depth", "1", &self.url, what])
            .map(drop)
    }

    /// Fetches `rev`, a full commit ID, unless it is already cached.
    pub fn ensure(&self, rev: &str) -> Result<(), Error> {
        if rev.len() != 40 || !rev.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err(config_error(
                &self.url,
                "`rev` must be a full 40-character commit ID",
            ));
        }
        let commit = format!("{rev}^{{commit}}");
        if self.run(&["cat-file", "-e", &commit])?.status.success() {
            return Ok(());
        }
        self.fetch(rev)?;
        self.keep(rev)
    }

    /// Fetches the tip of the default branch and returns its commit ID.
    pub fn fetch_head(&self) -> Result<String, Error> {
        fs::create_dir_all(&self.dir).map_err(|e| config_error(&self.url, e))?;
        self.fetch("HEAD")?;
        let out = self.ok(&["rev-parse", "FETCH_HEAD"])?;
        let rev = String::from_utf8_lossy(&out).trim().to_string();
        self.keep(&rev)?;
        Ok(rev)
    }

    /// A ref stops `git gc` from discarding a commit that a lock file names.
    fn keep(&self, rev: &str) -> Result<(), Error> {
        self.ok(&["update-ref", &format!("refs/aifx/{rev}"), rev])
            .map(drop)
    }

    pub fn blob(&self, rev: &str, path: &str) -> Result<Vec<u8>, Error> {
        self.ok(&["cat-file", "blob", &format!("{rev}:{path}")])
    }

    /// The files below `dir`. Symlinks and submodules are refused.
    pub fn files(&self, rev: &str, dir: &str) -> Result<Vec<Entry>, Error> {
        let tree = format!("{rev}:{dir}");
        let out = self.ok(&["ls-tree", "-r", "-z", "-l", "--full-tree", &tree])?;
        let bad = |why: &str| config_error(&format!("{}:{dir}", self.url), why);
        out.split(|b| *b == 0)
            .filter(|line| !line.is_empty())
            .map(|line| {
                let line = std::str::from_utf8(line).map_err(|_| bad("file name is not UTF-8"))?;
                let (meta, path) = line
                    .split_once('\t')
                    .ok_or_else(|| bad("unreadable tree"))?;
                let mut fields = meta.split_whitespace();
                let executable = match fields.next() {
                    Some("100644") => false,
                    Some("100755") => true,
                    _ => return Err(bad("symlinks and submodules are not allowed")),
                };
                let size = fields
                    .nth(2)
                    .and_then(|s| s.parse().ok())
                    .ok_or_else(|| bad("unreadable tree"))?;
                Ok(Entry {
                    path: path.to_string(),
                    executable,
                    size,
                })
            })
            .collect()
    }
}
