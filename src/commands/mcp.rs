//! `mcp` commands: Code Mode. Tools are used from the shell, so no server has to be
//! installed into an agent.

use std::fs;
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use super::package::{Declarations, Options, Scope, require_trust};
use super::workspace::{MCP_SKILL, Workspace, home_is_project, same_dir};
use super::{Io, context};
use crate::config::{self, TrustStore, merge, schema};
use crate::exit::{Code, Error};
use crate::fsutil::{Transaction, sha256, write_file};
use crate::mcp::{Catalog, Entry, Target, build_arguments, check_server, serve, validate};

const TIMEOUT: Duration = Duration::from_secs(60);
const SEARCH_TIMEOUT: Duration = Duration::from_secs(30);
/// Servers searched at the same time.
const SEARCH_WIDTH: usize = 16;

/// Keeps text from a server on its own line, so it cannot pose as other output.
fn flat(text: &str) -> String {
    text.replace(
        |c: char| c.is_control() || matches!(c, '\u{2028}' | '\u{2029}'),
        " ",
    )
}

/// Servers from trusted configuration and gateways. An untrusted project runs nothing.
fn catalog(io: &mut Io) -> Result<Catalog, Error> {
    let workspace = Workspace::load(context()?)?;
    for layer in workspace.layers.iter().filter(|l| !l.trusted) {
        if !layer.doc.mcp.servers.is_empty() || !layer.doc.mcp.gateways.is_empty() {
            io.note(format!(
                "warning: {} is not trusted, so its MCP servers are ignored; review it with `aifx agent run`",
                layer.source
            ));
        }
    }
    let resolved = merge(workspace.layers.iter().filter(|l| l.trusted));
    let catalog = Catalog::load(&resolved.servers, &resolved.gateways);
    for warning in &catalog.warnings {
        io.note(format!("warning: {warning}"));
    }
    Ok(catalog)
}

fn target(entry: &Entry) -> String {
    match &entry.target {
        Target::Stdio { command, args, .. } => std::iter::once(command)
            .chain(args)
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
        Target::Http { url, .. } => url.clone(),
    }
}

pub fn mcp_list(io: &mut Io) -> Result<(), Error> {
    let catalog = catalog(io)?;
    if io.json {
        return io.value(&json!({"servers": catalog.entries, "warnings": catalog.warnings}));
    }
    if catalog.entries.is_empty() {
        return io.line("no MCP servers; add one with `aifx mcp add`");
    }
    for entry in &catalog.entries {
        let name = catalog.reference(entry);
        let target = flat(&target(entry));
        io.line(format!("{name:<20} {:<16} {target}", entry.source))?;
    }
    Ok(())
}

pub fn inspect_server(io: &mut Io, server: &str) -> Result<(), Error> {
    let catalog = catalog(io)?;
    let entry = catalog.find(server)?;
    let mut client = entry.connect(TIMEOUT)?;
    let tools = client.tools()?;
    if io.json {
        return io.value(&json!({
            "server": entry,
            "protocol_version": client.protocol_version,
            "server_info": client.server_info,
            "tools": tools.len(),
        }));
    }
    io.line(format!("server:   {}", entry.id))?;
    io.line(format!("source:   {}", entry.source))?;
    io.line(format!("target:   {}", flat(&target(entry))))?;
    io.line(format!("protocol: {}", client.protocol_version))?;
    let name = client.server_info["name"].as_str().unwrap_or("unnamed");
    let version = client.server_info["version"].as_str().unwrap_or_default();
    io.line(format!("software: {}", flat(&format!("{name} {version}"))))?;
    io.line(format!("tools:    {}", tools.len()))
}

fn first_line(text: &str) -> String {
    flat(text.lines().next().unwrap_or_default())
}

