# open-aifx Roadmap

An open-source re-implementation of Uber's `aifx` CLI. The source of requirements is [`aifx_cli_requirements_spec.md`](aifx_cli_requirements_spec.md) (the "spec"). Section (§) and FR numbers below refer to it. Public Uber material was checked in December 2026.

## 1. Compatibility target

The binary is `aifx`. Uber has published command names and behaviour, but not a full command tree, flags or output formats. "Same CLI" therefore means **the same published command forms**, with everything else designed by this project.

| Command | Origin | Milestone |
|---|---|---|
| `aifx agent run <agent>` | Published by Uber | M1 |
| `aifx skill add <name>` | Published by Uber | M2 |
| `aifx plugin add <name>` | Published by Uber | M2 |
| `aifx mcp list` | Published by Uber | M3 |
| `aifx mcp search <query>` | Published by Uber | M3 |
| `aifx mcp call <server> <tool>` | Published by Uber | M3 |
| `aifx config show / validate / explain` | Spec proposal | M1 |
| `aifx agent list`, `aifx agent doctor <agent>`, `aifx doctor`, `aifx status` | Spec proposal | M1 |
| `aifx marketplace add / list / update / remove` | Spec proposal | M2 |
| `aifx skill search / inspect / list / remove / update` | Spec proposal | M2 |
| `aifx plugin search / list / remove / update` | Spec proposal | M2 |
| `aifx mcp add / remove / inspect / tools` | Spec proposal | M3 |
| `aifx persona list / use` | Spec proposal | M4 |
| `aifx update` | Spec proposal | M6 |

There is no `aifx hooks` command (§4.3). Hook handlers call a hidden internal command, `aifx __hook <agent>`.

### What Uber has published that shapes the design

- **Layers:** company, team or program, repository, working directory, user, local override. Later layers add plugins and never remove them.
- **Skills:** `SKILL.md` directories kept in a Git marketplace with Domain, Core and Always-on tiers. `aifx` records a choice once and applies it to whichever agent starts next.
- **Code Mode:** `aifx mcp list / search / call` goes through a gateway, so no MCP server has to be installed in the agent. It is Uber's default for MCP use in coding agents.
- **Telemetry:** agent hooks emit session and tool-call events through OpenTelemetry, including skill and version, with no prompt text or file contents.
- **Agents:** Claude Code, Codex, OpenCode and Cursor.

## 2. Decisions to confirm

These are working defaults. Changing 1 or 2 after M1 is expensive.

| # | Topic | Default in this roadmap | Why |
|---|---|---|---|
| 1 | Language | Rust (decided) | Single binary, fast start (§14 asks for under 150 ms) |
| 2 | Native agent files | `aifx` writes only blocks or files it owns, and records them in an ownership ledger | Makes uninstall and repair safe |
| 3 | Removing inherited items | `disabled` works for skills and MCP servers, **not** for plugins declared by a shared layer | §7.2 allows tombstones; Uber says later layers never remove plugins |
| 4 | Code Mode | `mcp search / call` works without installing the server into any agent | Matches Uber; central to context savings |
| 5 | Hooks | **Approved change to §4.3:** installed with an MCP integration, and by `skill add` / `plugin add` when telemetry is on | Skill use would otherwise go unrecorded (gap A) |
| 6 | First agents | Claude Code and Codex, then OpenCode, then Cursor | §18 |
| 7 | Telemetry | **Decided:** on by default, stored locally; sent only to a configured endpoint | Departs from §10.2 and FR-012 |

## 3. Gaps in the spec, and how this roadmap handles them

- **A. Skill usage is missed.** §4.3 adds hooks only with MCP installs, so skill-only users produce no events. Resolved by skill tracing (M3d). The spec file itself is not yet updated.
- **B. Code Mode bypasses agent MCP hooks.** A `mcp call` run from a shell is not an agent MCP tool event. The CLI must emit its own event (M3).
- **C. Hooks need events before telemetry exists.** FR-008 is P0, but the event model (FR-012) is P1 and in a later phase. The local event store moves into M3.
- **D. Plugins can carry MCP servers before MCP support exists.** In M2, installing such a plugin fails with a clear message. M3 enables it.
- **E. A cloned repository is untrusted input.** `.aifx/config.yaml` can name plugins and MCP commands that run on your machine. `agent run` must ask for trust before applying them, and ask again when they change (M1).
- **F. Reproducibility needs marketplace sources.** A lock file alone is not enough if a teammate has not registered the catalog. Repository config may declare `marketplaces:`, subject to the trust prompt (M2).

