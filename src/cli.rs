//! Command parsing and output. Results go to stdout, diagnostics to stderr.

use std::ffi::OsString;
use std::io::{self, Write};

use clap::error::ErrorKind;
use clap::{CommandFactory, Parser};
use serde::Serialize;
use serde_json::json;

use crate::exit::{Code, Error};

#[derive(Parser)]
#[command(
    name = "aifx",
    about = "Configure and launch AI coding agents",
    disable_version_flag = true
)]
struct Cli {
    /// Print machine-readable JSON
    #[arg(long, global = true)]
    json: bool,

    /// Print version information
    #[arg(short = 'V', long)]
    version: bool,
}

#[derive(Serialize)]
struct Version {
    version: &'static str,
    commit: &'static str,
    rustc: &'static str,
    target: &'static str,
}

const VERSION: Version = Version {
    version: env!("CARGO_PKG_VERSION"),
    commit: env!("AIFX_BUILD_COMMIT"),
    rustc: env!("AIFX_BUILD_RUSTC"),
    target: env!("AIFX_BUILD_TARGET"),
};

/// Runs one invocation. `args` includes the program name.
pub fn run(args: Vec<OsString>, out: &mut dyn Write, err: &mut dyn Write) -> Code {
    // Looked up before parsing so that parse errors can be reported as JSON.
    let json = args
        .iter()
        .skip(1)
        .take_while(|a| *a != "--")
        .any(|a| a == "--json");

    match dispatch(args, out) {
        Ok(()) => Code::Ok,
        Err(error) => {
            let _ = if json {
                let body = json!({"error": {
                    "code": error.code.name(),
                    "exit_code": error.code as u8,
                    "message": error.message,
                }});
                writeln!(err, "{body}")
            } else {
                writeln!(err, "aifx: {}", error.message.trim_end())
            };
            error.code
        }
    }
}

fn dispatch(args: Vec<OsString>, out: &mut dyn Write) -> Result<(), Error> {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e) if e.kind() == ErrorKind::DisplayHelp => {
            return write!(out, "{}", e.render()).map_err(output_error);
        }
        Err(e) => return Err(Error::new(Code::Usage, e.render().to_string())),
    };

    if cli.version {
        return print_version(out, cli.json).map_err(output_error);
    }
    write!(out, "{}", Cli::command().render_help()).map_err(output_error)
}

fn print_version(out: &mut dyn Write, json: bool) -> io::Result<()> {
    if json {
        serde_json::to_writer(&mut *out, &VERSION)?;
        writeln!(out)
    } else {
        writeln!(
            out,
            "aifx {} (commit {}, {})",
            VERSION.version, VERSION.commit, VERSION.target
        )
    }
}

fn output_error(e: io::Error) -> Error {
    Error::new(Code::Failure, format!("cannot write output: {e}"))
}
