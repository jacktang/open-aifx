//! Puts skill files where agents look for them, touching only what aifx owns.

use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use super::payload::File;
use super::resolve::Package;
use crate::agents::{AGENTS, Agent};
use crate::exit::{Code, Error};
use crate::fsutil::{Ledger, Status, Transaction};
use crate::paths::Dirs;

/// Which owned skills that are no longer listed get removed.
pub enum Prune<'a> {
    /// All of them.
    All,
    /// Only these, by name.
    Only(&'a [String]),
}

/// The home directory or one project.
pub struct Placement {
    pub base: PathBuf,
    pub project: bool,
}

#[derive(Debug, Default)]
pub struct Change {
    pub written: Vec<PathBuf>,
    pub removed: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

pub fn ledger_path(dirs: &Dirs) -> PathBuf {
    dirs.data.join("ledger.json")
}

impl Placement {
    fn skills_dir(&self, agent: &Agent) -> PathBuf {
        agent.skills_dir(&self.base, self.project)
    }

    fn owner(&self, id: &str) -> String {
        format!("skill/{id}@{}", self.base.display())
    }

    /// The files each owner should have, by target path.
    fn wanted(&self, skills: &[&Package]) -> BTreeMap<PathBuf, (String, File)> {
        let mut wanted = BTreeMap::new();
        for package in skills {
            let locked = &package.locked;
            for agent in &AGENTS {
                if !locked.agents.is_empty()
                    && !locked
                        .agents
                        .iter()
                        .any(|a| crate::agents::find(a).is_some_and(|a| a.id == agent.id))
                {
                    continue;
                }
                let dir = self.skills_dir(agent).join(&locked.id);
                let mut files = package.payload.files.clone();
                // Placed copies are rebuilt from the lock file, so they need not be committed.
                if self.project && package.payload.get(".gitignore").is_none() {
                    files.push(File {
                        path: ".gitignore".into(),
                        data: b"# Placed by aifx from .aifx/lock.yaml\n*\n".to_vec(),
                        executable: false,
                    });
                }
                for file in files {
                    wanted.insert(dir.join(&file.path), (self.owner(&locked.id), file));
                }
            }
        }
        wanted
    }

    /// Refuses a symlink anywhere between the trusted starting point and `path`.
    fn check_links(&self, path: &Path) -> Result<(), Error> {
        // Users may link their own `~/.claude`; a repository may not link anything.
        let trusted: Vec<PathBuf> = if self.project {
            vec![self.base.clone()]
        } else {
            AGENTS.iter().map(|a| self.skills_dir(a)).collect()
        };
        for part in path.ancestors() {
            if trusted.iter().any(|t| t == part) {
                break;
            }
            if fs::symlink_metadata(part).is_ok_and(|m| m.is_symlink()) {
                return Err(Error::new(
                    Code::Conflict,
                    format!(
                        "{} is a symlink; aifx will not write through it",
                        part.display()
                    ),
                ));
            }
        }
        Ok(())
    }
}

/// The agents whose skill directory can take `package` without disturbing a file that
/// someone else wrote or edited.
pub fn free_agents(
    dirs: &Dirs,
    placement: &Placement,
    package: &Package,
) -> Result<Vec<&'static str>, Error> {
    let ledger = Ledger::load(&ledger_path(dirs))?;
    let owner = placement.owner(&package.locked.id);
    let mut free = Vec::new();
    for agent in &AGENTS {
        let dir = placement.skills_dir(agent).join(&package.locked.id);
        let ours = ledger
            .entries()
            .any(|(p, o)| o == owner && p.starts_with(&dir));
        let occupied = fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some());
        let mut usable = placement.check_links(&dir.join("SKILL.md")).is_ok();
        for file in &package.payload.files {
            let target = dir.join(&file.path);
            let same = fs::read(&target).is_ok_and(|data| data == file.data);
            usable &= same
                || match ledger.status(&target)? {
                    Status::Clean | Status::Missing => true,
                    Status::Modified => false,
                    Status::Unowned => (ours || !occupied) && !target.exists(),
                };
        }
        if usable {
            free.push(agent.id);
        }
    }
    Ok(free)
}