pub fn tools(io: &mut Io, server: &str, name: Option<&str>) -> Result<(), Error> {
    let catalog = catalog(io)?;
    let entry = catalog.find(server)?;
    let mut client = entry.connect(TIMEOUT)?;
    let tools = match name {
        Some(name) => vec![client.tool(name)?],
        None => client.tools()?,
    };
    if io.json {
        return io.value(&json!({"server": entry.id, "source": entry.source, "tools": tools}));
    }
    io.line(format!("# {} ({})", entry.id, entry.source))?;
    for tool in &tools {
        io.line(format!(
            "{:<32} {}",
            tool.name,
            first_line(&tool.description)
        ))?;
        if name.is_some() {
            let schema = serde_json::to_string_pretty(&tool.input_schema)
                .map_err(|e| Error::new(Code::Failure, e.to_string()))?;
            io.line(schema)?;
        }
    }
    Ok(())
}

/// Asks every server at once; one that fails is reported and does not hide the others.
pub fn search_tools(io: &mut Io, query: &str) -> Result<(), Error> {
    let catalog = catalog(io)?;
    let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
    let mut answers = Vec::new();
    for batch in catalog.entries.chunks(SEARCH_WIDTH) {
        thread::scope(|scope| {
            let handles: Vec<_> = batch
                .iter()
                .map(|entry| {
                    let ask = move || entry.connect(SEARCH_TIMEOUT)?.tools();
                    (entry, scope.spawn(ask))
                })
                .collect();
            for (entry, handle) in handles {
                let answer = handle
                    .join()
                    .unwrap_or_else(|_| Err(Error::new(Code::Failure, "the search failed")));
                answers.push((entry, answer));
            }
        });
    }

    let mut hits = Vec::new();
    let mut failures = Vec::new();
    let mut failure_code = Code::Unavailable;
    for (entry, answer) in &answers {
        let tools = match answer {
            Ok(tools) => tools,
            Err(e) => {
                failure_code = e.code;
                failures.push(json!({"server": entry.id, "error": e.message}));
                io.note(format!("warning: {}: {}", entry.id, e.message));
                continue;
            }
        };
        for tool in tools {
            let text = format!("{} {} {}", entry.id, tool.name, tool.description).to_lowercase();
            if words.iter().all(|w| text.contains(w)) {
                hits.push(json!({
                    "server": catalog.reference(entry),
                    "source": entry.source,
                    "tool": tool.name,
                    "description": tool.description,
                    "required": tool.required(),
                }));
            }
        }
    }
    if io.json {
        io.value(&json!({"results": hits, "failures": failures}))?;
    } else {
        for hit in &hits {
            let required: Vec<_> = hit["required"]
                .as_array()
                .into_iter()
                .flatten()
                .filter_map(Value::as_str)
                .collect();
            io.line(format!(
                "{} {}({}) [{}]  {}",
                hit["server"].as_str().unwrap_or_default(),
                hit["tool"].as_str().unwrap_or_default(),
                flat(&required.join(", ")),
                hit["source"].as_str().unwrap_or_default(),
                first_line(hit["description"].as_str().unwrap_or_default())
            ))?;
        }
        if hits.is_empty() {
            io.line("no matches")?;
        }
    }
    if !answers.is_empty() && failures.len() == answers.len() {
        return Err(Error::new(failure_code, "no server could be searched"));
    }
    Ok(())
}

pub struct CallOptions {
    pub args: Option<String>,
    /// A file holding the JSON object, or `-` for standard input.
    pub args_file: Option<PathBuf>,
    pub pairs: Vec<String>,
    pub output: Option<PathBuf>,
    pub timeout: Option<u64>,
}

pub fn call(io: &mut Io, server: &str, name: &str, options: CallOptions) -> Result<(), Error> {
    let json_text = match &options.args_file {
        Some(path) => {
            let mut text = String::new();
            let read = if path.as_os_str() == "-" {
                std::io::stdin().read_to_string(&mut text)
            } else {
                fs::File::open(path).and_then(|mut f| f.read_to_string(&mut text))
            };
            read.map_err(|e| Error::new(Code::Usage, format!("{}: {e}", path.display())))?;
            Some(text)
        }
        None => options.args,
    };

    let catalog = catalog(io)?;
    let entry = catalog.find(server)?;
    let timeout = options.timeout.map_or(TIMEOUT, Duration::from_secs);
    let mut client = entry.connect(timeout)?;
    let tool = client.tool(name)?;
    let arguments = build_arguments(&tool, json_text.as_deref(), &options.pairs)?;
    if let Some(warning) = validate(&tool, &arguments)? {
        io.note(format!("warning: {warning}"));
    }
    let result = client.call(&tool, &arguments)?;

    let failed = result["isError"] == true;
    let text = if io.json {
        result.to_string()
    } else {
        render(&result)?
    };
    if failed {
        return Err(Error::new(
            Code::ToolError,
            format!("{name} failed: {text}"),
        ));
    }
    match &options.output {
        Some(path) => {
            write_file(path, format!("{text}\n").as_bytes(), 0o600)?;
            // An existing file keeps its mode when replaced.
            fs::set_permissions(path, fs::Permissions::from_mode(0o600))
                .map_err(|e| Error::new(Code::Failure, format!("{}: {e}", path.display())))?;
            io.note(format!("wrote {}", path.display()));
            Ok(())
        }
        None => io.line(text),
    }
}