## 4. Milestones

Each milestone ends in a usable release. Do not start one until the previous exit criteria pass in CI.

### M0: Foundations

- [x] Rust crate, CLI framework, `--help`, `--version`, `--json`
- [x] Stable exit code table; results on stdout, diagnostics on stderr
- [x] Path resolution with environment overrides (§7.4)
- [x] Atomic file writer with backup, rollback and ownership ledger
- [x] CI on Linux and macOS; mock agent binary; golden-file test harness

**Exit:** `aifx --version` ships as a binary, and an interrupted write leaves the original file intact.

### M1: Configuration and agent launch (FR-001, 002, 003, 010)

- [x] Versioned config schema and six-layer resolver with the merge rules of §7.2
- [x] Source of organization and team layers: local path or pinned Git reference
- [x] `config show / validate / explain`, with the origin of every value
- [x] Repository trust prompt (gap E)
- [x] Adapter interface with declared capabilities (§12.3)
- [x] Claude Code and Codex adapters: detect, version check, render config, launch
- [x] `agent run` with argument passthrough after `--`, signal and exit code forwarding, `--dry-run`
- [x] `agent list`, `agent doctor`, `doctor`, `status`

**Exit:** both agents launch with layered config, unrelated user settings are unchanged, and a failed preparation changes nothing.

### M2: Skills, plugins and marketplaces (FR-004, 005)

- [x] `marketplace.yaml`, `skill.yaml`, `plugin.yaml` schemas (§8)
- [x] Git and local-directory marketplaces; offline cache; namespaced IDs for duplicates
- [x] Version and dependency resolver; `.aifx/lock.yaml` with revision and checksum
- [x] `skill` and `plugin` commands, with `--scope` and `--dry-run`
- [x] Per-agent skill placement. Claude Code: `.claude/skills`. Codex: `.agents/skills`
- [x] Package safety: path traversal and symlink checks, no install scripts
- [x] Reject `.mcp.json` inside packages; MCP servers are declared only in `plugin.yaml`
- [x] Always-on set expressed as organization-layer defaults

**Note:** current Codex CLI versions leave skill descriptions out of the initial skill list by default, so a skill may not trigger the same way in both agents. The adapter should warn, and marketplace names should be descriptive.

**Exit:** `aifx plugin add <name>` is idempotent, a second machine reproduces the set from the lock file, and removal deletes only owned files.

### M3: MCP, Code Mode and hooks (FR-006 to 009)

Ship in four steps.

**M3a: Code Mode**
- [x] MCP client for stdio and streamable HTTP
- [x] Catalog interface with two sources: local config and a remote gateway; output names the source
- [x] `mcp add / remove / list / inspect / tools / search / call`
- [x] JSON Schema validation before calls; `call` output can be redirected to a file
- [x] Secrets in the OS keychain or environment references; never in YAML or logs
- [x] Errors separated into discovery, auth, transport, execution and parsing
- [x] Built-in skill that teaches agents to use `aifx mcp search` and `call`

**M3b: Agent installation**
- [x] Write MCP entries for Claude Code and Codex
- [ ] Enable M2 plugins that declare MCP servers
- [x] Lifecycle states from §9.1, including `degraded` and repair through `doctor`

**M3c: Hooks**
- [ ] Local event store with the §10.1 schema, retention limit and purge
- [ ] `aifx`-owned hook handler: versioned, checksummed, time-bounded, fail-open
- [ ] Claude Code: entries in settings, matching `mcp__<server>__<tool>`
- [ ] Codex: `hooks.json` or `[hooks]` in `config.toml`; project hooks load only in trusted projects
- [ ] Codex: users must review and trust non-managed hooks (`/hooks`), so `doctor` reports untrusted or changed hooks
- [ ] CLI-side event for `mcp call` (gap B)
- [ ] With telemetry off, handlers record nothing
- [ ] Tell the user on first use, listing the fields; `aifx telemetry` commands

**M3d: Skill tracing**

Claude Code is traced with hooks. Codex is traced with its OpenTelemetry log, because a typed `$skill` creates no tool call and an implicit use looks like a shell read of `SKILL.md`.