/// Makes the skills at `placement` match `skills`, and removes the unlisted skills that
/// `prune` selects. All changes are part of `tx`.
pub fn place(
    dirs: &Dirs,
    tx: &mut Transaction,
    placement: &Placement,
    skills: &[&Package],
    prune: Prune,
) -> Result<Change, Error> {
    let path = ledger_path(dirs);
    let mut ledger = Ledger::load(&path)?;
    let mut change = Change::default();
    let mut wanted = placement.wanted(skills);
    leave_foreign(placement, &ledger, skills, &mut wanted)?;
    let mut claimed = false;

    let suffix = format!("@{}", placement.base.display());
    let keep: Vec<String> = skills
        .iter()
        .map(|s| placement.owner(&s.locked.id))
        .collect();
    let stale: Vec<PathBuf> = ledger
        .entries()
        .filter(|(p, owner)| {
            owner.starts_with("skill/")
                && owner.ends_with(&suffix)
                && !wanted.contains_key(*p)
                && (keep.iter().any(|k| k == owner)
                    || match prune {
                        Prune::All => true,
                        Prune::Only(names) => names.iter().any(|n| placement.owner(n) == *owner),
                    })
        })
        .map(|(p, _)| p.to_path_buf())
        .collect();

    for target in stale {
        placement.check_links(&target)?;
        match ledger.status(&target)? {
            Status::Clean => {
                tx.remove(&target)?;
                change.removed.push(target.clone());
            }
            Status::Modified => change.warnings.push(format!(
                "{} was edited, so it is kept and no longer managed",
                target.display()
            )),
            Status::Missing | Status::Unowned => {}
        }
        ledger.release(&target);
        claimed = true;
    }
    // A directory may be about to become a file. Rollback recreates what it needs.
    tidy(placement, &change.removed);

    for (target, (owner, file)) in &wanted {
        placement.check_links(target)?;
        let refuse = |why: &str| Error::new(Code::Conflict, format!("{}: {why}", target.display()));
        let current = match fs::symlink_metadata(target) {
            Ok(meta) if meta.is_file() => Some((
                fs::read(target).map_err(|e| refuse(&e.to_string()))?,
                meta.permissions().mode() & 0o111 != 0,
            )),
            Ok(_) => return Err(refuse("something other than a file is there")),
            Err(_) => None,
        };
        let same = current.as_ref().is_some_and(|c| c.0 == file.data);
        let same_mode = current.as_ref().is_some_and(|c| c.1 == file.executable);
        match ledger.status(target)? {
            // Someone else's identical file is left alone and stays theirs.
            Status::Unowned if same => continue,
            Status::Unowned if current.is_some() => {
                return Err(refuse(
                    "a different file that aifx does not own is already there",
                ));
            }
            Status::Modified if !same => return Err(refuse("it was edited after aifx wrote it")),
            _ => {}
        }
        if !(same && same_mode) {
            // Removing first lets the new permissions apply.
            tx.remove(target)?;
            let mode = if file.executable { 0o755 } else { 0o644 };
            tx.write(target, &file.data, mode)?;
            change.written.push(target.clone());
        }
        ledger.claim(target, owner, &file.data)?;
        claimed = true;
    }

    if claimed {
        ledger.save(tx, &path)?;
    }
    Ok(change)
}

/// A skill directory that aifx owns nothing in belongs to someone else. If it already
/// holds this exact skill it is left as it is; otherwise the installation is refused.
fn leave_foreign(
    placement: &Placement,
    ledger: &Ledger,
    skills: &[&Package],
    wanted: &mut BTreeMap<PathBuf, (String, File)>,
) -> Result<(), Error> {
    for package in skills {
        let owner = placement.owner(&package.locked.id);
        for agent in &AGENTS {
            let dir = placement.skills_dir(agent).join(&package.locked.id);
            let occupied = fs::read_dir(&dir).is_ok_and(|mut d| d.next().is_some());
            let ours = ledger
                .entries()
                .any(|(p, o)| o == owner && p.starts_with(&dir));
            if !occupied || ours || !wanted.keys().any(|p| p.starts_with(&dir)) {
                continue;
            }
            placement.check_links(&dir.join("SKILL.md"))?;
            let identical = package
                .payload
                .files
                .iter()
                .all(|f| fs::read(dir.join(&f.path)).is_ok_and(|data| data == f.data));
            if !identical {
                return Err(Error::new(
                    Code::Conflict,
                    format!(
                        "{}: a skill that aifx does not own is already there",
                        dir.display()
                    ),
                ));
            }
            wanted.retain(|p, _| !p.starts_with(&dir));
        }
    }
    Ok(())
}

/// Removes directories left empty by removed files. Call after committing.
pub fn tidy(placement: &Placement, removed: &[PathBuf]) {
    for path in removed {
        for dir in path.ancestors().skip(1) {
            let is_skills_dir = AGENTS.iter().any(|a| placement.skills_dir(a) == dir);
            if is_skills_dir || fs::remove_dir(dir).is_err() {
                break;
            }
        }
    }
}
