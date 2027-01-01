//! What is declared here, resolved to exact packages, and put into place.

use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::config::{
    Context, Item, Layer, bare, config_error, merge, project_root, reject_symlinks,
};
use crate::exit::{Code, Error};
use crate::fsutil::Ledger;
use crate::fsutil::{Transaction, sha256};
use crate::packages::{
    self, Change, File, Fresh, Kind, Lock, Locked, Origin, Package, Payload, Placement, Prune,
    Registry, Request, Resolution,
};

/// A project file that needs approval before it is acted on.
pub struct Untrusted {
    pub source: String,
    pub path: Option<PathBuf>,
    pub hash: String,
    pub text: String,
}

pub struct ProjectLock {
    pub lock: Lock,
    pub trusted: bool,
    text: String,
}

pub struct Workspace {
    pub ctx: Context,
    pub layers: Vec<Layer>,
    pub user_lock: Lock,
    pub project_lock: Option<ProjectLock>,
}

/// What an update re-resolves.
#[derive(Default)]
pub struct Renew {
    /// The project scope is being updated, rather than the user's.
    pub project: bool,
    pub unpin: BTreeSet<(Kind, String)>,
    pub fresh: Fresh,
}

/// The packages for the home directory and for this project.
#[derive(Default)]
pub struct Plan {
    pub home: Resolution,
    pub project: Resolution,
}

impl Workspace {
    pub fn load(ctx: Context) -> Result<Workspace, Error> {
        let layers = crate::config::load(&ctx)?;
        let mut workspace = Workspace {
            ctx,
            layers,
            user_lock: Lock::default(),
            project_lock: None,
        };
        let path = workspace.user_lock_path();
        if let Some(text) = Lock::read(&path)? {
            workspace.user_lock = Lock::parse(&text, &path)?;
        }
        let path = workspace.project_lock_path();
        if !workspace.ctx.skip_project && path != workspace.user_lock_path() {
            reject_symlinks(&path)?;
            if let Some(text) = Lock::read(&path)? {
                let trust = crate::config::TrustStore::load(&workspace.ctx.dirs)?;
                workspace.project_lock = Some(ProjectLock {
                    lock: Lock::parse(&text, &path)?,
                    trusted: trust.is_trusted(&path, &sha256(text.as_bytes())),
                    text,
                });
            }
        }
        Ok(workspace)
    }

    /// The Git root, or the current directory outside a repository.
    pub fn project_base(&self) -> PathBuf {
        project_root(&self.ctx.cwd)
            .unwrap_or(&self.ctx.cwd)
            .to_path_buf()
    }

    pub fn user_lock_path(&self) -> PathBuf {
        self.ctx.dirs.config.join("lock.yaml")
    }

    pub fn project_lock_path(&self) -> PathBuf {
        self.project_base().join(".aifx/lock.yaml")
    }

    pub fn untrusted(&self) -> Vec<Untrusted> {
        let mut list: Vec<Untrusted> = self
            .layers
            .iter()
            .filter(|l| !l.trusted)
            .map(|l| Untrusted {
                source: l.source.clone(),
                path: l.path.clone(),
                hash: l.hash.clone(),
                text: l.text.clone(),
            })
            .collect();
        if let Some(lock) = self.project_lock.as_ref().filter(|l| !l.trusted) {
            let path = self.project_lock_path();
            list.push(Untrusted {
                source: path.display().to_string(),
                path: Some(path),
                hash: sha256(lock.text.as_bytes()),
                text: lock.text.clone(),
            });
        }
        list
    }

    /// Treats the project files as trusted, once the user has approved them, and returns
    /// what to record.
    pub fn approve(&mut self) -> Vec<(PathBuf, String)> {
        let approved = self
            .untrusted()
            .into_iter()
            .filter_map(|u| Some((u.path?, u.hash)))
            .collect();
        self.layers.iter_mut().for_each(|l| l.trusted = true);
        if let Some(lock) = &mut self.project_lock {
            lock.trusted = true;
        }
        approved
    }

    /// Registered marketplaces, plus those declared by trusted configuration.
    pub fn markets(&self, project: bool) -> Result<BTreeMap<String, Origin>, Error> {
        let mut markets = Registry::load(&self.ctx.dirs)?.marketplaces;
        let layers = self
            .layers
            .iter()
            .filter(|l| l.trusted && (project || !l.kind.is_project()));
        for layer in layers {
            for (name, origin) in &layer.doc.marketplaces {
                packages::check_id(name)?;
                // Otherwise a repository could redirect a name the user relies on.
                if markets.get(name).is_some_and(|known| known != origin) {
                    return Err(config_error(
                        &layer.source,
                        format!("marketplace `{name}` is already defined with another source"),
                    ));
                }
                markets.insert(name.clone(), origin.clone());
            }
        }
        Ok(markets)
    }

