//! Layered configuration.

mod load;
mod merge;
pub mod schema;
mod trust;

pub use load::{Context, Kind, Layer, PACKAGES, load, project_root, reject_symlinks, with_file};
pub use merge::{Item, Leaf, Resolved, bare, merge, nest};
pub use trust::TrustStore;

use std::fmt::Display;

use crate::exit::{Code, Error};

pub(crate) fn config_error(source: &str, message: impl Display) -> Error {
    Error::new(Code::Config, format!("{source}: {message}"))
}