- [ ] Capture real payloads from both agents as test fixtures, and confirm field names
- [ ] Claude Code: `PostToolUse` and `PostToolUseFailure` on the `Skill` tool (model-chosen), plus `UserPromptExpansion` (typed `/name`)
- [ ] Codex: `agent run` starts a localhost OTLP receiver for the session and collects `codex.skill_invocation`; confirm the pinned versions emit it
- [ ] Keep only skill events from the receiver; drop user and account IDs; never overwrite an existing exporter
- [ ] One `skill.invoked` event: agent, session, turn, skill ID, version, invocation type, outcome, collector
- [ ] Resolve ID and version from the lock file or ownership ledger; record other skills as `unmanaged`, without the name
- [ ] Deduplicate on session, turn, skill and invocation type
- [ ] `skill add` and `plugin add` provision collection when `telemetry.enabled` is true; `agent run` covers skills installed before that
- [ ] Enabling telemetry shows the event fields first (§10.2)
- [ ] Remove a shared hook only when no skill or MCP integration still needs it
- [ ] With telemetry off, start no receiver and record nothing

Known limits: an event means a skill was activated, not that it worked. Codex sessions started without `aifx agent run` are not traced. Codex shell-based detection is best effort.

**Exit:** installing an MCP integration configures the agent and its hooks with no further `aifx` command (Codex still asks the user to trust hooks); reinstalling adds no duplicates; hook overhead is under 50 ms; typed, model-chosen, failed and repeated skill invocations produce the expected events on the pinned agent versions.

### M4: Personas (FR-011)

- [ ] Persona manifest: skills, plugins, MCP servers, agent settings
- [ ] `persona list / use`, additive across layers
- [ ] `config explain` shows what a persona contributed

**Exit:** a new user picks a persona and gets a working setup.

**v1.0 is cut here.** It must meet every item in §19.

### M5: Telemetry export (FR-012, 013)

- [ ] Export only to a configured endpoint, after showing the event fields
- [ ] Asynchronous export with bounded queue and backoff; OTLP as the first format
- [ ] Organization-managed endpoint and policy
- [ ] Redaction tests: no prompts, arguments, outputs, source or credentials

**Exit:** a dead endpoint never slows or breaks an agent session.

### M6: Wider coverage (FR-014, 015)

- [ ] OpenCode adapter (hooks need a generated JavaScript or TypeScript plugin), then Cursor
- [ ] `aifx update` and managed agent-client updates
- [ ] Background agent tasks: write a design first, since no command syntax is published
- [ ] Signed releases for packages

**Exit:** each added agent passes the same adapter conformance suite.

## 5. Proposed layout

One crate, with a library behind the `aifx` binary. Modules appear as their milestone starts.

```text
src/main.rs          entry point
src/cli.rs           commands and output
src/config/          layers, merge, trust
src/agents/          base, claude_code, codex, opencode
src/catalog/         marketplaces and index
src/packages/        skills, plugins, personas, lock file
src/mcp/             client, catalog, schema validation
src/hooks/           provisioning and handler (no public command)
src/telemetry/       event store, OTLP receiver and export
src/fsutil/          atomic writes, transactions and ownership ledger
examples/mockagent   stand-in agent for tests
tests/               end-to-end and golden tests
```

## 6. Testing gates

| Gate | From | Covers |
|---|---|---|
| Unit | M0 | Merge rules, manifests, resolver, redaction |
| Adapter conformance | M1 | Every adapter, against temporary home directories |
| Idempotency and rollback | M2 | Install twice, interrupt, remove |
| Mock MCP server | M3 | Both transports, bad arguments, each error class |
| Skill trace fixtures | M3 | Payload parsing, deduplication, redaction, telemetry off |
| Real agent matrix | M3 | Pinned and latest Claude Code and Codex versions |
| Performance | M1 | Targets in §14 |

## 7. Not planned

Multi-agent orchestration, a hosted runtime, billing and an identity provider (§3.2). Uber also describes unified sign-in, a skill authoring and eval tool, skill quality scores and agent-filed bug reports. None is in the spec. An `aifx validate` command is mentioned in a secondary podcast summary and is also left out.

## References

- [How Uber Evals 1 Million Agent Skill Invocations a Month](https://www.uber.com/us/en/blog/optimizing-ubers-agent-skills/)
- [Designing MCP Gateway](https://www.uber.com/us/en/blog/designing-mcp-gateway/)
- [Codex: Build skills](https://learn.chatgpt.com/docs/build-skills)
- [Codex: Hooks](https://developers.openai.com/codex/hooks)
- [Claude Code: Hooks reference](https://code.claude.com/docs/en/hooks-reference)
- [Codex: OpenTelemetry events](https://github.com/openai/codex/blob/main/codex-rs/otel/README.md)