    /// Declared packages: those of the user, team and organization, or those of the project.
    /// The two are merged separately, so that declaring something personally does not
    /// drop it from what the project records for others.
    pub fn requests(&self, project: bool) -> Vec<Request> {
        let resolved = merge(
            self.layers
                .iter()
                .filter(|l| l.kind.is_project() == project),
        );
        // You can still switch off a skill that a project declares.
        let off: Vec<&str> = self
            .layers
            .iter()
            .filter(|l| project && !l.kind.is_project())
            .flat_map(|l| &l.doc.skills)
            .filter(|s| s.disabled)
            .map(|s| bare(&s.id))
            .collect();
        let pick = |kind: Kind, items: &[Item]| -> Vec<Request> {
            items
                .iter()
                .filter(|i| kind == Kind::Plugin || !off.contains(&bare(&i.id)))
                .map(|i| Request {
                    kind,
                    id: i.id.clone(),
                    version: i
                        .spec
                        .get("version")
                        .and_then(|v| v.as_str())
                        .map(str::to_string),
                })
                .collect()
        };
        let mut requests = pick(Kind::Plugin, &resolved.plugins);
        requests.extend(pick(Kind::Skill, &resolved.skills));
        requests
    }

    /// Resolves what is declared. `project` is false to leave the project out.
    pub fn plan(&self, project: bool, renew: &Renew) -> Result<Plan, Error> {
        // An update unpins only the scope being updated.
        let without = |lock: &Lock, unpin: bool| {
            let mut lock = lock.clone();
            lock.packages
                .retain(|p| !(unpin && renew.unpin.contains(&(p.kind, p.id.clone()))));
            lock
        };
        let home_requests = self.requests(false);
        let mut plan = Plan::default();
        if !home_requests.is_empty() {
            let user = without(&self.user_lock, !renew.project);
            plan.home = packages::resolve(
                &self.ctx.dirs,
                &self.markets(false)?,
                &[&user],
                &home_requests,
                &renew.fresh,
            )?;
        }
        let project_requests = if project {
            self.requests(true)
        } else {
            Vec::new()
        };
        if !project_requests.is_empty() {
            let mut locks: Vec<Lock> = self
                .project_lock
                .iter()
                .map(|l| without(&l.lock, renew.project))
                .collect();
            locks.push(without(&self.user_lock, renew.project));
            plan.project = packages::resolve(
                &self.ctx.dirs,
                &self.markets(true)?,
                &locks.iter().collect::<Vec<_>>(),
                &project_requests,
                &renew.fresh,
            )?;
        }
        Ok(plan)
    }

    /// Whether trusted configuration declares MCP servers, at home or in the project.
    pub fn declares_mcp(&self, project: bool) -> bool {
        let resolved = merge(
            self.layers
                .iter()
                .filter(|l| l.trusted && l.kind.is_project() == project),
        );
        !resolved.servers.is_empty() || !resolved.gateways.is_empty()
    }

