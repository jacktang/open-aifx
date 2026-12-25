//! Layered configuration.

mod load;
mod merge;
pub mod schema;
mod trust;

pub use load::{Context, Kind, Layer, load};
pub use merge::{Item, Leaf, Resolved, merge, nest};
pub use trust::TrustStore;

use std::fmt::Display;

use crate::exit::{Code, Error};

fn config_error(source: &str, message: impl Display) -> Error {
    Error::new(Code::Config, format!("{source}: {message}"))
}
