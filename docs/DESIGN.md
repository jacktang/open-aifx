# open-aifx: architecture and design

This document describes how `aifx` is built (milestones M0 to M3a) and how the remaining
milestones are meant to fit in. Sections 1 to 11 describe code that exists. Sections 12
(next milestones) and 13 (telemetry) are **proposals** that have not been built.

Related documents: [requirements](aifx_cli_requirements_spec.md) (§ numbers refer to it),
[roadmap](ROADMAP.md), [configuration](configuration.md), [marketplaces](marketplaces.md),
[MCP](mcp.md), [exit codes](exit-codes.md).

## 1. Purpose and principles

`aifx` is one command that configures and launches coding agents (Claude Code and Codex) with
a team's shared settings, skills, plugins and MCP tools.

| Principle | What it means in the code |
|---|---|
| A clone is untrusted | Project files do nothing until the user approves their exact content |
| Own only what you wrote | A ledger records every placed file; others are never overwritten or removed |
| All or nothing | Multi-file changes are journalled and rolled back if interrupted |
| Reproducible | A lock file records each package's version, source, revision and checksum |
| Configure the run, not the agent | Model and settings are launch arguments; agent config files are not edited |
| No daemon | Each command is a short-lived process; `agent run` replaces itself with the agent |
| Secrets are references | Configuration holds `${VAR}` or `${keychain:NAME}`, never the value |

Not goals: orchestrating several agents, hosting a runtime, billing, or being an identity
provider (§3.2). Linux and macOS only.

## 2. System context

```mermaid
flowchart LR
    user([Developer])
    aifx[aifx]
    agent["Claude Code / Codex"]
    cfg[("Configuration layers")]
    market[("Marketplaces<br/>Git or directory")]
    mcp[["MCP servers<br/>stdio or HTTP"]]
    gw[["MCP gateways"]]
    skills[("Agent skill directories")]

    user -->|commands| aifx
    aifx -->|"launch arguments, then exec"| agent
    cfg --> aifx
    market -->|skills, plugins| aifx
    aifx -->|place files| skills
    skills --> agent
    agent -->|"aifx mcp search / call"| aifx
    aifx --> mcp
    aifx -->|server list| gw
```

`aifx` talks to an agent in three ways only: launch arguments, files in its skill
directories, and, in the other direction, the agent running `aifx mcp` in its shell.

## 3. Code structure

One Rust crate (edition 2024, Rust 1.89): a library, `aifx`, behind a thin binary.

```mermaid
flowchart TD
    main[main.rs] --> cli[cli.rs<br/>parsing]
    cli --> commands[commands/<br/>one flow per command]
    commands --> config[config/<br/>layers, merge, trust]
    commands --> agents[agents/<br/>adapters]
    commands --> packages[packages/<br/>resolve, lock, place]
    commands --> mcp[mcp/<br/>client, catalog]
    packages --> git[git.rs]
    packages --> fsutil[fsutil/<br/>atomic, transaction, ledger]
    config --> fsutil
    mcp --> config
```

| Module | Responsibility | Main types |
|---|---|---|
| `cli` | Argument parsing, dispatch, error printing | `Command` |
| `commands` | Orchestration and output | `Workspace`, `Plan`, `Declarations`, `Io` |
| `config` | Read, check, merge and trust layers | `Layer`, `Resolved`, `TrustStore` |
| `agents` | Everything that differs between agents | `Agent`, `Capabilities` |
| `packages` | Marketplaces, dependency resolution, lock, placement | `Market`, `Resolution`, `Lock`, `Payload` |
| `mcp` | Protocol, transports, server catalog, secrets, validation | `Client`, `Catalog`, `Tool` |
| `fsutil` | Safe file changes | `Transaction`, `Ledger` |
| `git` | Bare repository cache, read without checkout | `Repo` |
| `paths`, `exit`, `text` | Directories, exit codes, terminal-safe output | `Dirs`, `Code`, `Error` |

Commands hold the order of operations; the modules below them do not call each other's flows.
Network and process work is synchronous, with threads where a deadline or parallelism needs
them. There is no async runtime.

## 4. Files

