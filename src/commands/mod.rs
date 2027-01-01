//! One function per command. Results go to `out`, diagnostics to `err`.

mod agent;
mod config;
mod health;
mod market;
mod mcp;
mod package;
mod servers;
mod workspace;

pub use agent::{RunOptions, list, run};
pub use config::{explain, show, validate};
pub use health::{agent_doctor, doctor, status};
pub use market::{market_add, market_list, market_remove, market_update};
pub use mcp::{
    CallOptions, NewServer, call, inspect_server, mcp_add, mcp_list, mcp_remove, proxy,
    search_tools, tools,
};
pub use package::{Options, Scope, add, inspect, list as list_packages, remove, search, update};

use std::io::{self, Write};

use serde_json::Value;

use crate::config::{Context, Layer, Resolved};
use crate::exit::{Code, Error};
use crate::paths::Dirs;
use crate::text::printable;

pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub json: bool,
}

impl Io<'_> {
    fn line(&mut self, text: impl AsRef<str>) -> Result<(), Error> {
        writeln!(self.out, "{}", printable(text.as_ref())).map_err(output_error)
    }

    fn value(&mut self, value: &Value) -> Result<(), Error> {
        writeln!(self.out, "{value}").map_err(output_error)
    }

    fn note(&mut self, text: impl AsRef<str>) {
        let _ = writeln!(self.err, "aifx: {}", printable(text.as_ref()));
    }
}

pub fn output_error(e: io::Error) -> Error {
    Error::new(Code::Failure, format!("cannot write output: {e}"))
}

fn context() -> Result<Context, Error> {
    let cwd = std::env::current_dir()
        .map_err(|e| Error::new(Code::Failure, format!("cannot read current directory: {e}")))?;
    let org_override = std::env::var_os("AIFX_ORG_CONFIG")
        .filter(|v| !v.is_empty())
        .map(Into::into);
    Ok(Context {
        dirs: Dirs::from_env()?,
        cwd,
        org_override,
        skip_project: false,
    })
}

fn layer_values(layers: &[Layer]) -> Value {
    layers
        .iter()
        .map(|l| serde_json::json!({"layer": l.kind, "source": l.source, "trusted": l.trusted}))
        .collect()
}

fn layer_lines(layers: &[Layer]) -> Vec<String> {
    layers
        .iter()
        .map(|l| {
            let mark = if l.trusted { "" } else { "  (not trusted yet)" };
            format!("{:<12} {}{mark}", l.kind.name(), l.source)
        })
        .collect()
}

fn warn(io: &mut Io, resolved: &Resolved) {
    for warning in &resolved.warnings {
        io.note(format!("warning: {warning}"));
    }
}
