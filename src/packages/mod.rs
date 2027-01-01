//! Skills and plugins: where they come from and where they go.

mod install;
mod lock;
mod manifest;
mod market;
mod payload;
mod resolve;

pub use install::{Change, Placement, Prune, free_agents, ledger_path, place, tidy};
pub use lock::{Lock, Locked};
pub use manifest::{Kind, Listing, PluginManifest, SkillManifest, check_id};
pub use market::{Fresh, Market, Origin, Registry, rev_file};
pub use payload::{File, Payload};
pub use resolve::{Package, Request, Resolution, resolve};