| Path | Content | Written by |
|---|---|---|
| `~/.config/aifx/config.yaml` | User configuration | You |
| `~/.config/aifx/packages.yaml` | Skills, plugins, MCP servers you added | `aifx` |
| `~/.config/aifx/lock.yaml` | Exact packages installed for you | `aifx` |
| `~/.config/aifx/marketplaces.yaml` | Registered marketplaces | `aifx` |
| `<project>/.aifx/config.yaml`, `packages.yaml`, `lock.yaml` | Shared with the team | You / `aifx` |
| `<project>/.aifx/config.local.yaml` | Your overrides for one project | You |
| `~/.local/share/aifx/trust.json` | Approved project files, by SHA-256 | `aifx` |
| `~/.local/share/aifx/ledger.json` | Files `aifx` placed, with owner and hash | `aifx` |
| `~/.local/share/aifx/packages/<checksum>/` | Installed package contents | `aifx` |
| `~/.local/state/aifx/tx/` | Lock, journal and backups | `aifx` |
| `~/.cache/aifx/marketplaces/` | Bare Git caches | `aifx` |

Each base directory can be moved with `AIFX_{CONFIG,DATA,STATE,CACHE}_DIR` or
`XDG_*_HOME`.

## 5. Configuration

### 5.1 Layers

Lowest precedence first:

1. **Organization**: `AIFX_ORG_CONFIG`, or `layers.organization` in the user file
2. **Team**: `layers.team` in the user file
3. **Repository**: `.aifx/` at the Git root
4. **Directory**: `.aifx/` in each directory between the root and the current one
5. **User**: the user directory
6. **Local**: `.aifx/config.local.yaml`

Organization and team sources are a path or a Git URL pinned to a commit, so they work
offline after the first fetch. The format is versioned (`version: 1`), unknown keys are
errors, and a file may be at most 1 MiB.

### 5.2 Merge rules

- Scalars and map leaves: the higher layer wins. `config explain` shows what it replaced.
- `skills`, `plugins`: lists merged by name. `disabled: true` removes an inherited item,
  except a plugin that a shared layer (organization, team, repository or directory) declares.
- `mcp.servers`: a definition with `command` or `url` replaces the lower one **whole**, so one
  layer's credentials cannot be redirected by another. `mcp.gateways` replace by `id`.
- A project layer cannot turn telemetry on.

`plugins` and `skills` are also merged in two separate groups, personal (organization, team,
user) and project (repository, directory, local). This keeps your personal choices out of the
project's lock file.

### 5.3 Trust

Project layers and the project lock file are **untrusted** until their SHA-256 is in
`trust.json`. `agent run` shows new or changed files and asks; `--trust` approves them;
without a terminal it refuses. Untrusted files cannot add marketplaces, install packages,
start MCP servers or change launch arguments. Symlinks inside `.aifx/` are refused.

## 6. Changing files safely

`Transaction` makes a set of file changes atomic:

1. Take an exclusive lock; roll back any journal left by a crashed run.
2. For each file, back up the original and journal the intended change.
3. Write through a temporary file and rename.
4. Delete the journal. **This is the commit point.**

If someone else changed a file in the meantime, rollback does not overwrite it: it reports a
conflict and sets the journal and backups aside.

The `Ledger` gives every placed file an owner and a hash. A file is then *clean* (remove or
update it), *modified* (keep it, warn), *missing*, or *unowned* (never touch it).

## 7. Agents

An `Agent` is a table of facts plus one `render` function:

| | Claude Code | Codex |
|---|---|---|
| Binary override | `AIFX_CLAUDE_BIN` | `AIFX_CODEX_BIN` |
| Model | `--model` | `--model` |
| Settings | `--settings '<json>'` | `-c key=<TOML>` for each leaf |
| Personal skills | `~/.claude/skills` (or `$CLAUDE_CONFIG_DIR`) | `~/.agents/skills` |
| Project skills | `.claude/skills` | `.agents/skills` |

`Capabilities` states what `aifx` can do with an agent today: model, settings and skills, and
not yet MCP, hooks or personas. Adding an agent means adding one entry to `AGENTS`.

### 7.1 `agent run`

```mermaid
sequenceDiagram
    participant U as User
    participant A as aifx
    participant F as Files
    participant G as Agent
    U->>A: aifx agent run codex
    A->>F: read layers, locks, trust
    opt new or changed project files
        A->>U: show and ask
    end
    A->>A: merge, detect agent, check min_version
    A->>A: render arguments, resolve packages
    A->>F: one transaction: skills, ledger, lock, trust
    A->>G: exec with arguments and AIFX_AGENT
```

