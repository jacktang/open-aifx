//! Command parsing and output. Results go to stdout, diagnostics to stderr.

use std::ffi::OsString;
use std::io::{self, Write};
use std::path::PathBuf;

use clap::error::ErrorKind;
use clap::{Args, CommandFactory, Parser, Subcommand};
use serde::Serialize;
use serde_json::json;

use crate::commands::{self, CallOptions, Io, NewServer, Options, RunOptions, Scope, output_error};
use crate::exit::{Code, Error};
use crate::packages::Kind;
use crate::text::printable;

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

    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Launch and inspect coding agents
    #[command(subcommand)]
    Agent(AgentCommand),
    /// Inspect the layered configuration
    #[command(subcommand)]
    Config(ConfigCommand),
    /// Find, add and remove skills
    #[command(subcommand)]
    Skill(PackageCommand),
    /// Find, add and remove plugins
    #[command(subcommand)]
    Plugin(PackageCommand),
    /// Manage the catalogs that skills and plugins come from
    #[command(subcommand)]
    Marketplace(MarketCommand),
    /// Find and call tools on MCP servers
    #[command(subcommand)]
    Mcp(McpCommand),
    /// Check the configuration and installed agents
    Doctor {
        /// Write the MCP entries that are missing from the agents' files
        #[arg(long)]
        repair: bool,
    },
    /// Summarize what applies in this directory
    Status,
    /// Run a configured MCP server for an agent
    #[command(name = "__mcp", hide = true)]
    Proxy {
        server: String,
        /// Read only the user's own configuration
        #[arg(long)]
        user: bool,
    },
}

#[derive(Subcommand)]
enum AgentCommand {
    /// Launch an agent with the configuration that applies here
    Run {
        /// claude or codex
        agent: String,
        /// Show what would be launched, without launching it
        #[arg(long)]
        dry_run: bool,
        /// Trust this project's configuration files as they are now
        #[arg(long)]
        trust: bool,
        /// Ignore configuration from the project directory
        #[arg(long)]
        no_project_config: bool,
        /// Arguments for the agent itself, after `--`
        #[arg(last = true)]
        args: Vec<OsString>,
    },
    /// List supported agents
    List,
    /// Check one agent
    Doctor {
        /// claude or codex
        agent: String,
    },
}

#[derive(Subcommand)]
enum ConfigCommand {
    /// Print the effective configuration
    Show,
    /// Check every configuration layer
    Validate,
    /// Show where each value comes from
    Explain {
        /// Limit to one key, such as agents.codex
        key: Option<String>,
    },
}

#[derive(Subcommand)]
enum McpCommand {
    /// List servers and where each is declared
    List,
    /// Search the tools of every server
    Search { query: String },
    /// Call one tool
    Call {
        server: String,
        tool: String,
        /// An argument as key=value; repeatable
        #[arg(long = "arg", value_name = "KEY=VALUE")]
        pairs: Vec<String>,
        /// All arguments as a JSON object
        #[arg(long, value_name = "JSON", conflicts_with = "args_file")]
        args: Option<String>,
        /// Read the JSON object from a file, or `-` for standard input
        #[arg(long, value_name = "PATH")]
        args_file: Option<PathBuf>,
        /// Write the result to a file
        #[arg(long, value_name = "PATH")]
        output: Option<PathBuf>,
        /// Seconds to wait for the server
        #[arg(long, value_name = "SECONDS", value_parser = clap::value_parser!(u64).range(1..=86400))]
        timeout: Option<u64>,
    },
    /// List a server's tools, or show one tool's schema
    Tools {
        server: String,
        tool: Option<String>,
    },
    /// Connect to a server and describe it
    Inspect { server: String },
    /// Add a server: `--url URL`, or `-- command args`
    Add {
        server: String,
        #[arg(long)]
        url: Option<String>,
        /// 'Name: value'; use ${VAR} or ${keychain:NAME} for credentials
        #[arg(long = "header", value_name = "HEADER")]
        headers: Vec<String>,
        /// NAME=value for the command's environment
        #[arg(long = "env", value_name = "NAME=VALUE")]
        env: Vec<String>,
        #[arg(long)]
        description: Option<String>,
        /// Use it through `aifx mcp` only; do not add it to the agents
        #[arg(long)]
        no_install: bool,
        #[arg(last = true)]
        command: Vec<String>,
        #[command(flatten)]
        options: ChangeOptions,
    },
    /// Remove a server that was added with aifx
    Remove {
        server: String,
        #[command(flatten)]
        options: ChangeOptions,
    },
}

#[derive(Subcommand)]
enum PackageCommand {
    /// Install a package
    Add {
        /// `name` or `marketplace/name`
        name: String,
        /// Version requirement, such as 1.2.0 or ^1.2
        #[arg(long = "version", value_name = "REQ")]
        requirement: Option<String>,
        #[command(flatten)]
        options: ChangeOptions,
    },
    /// Remove a package that was added with aifx
    Remove {
        name: String,
        #[command(flatten)]
        options: ChangeOptions,
    },
    /// Move to the newest version the declarations allow
    Update {
        name: Option<String>,
        #[command(flatten)]
        options: ChangeOptions,
    },
    /// List declared packages
    List,
    /// Search the marketplaces
    Search {
        query: String,
        /// Only packages for this agent
        #[arg(long)]
        agent: Option<String>,
    },
    /// Show what a package contains before adding it
    Inspect { name: String },
}