    /// Places the planned skills and records the user lock, as part of `tx`.
    /// `dropped` names project skills to remove. Others that are not in the plan stay,
    /// because they may be declared in a directory that was not read this time.
    pub fn apply(
        &self,
        tx: &mut Transaction,
        plan: &Plan,
        dropped: &[String],
        dropped_servers: &[String],
    ) -> Result<Applied, Error> {
        let store = self.ctx.dirs.data.join("packages");
        for package in plan.home.packages.iter().chain(&plan.project.packages) {
            package.payload.save(&store)?;
        }

        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .ok_or_else(|| Error::new(Code::Config, "HOME is not set"))?;
        let home = Placement {
            base: home,
            project: false,
        };
        let project = Placement {
            base: self.project_base(),
            project: true,
        };

        let mut skills: Vec<_> = plan.home.skills().collect();
        // Agents need to be told that `aifx mcp` exists. It goes where nobody else's
        // skill is, and never stands in the way of a command.
        let mut warnings = Vec::new();
        let guide_in_home = self.declares_mcp(false);
        let guide_at = if guide_in_home { &home } else { &project };
        let mut guide = mcp_skill()?;
        let free = packages::free_agents(&self.ctx.dirs, guide_at, &guide)?;
        let wanted = guide_in_home || self.declares_mcp(true);
        if wanted && free.len() < crate::agents::AGENTS.len() {
            warnings.push(format!(
                "a `{MCP_SKILL}` skill that aifx did not write is in the way; it is left as it is"
            ));
        }
        let usable = wanted && !free.is_empty();
        guide.locked.agents = free.into_iter().map(String::from).collect();
        let taken = plan.home.skills().any(|p| p.locked.id == MCP_SKILL);
        if usable && guide_in_home && !taken {
            skills.push(&guide);
        }
        let mut changes = vec![packages::place(
            &self.ctx.dirs,
            tx,
            &home,
            &skills,
            Prune::All,
        )?];
        let mut local: Vec<_> = plan
            .project
            .skills()
            .filter(|p| {
                let same_name = skills.iter().find(|h| h.locked.id == p.locked.id);
                match same_name {
                    Some(h) if h.locked.checksum == p.locked.checksum => false,
                    Some(h) => {
                        warnings.push(format!(
                            "skill `{}` is {} for you and {} in this project; Claude Code uses yours",
                            p.locked.id, h.locked.version, p.locked.version
                        ));
                        true
                    }
                    None => true,
                }
            })
            .collect();
        // A project copy is removed only by `mcp remove`: what this run read may not be
        // everything the project declares.
        if usable && !guide_in_home && !taken {
            local.push(&guide);
        }
        if !same_dir(&project.base, &home.base) {
            changes.push(packages::place(
                &self.ctx.dirs,
                tx,
                &project,
                &local,
                Prune::Only(dropped),
            )?);
        } else if local.iter().any(|p| p.locked.id != MCP_SKILL) {
            return Err(home_is_project());
        }

        let lock = plan.home.lock();
        if lock.packages != self.user_lock.packages {
            write_lock(tx, &self.user_lock_path(), &lock)?;
        }
        warnings.extend(changes.iter().flat_map(|c| c.warnings.clone()));

        // Loaded again, because placing skills has just saved it.
        let ledger_path = packages::ledger_path(&self.ctx.dirs);
        let mut ledger = Ledger::load(&ledger_path)?;
        let servers = super::servers::sync(
            self,
            &home.base,
            &mut ledger,
            Some(&mut *tx),
            dropped_servers,
        )?;
        ledger.save(tx, &ledger_path)?;
        warnings.extend(servers.warnings);
        Ok(Applied {
            changes: vec![home, project].into_iter().zip(changes).collect(),
            servers: servers.written,
            warnings,
        })
    }
}

pub const MCP_SKILL: &str = "aifx-mcp";

/// The skill built into aifx. It is not a marketplace package and is not locked.
fn mcp_skill() -> Result<Package, Error> {
    let file = File {
        path: "SKILL.md".into(),
        data: include_bytes!("../mcp/SKILL.md").to_vec(),
        executable: false,
    };
    let payload = Payload::new(vec![file], MCP_SKILL)?;
    Ok(Package {
        locked: Locked {
            kind: Kind::Skill,
            id: MCP_SKILL.into(),
            version: semver::Version::new(1, 0, 0),
            marketplace: "aifx".into(),
            source: Origin::Path(PathBuf::from("/")),
            rev: None,
            path: String::new(),
            checksum: payload.checksum(),
            agents: Vec::new(),
        },
        payload,
        permissions: Vec::new(),
        description: String::new(),
    })
}

pub struct Applied {
    changes: Vec<(Placement, Change)>,
    /// Agent configuration files whose MCP entries changed.
    servers: Vec<PathBuf>,
    pub warnings: Vec<String>,
}

impl Applied {
    pub fn written(&self) -> impl Iterator<Item = &PathBuf> {
        let skills = self.changes.iter().flat_map(|(_, c)| &c.written);
        skills.chain(&self.servers)
    }

    pub fn removed(&self) -> impl Iterator<Item = &PathBuf> {
        self.changes.iter().flat_map(|(_, c)| &c.removed)
    }

    /// Removes emptied directories. Call after the transaction commits.
    pub fn tidy(&self) {
        for (placement, change) in &self.changes {
            packages::tidy(placement, &change.removed);
        }
    }
}

pub fn same_dir(a: &std::path::Path, b: &std::path::Path) -> bool {
    a == b || matches!((a.canonicalize(), b.canonicalize()), (Ok(a), Ok(b)) if a == b)
}

pub fn home_is_project() -> Error {
    Error::new(
        Code::Usage,
        "the project directory is your home directory; use --scope user",
    )
}

pub fn write_lock(
    tx: &mut Transaction,
    path: &std::path::Path,
    lock: &Lock,
) -> Result<String, Error> {
    let text =
        serde_yaml_ng::to_string(lock).map_err(|e| Error::new(Code::Failure, e.to_string()))?;
    tx.write(path, text.as_bytes(), 0o644)?;
    Ok(text)
}

/// Whether two declared ids name the same package.
pub fn same_name(a: &str, b: &str) -> bool {
    bare(a) == bare(b)
}