Everything that can fail is prepared before anything is written. `--dry-run` stops before the
transaction. `exec` means signals and the exit status are the agent's own.

## 8. Skills, plugins and marketplaces

A **marketplace** is a Git repository or directory with `marketplace.yaml`, which indexes
**skills** (`skill.yaml` and `SKILL.md`) and **plugins** (`plugin.yaml`, naming skills and
other plugins).

- **Resolution** walks dependencies breadth-first. Locked versions are preferred. Two
  requests for one name that cannot both be met are a conflict; there is no backtracking.
- **Locks** record kind, id, version, marketplace, source, revision, path and checksum.
- **Payloads** are read into memory, limited to 500 files and 10 MiB. Symlinks, submodules
  and paths that leave the package are refused. No install script is ever run.
- **Git** runs against bare caches, with no checkout, restricted protocols and no prompts.
- **Placement** copies each skill into both agents' directories under the ledger's rules.
  A skill directory that `aifx` does not own causes a conflict.

`add`, `remove` and `update` change `packages.yaml` for a scope (`user` or `project`), resolve,
and apply declarations, files, lock and trust in one transaction.

## 9. MCP and Code Mode

Code Mode lets an agent use MCP tools through its shell, so tool definitions do not fill its
context and no server has to be configured in the agent.

```mermaid
sequenceDiagram
    participant G as Agent
    participant A as aifx mcp call
    participant S as MCP server
    G->>A: server, tool, arguments
    A->>A: catalog from trusted layers and gateways
    A->>A: expand secret references
    A->>S: server/discover (or initialize)
    A->>S: tools/list
    A->>A: validate arguments against the schema
    A->>S: tools/call
    S-->>A: result
    A-->>G: text, --json or --output file
```

**Protocol.** `2026-07-28` (stateless), falling back to the `initialize` handshake of
`2025-11-25`. A server that is slow to start is retried, not mistaken for an old one. Tools
only; no resources, prompts, OAuth or requests for client input.

**Catalog.** Configured servers, then each gateway's list (at most 200). A configured name
wins; `gateway/name` selects the other. Gateway headers go only to the gateway's own origin.

**Built-in skill.** While trusted configuration declares a server or gateway, `aifx` places
`aifx-mcp/SKILL.md` so that agents know the commands. It is never written over someone's file.

Each call connects anew. This is simple, but a slow-starting stdio server is started again for
every command.

## 10. Errors and output

Every failure is an `Error { code, message }` with a stable [exit code](exit-codes.md):
usage, config, not found, conflict, auth, unavailable, tool error, protocol. With `--json`,
results go to stdout and errors to stderr as JSON. Text from files and servers is stripped of
terminal escapes before printing.

## 11. Security, limits and tests

| Threat | Defence | What remains |
|---|---|---|
| Hostile repository | Trust by hash; no symlinks; no telemetry opt-in | A user who approves without reading |
| Hostile package | Path, size and type checks; no scripts | **Skill text instructs the agent**; only install sources you trust |
| Hostile MCP server or gateway | Deadlines, message and queue limits, HTTPS, no redirects | Results and tool descriptions can carry prompt injection |
| Credential leak | References only; errors never carry values | `args` and URLs are stored and shown as written |
| Interrupted or concurrent run | Lock and journal | Reads before the lock can be stale |

Known limits: personal skills are visible to every project and session; Codex's
default sandbox may block `mcp call` to remote servers; OS keychain lookup and agents' use of
the `aifx-mcp` skill have not been verified on real setups.

Tests are unit tests in each module and end-to-end tests in `tests/`, with stand-ins for the
agents (`examples/mockagent`) and for MCP servers (`examples/mockmcp`). CI runs format, lint,
tests and a release build on Linux and macOS, and a build with Rust 1.89.

## 12. Proposed design for the next milestones

Nothing here is built. Agent behaviour named below must be checked against the pinned agent
versions before implementation.

### 12.1 M3b: servers in the agents

The roadmap's exit criterion is that installing an integration configures the agent with no
further `aifx` command. Launch arguments cannot do that, so M3b has to write agent
configuration files. This is the first exception to "configure the run, not the agent".