#[derive(Args)]
struct ChangeOptions {
    /// Where to record it
    #[arg(long, value_enum)]
    scope: Option<Scope>,
    /// Show what would happen, without changing anything
    #[arg(long)]
    dry_run: bool,
    /// Trust this project's configuration files as they are now
    #[arg(long)]
    trust: bool,
}

#[derive(Subcommand)]
enum MarketCommand {
    /// Register a Git repository or local directory
    Add { name: String, location: String },
    /// List marketplaces
    List,
    /// Fetch the newest catalogs
    Update { name: Option<String> },
    /// Forget a marketplace; installed packages stay
    Remove { name: String },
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

    match dispatch(args, out, err) {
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
                writeln!(err, "aifx: {}", printable(error.message.trim_end()))
            };
            error.code
        }
    }
}

fn dispatch(args: Vec<OsString>, out: &mut dyn Write, err: &mut dyn Write) -> Result<(), Error> {
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(e)
            if matches!(
                e.kind(),
                ErrorKind::DisplayHelp | ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
            ) =>
        {
            return write!(out, "{}", e.render()).map_err(output_error);
        }
        Err(e) => return Err(Error::new(Code::Usage, e.render().to_string())),
    };

    if cli.version {
        return print_version(out, cli.json).map_err(output_error);
    }
    let Some(command) = cli.command else {
        return write!(out, "{}", Cli::command().render_help()).map_err(output_error);
    };
    let io = &mut Io {
        out,
        err,
        json: cli.json,
    };
    match command {
        Command::Agent(AgentCommand::Run {
            agent,
            dry_run,
            trust,
            no_project_config,
            args,
        }) => commands::run(
            io,
            RunOptions {
                agent,
                dry_run,
                trust,
                no_project_config,
                args,
            },
        ),
        Command::Agent(AgentCommand::List) => commands::list(io),
        Command::Agent(AgentCommand::Doctor { agent }) => commands::agent_doctor(io, &agent),
        Command::Config(ConfigCommand::Show) => commands::show(io),
        Command::Config(ConfigCommand::Validate) => commands::validate(io),
        Command::Config(ConfigCommand::Explain { key }) => commands::explain(io, key.as_deref()),
        Command::Skill(command) => package(io, Kind::Skill, command),
        Command::Plugin(command) => package(io, Kind::Plugin, command),
        Command::Marketplace(MarketCommand::Add { name, location }) => {
            commands::market_add(io, &name, &location)
        }
        Command::Marketplace(MarketCommand::List) => commands::market_list(io),
        Command::Marketplace(MarketCommand::Update { name }) => {
            commands::market_update(io, name.as_deref())
        }
        Command::Marketplace(MarketCommand::Remove { name }) => commands::market_remove(io, &name),
        Command::Mcp(command) => mcp(io, command),
        Command::Doctor { repair } => commands::doctor(io, repair),
        Command::Status => commands::status(io),
        Command::Proxy { server, user } => commands::proxy(&server, user),
    }
}

impl From<ChangeOptions> for Options {
    fn from(o: ChangeOptions) -> Options {
        Options {
            scope: o.scope,
            dry_run: o.dry_run,
            trust: o.trust,
        }
    }
}

fn mcp(io: &mut Io, command: McpCommand) -> Result<(), Error> {
    match command {
        McpCommand::List => commands::mcp_list(io),
        McpCommand::Search { query } => commands::search_tools(io, &query),
        McpCommand::Call {
            server,
            tool,
            pairs,
            args,
            args_file,
            output,
            timeout,
        } => {
            let options = CallOptions {
                args,
                args_file,
                pairs,
                output,
                timeout,
            };
            commands::call(io, &server, &tool, options)
        }
        McpCommand::Tools { server, tool } => commands::tools(io, &server, tool.as_deref()),
        McpCommand::Inspect { server } => commands::inspect_server(io, &server),
        McpCommand::Add {
            server,
            url,
            headers,
            env,
            description,
            no_install,
            command,
            options,
        } => {
            let server = NewServer {
                id: server,
                url,
                headers,
                env,
                description,
                no_install,
                command,
            };
            commands::mcp_add(io, server, options.into())
        }
        McpCommand::Remove { server, options } => commands::mcp_remove(io, &server, options.into()),
    }
}

fn package(io: &mut Io, kind: Kind, command: PackageCommand) -> Result<(), Error> {
    let options = Options::from;
    match command {
        PackageCommand::Add {
            name,
            requirement,
            options: o,
        } => commands::add(io, kind, &name, requirement, options(o)),
        PackageCommand::Remove { name, options: o } => {
            commands::remove(io, kind, &name, options(o))
        }
        PackageCommand::Update { name, options: o } => {
            commands::update(io, kind, name.as_deref(), options(o))
        }
        PackageCommand::List => commands::list_packages(io, kind),
        PackageCommand::Search { query, agent } => {
            commands::search(io, kind, &query, agent.as_deref())
        }
        PackageCommand::Inspect { name } => commands::inspect(io, kind, &name),
    }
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