/// The text of a result; other kinds of content are only named.
fn render(result: &Value) -> Result<String, Error> {
    let mut parts = Vec::new();
    for block in result["content"].as_array().into_iter().flatten() {
        parts.push(match block["text"].as_str() {
            Some(text) => text.to_string(),
            None => format!(
                "[{} content; use --json to see it]",
                block["type"].as_str().unwrap_or("unknown")
            ),
        });
    }
    if parts.is_empty() && !result["structuredContent"].is_null() {
        parts.push(
            serde_json::to_string_pretty(&result["structuredContent"])
                .map_err(|e| Error::new(Code::Protocol, e.to_string()))?,
        );
    }
    Ok(parts.join("\n"))
}

pub struct NewServer {
    pub id: String,
    pub url: Option<String>,
    pub headers: Vec<String>,
    pub env: Vec<String>,
    pub description: Option<String>,
    /// Keep it out of the agents' own configuration.
    pub no_install: bool,
    /// Command and arguments of a stdio server.
    pub command: Vec<String>,
}

impl NewServer {
    fn definition(self) -> Result<schema::Server, Error> {
        let usage = |m: &str| Error::new(Code::Usage, m.to_string());
        let pairs = |items: &[String], separator: char, form: &str| {
            items
                .iter()
                .map(|item| {
                    item.split_once(separator)
                        .map(|(k, v)| (k.trim().to_string(), v.trim().to_string()))
                        .ok_or_else(|| usage(form))
                })
                .collect::<Result<std::collections::BTreeMap<_, _>, _>>()
                .map(|map| (!map.is_empty()).then_some(map))
        };
        let mut command = self.command.into_iter();
        let program = command.next();
        let args: Vec<String> = command.collect();
        let server = schema::Server {
            id: self.id,
            transport: Some(if program.is_some() { "stdio" } else { "http" }.into()),
            command: program,
            args: (!args.is_empty()).then_some(args),
            url: self.url,
            description: self.description,
            env: pairs(&self.env, '=', "--env takes NAME=value")?,
            headers: pairs(&self.headers, ':', "--header takes 'Name: value'")?,
            hooks: None,
            install: self.no_install.then_some(false),
            disabled: false,
        };
        match (&server.command, &server.url) {
            (None, None) => return Err(usage("give --url, or a command after `--`")),
            (Some(_), _) if server.headers.is_some() => {
                return Err(usage("--header is for --url servers"));
            }
            (None, _) if server.env.is_some() => return Err(usage("--env is for commands")),
            _ => {}
        }
        check_server(&server).map_err(|m| Error::new(Code::Usage, m))?;
        Ok(server)
    }
}