```mermaid
flowchart LR
    decl[mcp.servers] --> plan[desired entries]
    plan --> a1[Claude MCP config]
    plan --> a2[Codex config.toml]
    ledger[ledger: owned entries] <--> a1
    ledger <--> a2
```

- Extend the ledger from whole files to **owned entries**: one named server inside a file,
  with the hash of its value. Other content is preserved, including comments.
- Add an MCP writer to each adapter. Name entries so that they cannot collide with the
  user's own, and refuse to replace an entry `aifx` does not own.
- Secrets: agent files cannot express `${keychain:}`. **Recommended:** register
  `aifx __mcp <server>`, a stdio proxy that resolves the server and its secrets at start.
  It gives one format for both agents and keeps secrets out of their files; the cost is an
  extra process. The alternative is native entries with each agent's environment references.
- Lifecycle (§9.1): `installed`, `configured`, `degraded`; `doctor` compares the desired
  entries with the files and repairs owned ones.
- Plugins with MCP servers, refused today, become installable after the same trust prompt.

### 12.2 M3c and M3d: hooks and skill tracing

These are the collection side of telemetry, described in [section 13](#13-telemetry).

### 12.3 Later

- **M4 personas:** a named bundle of skills, plugins, servers and settings, expanded into one
  more input of the existing merge, so `config explain` can show its effect.
- **M5 export:** see [section 13.6](#136-export-m5).
- **M6:** more adapters. When a second kind of difference appears (hooks, MCP writers),
  `Agent` should become a trait rather than a table. `aifx update` and signed releases.

## 13. Telemetry

**Status:** not built. Today `telemetry.enabled` is only read and merged: nothing is
collected, stored or sent. This section covers spec §9.2, §9.3, §10 and FR-012/013.

### 13.1 Goals

Answer, without collecting content: which skills and MCP tools are used and how often they
fail; whether agents launch and installs succeed; and how skill versions compare (§10.3).
A count of invocations says nothing about quality, which needs separate evaluation.

### 13.2 Pipeline

```mermaid
flowchart LR
    subgraph collect[Collectors]
        own["aifx itself<br/>agent run, mcp call, installs"]
        hooks["Agent hooks<br/>aifx __hook"]
        otlp["Codex receiver<br/>localhost OTLP"]
    end
    build["Event builder<br/>fixed fields only"]
    store[("Local store")]
    send["Exporter<br/>aifx __flush"]
    remote[["Organization OTLP endpoint"]]

    own --> build
    hooks --> build
    otlp --> build
    build -->|if enabled| store
    store --> send
    send -->|if an endpoint is set| remote
```

Every collector goes through one builder. It is the only code that writes events, so privacy
rules live in one place.

### 13.3 Events

| Event | Collector | Milestone |
|---|---|---|
| `agent.started` | `agent run`, before `exec` | M3c |
| `mcp.tool.completed` (from the shell) | `aifx mcp call` | M3c |
| `mcp.tool.completed` (inside the agent) | Hooks on MCP tools | M3c |
| `skill.invoked` | Claude Code: hooks. Codex: receiver | M3d |
| `package.changed` | `skill` and `plugin` add, update, remove | M3c |

`agent.finished` is not listed: `exec` hands the process to the agent, so `aifx` does not
see it end unless it supervises the session (13.4).

| Field | Notes |
|---|---|
| `schema_version`, `event_id`, `event_type`, `timestamp` | Always present; time is UTC |
| `installation_id` | Random, created when telemetry is first enabled |
| `agent_id`, `agent_version` | `mcp call` learns the agent from `AIFX_AGENT` |
| `session_id`, `turn_id` | Opaque values from the agent, where it gives them |
| `project_id` | Hash of the project root, keyed with a local secret |
| `skill_id`, `skill_version`, `plugin_id` | Only for packages `aifx` installed; others are `unmanaged` |
| `invocation_type` | Skill events: chosen by the model, or typed by the user |
| `mcp_server_id`, `tool_name` | Names only, for servers `aifx` knows |
| `duration_ms`, `outcome`, `error_category` | Success, failure, timeout or cancelled; never error text |
| `collector`, `hook_version` | Where the event came from |

Never collected: prompts, tool arguments or results, source code, file contents, paths, user
or host names, credentials. The builder takes typed fields and has no free-form attribute, so
a new field has to be added on purpose. An agent's hook payload does contain such content;
the handler reads the fields above and discards the rest without logging it.

Internal server, tool and skill names can themselves be sensitive. They are shown to the user
with the other fields before telemetry is enabled.

### 13.4 Collection

**Hooks (M3c).** `aifx __hook <agent>` reads the payload on stdin, appends one event and
always exits successfully. Target: under 50 ms, no network. The installed hook entry is
versioned and owned through the ledger; `doctor` reports missing or changed entries. Hooks
arrive with an MCP integration, and with `skill add` or `plugin add` when telemetry is on
(approved change to §4.3). A shared hook is removed only when nothing needs it.

**Codex receiver (M3d).** A typed `$skill` makes no tool call, so hooks cannot see it. For
the session, `agent run` listens on a loopback port, points Codex's OpenTelemetry log at it,
keeps only skill events, and drops user and account IDs. It never replaces an exporter the
user already configured. Because the listener must outlive the launch, `agent run` would
start Codex as a child and forward signals and the exit status, but only when telemetry is
on. Sessions started without `aifx agent run` are not traced.

**Duplicates.** Events are deduplicated on session, turn, skill and invocation type. If M3b
routes servers through `aifx __mcp`, that proxy also sees every call; exactly one of the
proxy and the hook may record it (see open questions).

### 13.5 Consent, configuration and storage

- **Off by default.** While off: no events, no identifiers, no receiver. Installed hooks run
  and record nothing.
- Opting in shows the fields first. A repository cannot opt you in.
  *Gap to fix in M3c:* today the rule covers repository and directory files but not an
  approved `config.local.yaml`.
- **Organization management** (§10.2) needs a new setting that lower layers cannot override.
  Today the user layer always wins.
- **Local-only mode:** enabled with no endpoint.
- **Endpoint:** `telemetry.endpoint` and `telemetry.headers` (secret references), accepted only
  from organization and user files, so that no project can redirect events.

```yaml
telemetry:
  enabled: true
  endpoint: https://otel.example.com/v1/logs   # leave out for local only
  headers: {Authorization: "Bearer ${keychain:otel}"}
  retention_days: 30
```

Events are JSON lines in `~/.local/state/aifx/telemetry/`, one file per day, mode 0600, each
written with a single append so that parallel hooks need no lock. Proposed limits: 30 days
and 10 MB, oldest removed first.

The spec requires deletion and purge but names no command. Proposed:
`aifx telemetry status | show | enable | disable | purge`.

### 13.6 Export (M5)

- OTLP over HTTP, as log records; HTTPS only, except to loopback.
- No daemon: `agent run` and `mcp call` may start a detached `aifx __flush`. One runs at a
  time, with a short deadline and exponential backoff across runs.
- Delivery is at least once. The receiver can deduplicate on `event_id`.
- A dead or slow endpoint never delays or fails a command or an agent session. The queue is
  bounded by the store's limits.
- `purge` removes unsent events. Deleting events already sent is up to the endpoint's owner.

### 13.7 Diagnostics and tests

`doctor` shows whether telemetry is on and who set it, the endpoint, queue size, the last
export error and missing hooks, never secrets. Tests: recorded payloads from both agents,
marker strings in prompts and arguments that must never reach the store, off means no files,
a dead endpoint, hook timing, and duplicate events.

## 14. Open questions

| # | Question | Recommendation | Needed by |
|---|---|---|---|
| 1 | Proxy or native MCP entries in the agents? | Proxy | M3b |
| 2 | Write entries at user scope, project scope or both? | Follow the scope of the declaration | M3b |
| 3 | With a proxy, record MCP events there or in hooks? | Proxy: one collector for both agents, no hook trust step | M3c |
| 4 | Supervise Codex for the receiver instead of `exec`? | Yes, only when telemetry is on | M3d |
| 5 | Can an organization force telemetry on or off? | Yes, through an explicit managed setting | M3c |
| 6 | Retention of 30 days and 10 MB? | Start there, configurable downwards | M3c |
| 7 | Add `aifx telemetry` commands? | Yes; §10.2 needs purge | M3c |
| 8 | Keep connections open between `mcp call`s? | No daemon until startup time proves a problem | later |
| 9 | Update spec §4.3 for skill-only hooks? | Yes, it was approved and the file is unchanged | M3c |
