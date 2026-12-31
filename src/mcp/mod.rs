//! A client for the Model Context Protocol, and the catalog of servers it talks to.

mod bridge;
mod catalog;
mod client;
mod http;
mod secrets;
mod stdio;
mod validate;

pub use bridge::serve;
pub use catalog::{Catalog, Entry, Target, check_gateway, check_server};
pub use client::{Client, Tool};
pub use validate::{build_arguments, validate};

use crate::exit::{Code, Error};

/// What went wrong, so that callers can tell the cases apart (spec journey D).
pub(crate) fn discovery(message: impl Into<String>) -> Error {
    Error::new(Code::NotFound, message)
}

pub(crate) fn auth(message: impl Into<String>) -> Error {
    Error::new(Code::Auth, message)
}

pub(crate) fn transport(message: impl Into<String>) -> Error {
    Error::new(Code::Unavailable, message)
}

pub(crate) fn protocol(message: impl Into<String>) -> Error {
    Error::new(Code::Protocol, message)
}