/// Writes the new declarations and places or removes the built-in skill with them.
#[allow(clippy::too_many_arguments)]
fn save(
    io: &mut Io,
    mut workspace: Workspace,
    declarations: Declarations,
    scope: Scope,
    approved: Vec<(PathBuf, String)>,
    options: &Options,
    summary: Value,
    removed: Option<&str>,
) -> Result<(), Error> {
    let project = scope == Scope::Project;
    let home = std::env::var_os("HOME").map(PathBuf::from);
    if project && home.is_some_and(|h| same_dir(&h, &workspace.project_base())) {
        return Err(home_is_project());
    }
    let text = declarations.text()?;
    workspace.layers = config::with_file(
        std::mem::take(&mut workspace.layers),
        declarations.layer(),
        &declarations.path,
        text.clone(),
    )?;
    let what = summary.to_string();
    // The project's copy of the built-in skill goes with its last server.
    let dropped: Vec<String> = (removed.is_some() && project && !workspace.declares_mcp(true))
        .then(|| MCP_SKILL.to_string())
        .into_iter()
        .collect();
    if !options.dry_run {
        let plan = workspace.plan(project, &Default::default())?;
        let mut tx = Transaction::begin(&workspace.ctx.dirs.state)?;
        tx.write(&declarations.path, text.as_bytes(), 0o644)?;
        let applied = workspace.apply(
            &mut tx,
            &plan,
            &dropped,
            &removed
                .filter(|_| project)
                .map(String::from)
                .into_iter()
                .collect::<Vec<_>>(),
        )?;
        if project {
            let mut trusted = approved;
            trusted.push((declarations.path.clone(), sha256(text.as_bytes())));
            TrustStore::record(&workspace.ctx.dirs, &mut tx, &trusted)?;
        }
        tx.commit()?;
        applied.tidy();
        for warning in &applied.warnings {
            io.note(format!("warning: {warning}"));
        }
    }
    if io.json {
        let mut summary = summary;
        summary["dry_run"] = options.dry_run.into();
        return io.value(&summary);
    }
    let file = declarations.path.display();
    if options.dry_run {
        io.line(format!("dry run: would update {file}: {what}"))
    } else {
        io.line(format!("updated {file}: {what}"))
    }
}

pub fn mcp_add(io: &mut Io, server: NewServer, options: Options) -> Result<(), Error> {
    let server = server.definition()?;
    let mut workspace = Workspace::load(context()?)?;
    let scope = options.scope.unwrap_or(Scope::User);
    let approved = require_trust(&mut workspace, scope, options.trust)?;
    let mut declarations = Declarations::open(&workspace, scope)?;
    let summary = json!({"added": server.id, "scope": format!("{scope:?}").to_lowercase()});
    declarations.servers().retain(|s| s.id != server.id);
    declarations.servers().push(server);
    save(
        io,
        workspace,
        declarations,
        scope,
        approved,
        &options,
        summary,
        None,
    )
}

pub fn mcp_remove(io: &mut Io, id: &str, options: Options) -> Result<(), Error> {
    let mut workspace = Workspace::load(context()?)?;
    let scopes = match options.scope {
        Some(scope) => vec![scope],
        None => vec![Scope::Project, Scope::User],
    };
    for scope in scopes {
        let mut declarations = Declarations::open(&workspace, scope)?;
        let before = declarations.servers().len();
        declarations.servers().retain(|s| s.id != id);
        if declarations.servers().len() == before {
            continue;
        }
        let approved = require_trust(&mut workspace, scope, options.trust)?;
        let summary = json!({"removed": id, "scope": format!("{scope:?}").to_lowercase()});
        return save(
            io,
            workspace,
            declarations,
            scope,
            approved,
            &options,
            summary,
            Some(id),
        );
    }
    let resolved = merge(&workspace.layers);
    Err(match resolved.servers.iter().find(|s| s.id == id) {
        Some(item) => Error::new(
            Code::Conflict,
            format!(
                "`{id}` is declared in {}, which aifx does not edit",
                item.source
            ),
        ),
        None => Error::new(
            Code::NotFound,
            format!("no MCP server `{id}` was added with aifx here"),
        ),
    })
}

/// `aifx __mcp`: what the agents' configuration files run. Standard output belongs to the
/// protocol, so nothing else may be written to it.
pub fn proxy(name: &str, user: bool) -> Result<(), Error> {
    let mut ctx = context()?;
    ctx.skip_project = user;
    let workspace = Workspace::load(ctx)?;
    let resolved = merge(workspace.layers.iter().filter(|l| l.trusted));
    let servers: Vec<_> = resolved
        .servers
        .into_iter()
        .filter(|s| s.id == name)
        .collect();
    let catalog = Catalog::load(&servers, &[]);
    serve(&catalog.find(name)?.target)
}
