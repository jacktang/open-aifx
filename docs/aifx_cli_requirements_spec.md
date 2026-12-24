# AIFX-Style CLI --- Product Requirements & Technical Specification

**Document status:** Draft for an open-source implementation\
**Version:** 0.1\
**Scope:** Local developer CLI for configuring and using AI coding
agents, skills, plugins, and MCP tools\
**Important:** This document specifies an *AIFX-inspired
implementation*. It is not a claim that every proposed feature or
command is part of Uber's private implementation.

------------------------------------------------------------------------

## 1. Purpose

Build an open-source command-line tool that gives developers one
consistent way to:

-   Launch supported AI agents with a predictable, prepared environment.
-   Configure agents across projects and user environments.
-   Discover, install, and manage reusable skills and plugin bundles.
-   Discover and invoke MCP tools.
-   Automatically provision usage-capture hooks when an MCP integration
    is installed, where the target agent supports hooks.
-   Apply reusable personas and team defaults.
-   Capture useful, privacy-conscious usage telemetry so teams can
    understand adoption and improve skills and integrations.

The product should remain a **developer CLI and configuration layer**,
not become a general-purpose multi-agent orchestration platform.

## 2. Product principles

1.  **CLI-first:** Core workflows must work from a terminal. A web
    console is not required for the initial release.
2.  **Agent-neutral:** Keep configuration and reusable assets portable
    across supported agents where their capabilities permit it.
3.  **Local-first:** Store user and project configuration locally.
    Remote services are optional integrations, not prerequisites for
    basic use.
4.  **Composable configuration:** Team and project defaults should
    extend user configuration predictably, with explicit local
    overrides.
5.  **Install-time automation:** Installing an MCP integration should
    automatically configure supported usage hooks. Users should not need
    a separate hooks command.
6.  **Transparent behavior:** Show what will be installed or changed
    before applying it; provide a clear uninstall and repair path.
7.  **Privacy by design:** Capture only documented, necessary metadata.
    Make telemetry destinations, data fields, and opt-out behavior
    explicit.
8.  **No invented compatibility:** Do not silently assume every agent
    supports the same skills, MCP transport, hooks, or configuration
    format.

## 3. Scope and non-goals

### 3.1 In scope

-   Agent discovery and launch.
-   Agent-specific configuration adapters.
-   Configuration layering and inheritance.
-   Skill and plugin catalog management.
-   MCP server configuration, discovery, and tool invocation.
-   Automatic hook installation and lifecycle management for supported
    MCP integrations.
-   Personas and team presets.
-   Usage event capture and optional telemetry export.
-   Validation, diagnostics, update, uninstall, and rollback workflows.

### 3.2 Out of scope for the initial product

-   Autonomous multi-agent planning and task orchestration.
-   A hosted agent runtime or replacement for Claude Code, Codex,
    Cursor, or other agent clients.
-   A general-purpose workflow automation platform.
-   A mandatory centralized control plane.
-   Billing, chargeback, or pay-per-tool monetization. The event model
    should not prevent adding these later.
-   A full enterprise identity provider. The CLI may integrate with
    existing identity systems later.

## 4. Evidence boundary: public AIFX references vs. this proposal

Public descriptions of Uber AIFX establish several product concepts and
a limited set of command examples. They do **not** publish a complete
command tree or all implementation details.

### 4.1 Publicly described command forms

The following command forms have been identified in public descriptions:

``` bash
aifx agent run codex
aifx plugin add <name>
aifx skill add <name>
aifx mcp list
aifx mcp search
aifx mcp call <server> <tool>
```

Treat these as reference command forms, not a guarantee that every flag,
argument, output format, or behavior is publicly specified.

### 4.2 Publicly described capabilities

Public descriptions also discuss:

-   Starting and provisioning different coding agents.
-   Applying shared agent configuration.
-   Managing skills and plugin bundles.
-   Connecting to and invoking MCP tools.
-   Personas or role-based defaults.
-   Background agent tasks and agent-client updates.
-   Usage observability and feedback to skill owners.
-   Layered configuration, where higher-priority scopes extend or
    override lower-priority settings.

The exact command syntax and internal implementation for some of these
capabilities are not publicly established.

### 4.3 Explicit implementation decision for hooks

For this project, **hook setup is an automatic side effect of installing
an MCP integration**, when the selected agent supports the required hook
mechanism.

Do not expose a standalone `aifx hooks` command in the initial CLI. Hook
creation, updates, validation, and cleanup belong to the MCP integration
lifecycle.

The implementation should make hook changes visible in install output
and diagnostics, but users should not have to manage hooks as a separate
product concept.

------------------------------------------------------------------------

## 5. Primary user journeys

### Journey A --- Launch an agent

A developer runs:

``` bash
aifx agent run codex
```

Expected behavior:

1.  Resolve the requested agent adapter.
2.  Load applicable configuration layers.
3.  Resolve enabled skills, plugin bundles, MCP integrations, and
    persona defaults.
4.  Validate local prerequisites and report missing dependencies.
5.  Prepare agent-specific configuration without destroying unrelated
    user settings.
6.  Start the agent process, forwarding relevant arguments and terminal
    signals.
7.  Record a minimal launch event if telemetry is enabled.

Acceptance criteria:

-   The user can see which configuration scopes and assets were applied.
-   Existing unrelated agent configuration is preserved.
-   A failed preparation step does not leave a partially modified
    configuration.
-   The agent can be launched with additional arguments passed through
    to its native CLI.

### Journey B --- Install a skill

Reference form:

``` bash
aifx skill add <name>
```

Expected behavior:

1.  Resolve the skill from configured catalogs or registries.
2.  Display its source, version, permissions, files, and compatibility.
3.  Validate its manifest and dependencies.
4.  Install it into the appropriate scope.
5.  Update the resolved configuration for supported agents.
6.  Record the installation result.

Acceptance criteria:

-   Repeated installation is idempotent.
-   Version and source are recorded.
-   Conflicting files are not silently overwritten.
-   The user can identify which agents can consume the installed skill.

### Journey C --- Install a plugin bundle

Reference form:

``` bash
aifx plugin add <name>
```

A plugin is a named bundle that may contain skills, MCP server
definitions, configuration fragments, or other supported assets.

Expected behavior:

1.  Resolve the plugin manifest.
2.  Show the complete set of assets and required permissions.
3.  Resolve dependencies and compatibility.
4.  Install the bundle atomically where practical.
5.  For each MCP integration installed by the plugin, configure
    supported agent hooks automatically.
6.  Report installed assets and any skipped or unsupported integrations.

Acceptance criteria:

-   A plugin install can be repeated safely.
-   Partial failure is reported precisely and can be repaired.
-   Hook provisioning is triggered by MCP installation, not by a
    separate user command.
-   Uninstalling the plugin removes only assets owned by that plugin and
    does not delete user-owned configuration.

### Journey D --- Discover and invoke MCP tools

Reference forms:

``` bash
aifx mcp list
aifx mcp search
aifx mcp call <server> <tool>
```

Expected behavior:

-   `list` displays available/configured MCP servers and their status.
-   `search` searches discoverable tools and returns server, tool name,
    description, and required inputs.
-   `call` validates the requested server and tool, obtains or uses the
    tool schema, validates arguments, invokes the tool through the
    configured transport or gateway, and returns structured output.

The exact source of the MCP catalog may be local configuration, a remote
gateway, or both. The CLI must clearly indicate which source is being
queried.

Acceptance criteria:

-   Tool schemas are available before invocation.
-   Invalid arguments fail before a remote call when the schema is
    known.
-   Errors distinguish discovery, authentication, transport, tool
    execution, and response parsing failures.
-   Sensitive arguments are not written to telemetry or ordinary logs by
    default.

### Journey E --- Apply a persona

A persona is a reusable role-oriented preset, for example an engineer,
data scientist, or product manager profile.

Expected behavior:

-   A persona can select default skills, plugin bundles, MCP
    integrations, and agent configuration fragments.
-   Persona selection is scoped and composable.
-   Persona metadata explains what it changes.
-   A persona must not silently remove assets inherited from broader
    configuration scopes.

No official AIFX persona command syntax is asserted here. The command
proposed for this project is specified later.

------------------------------------------------------------------------

## 6. Functional requirements

  -----------------------------------------------------------------------
  ID                      Requirement             Priority
  ----------------------- ----------------------- -----------------------
  FR-001                  Launch a supported      P0
                          agent through a common  
                          CLI entry point.        

  FR-002                  Support agent-specific  P0
                          adapters rather than    
                          hard-coding one agent's 
                          configuration format.   

  FR-003                  Resolve configuration   P0
                          from multiple scopes    
                          with deterministic      
                          precedence.             

  FR-004                  Install, update,        P0
                          inspect, and remove     
                          skills.                 

  FR-005                  Install and remove      P0
                          plugin bundles with     
                          dependency resolution.  

  FR-006                  Configure MCP servers   P0
                          and discover their      
                          tools.                  

  FR-007                  Invoke an MCP tool with P0
                          schema-aware argument   
                          validation.             

  FR-008                  Automatically provision P0
                          supported usage hooks   
                          when an MCP integration 
                          is installed.           

  FR-009                  Track hook ownership    P0
                          and safely update or    
                          remove generated hooks. 

  FR-010                  Provide diagnostics for P0
                          agent, configuration,   
                          skills, plugins, MCP,   
                          and hooks.              

  FR-011                  Support reusable        P1
                          personas/presets.       

  FR-012                  Emit local usage events P1
                          with telemetry disabled 
                          by default until the    
                          user or organization    
                          enables it.             

  FR-013                  Export approved usage   P1
                          events to a             
                          configurable endpoint.  

  FR-014                  Support background      P2
                          agent tasks.            

  FR-015                  Support managed         P2
                          agent-client updates.   
  -----------------------------------------------------------------------

## 7. Configuration model

### 7.1 Proposed configuration layers

Use the following precedence, from lowest to highest:

1.  Organization defaults
2.  Team or program configuration
3.  Repository configuration
4.  Working-directory configuration
5.  User configuration
6.  Local, uncommitted override

This is a proposed model informed by public descriptions of layered AIFX
configuration. The exact names and precedence should be documented as
part of this project's contract.

### 7.2 Merge semantics

Use explicit merge rules rather than generic deep-merge behavior:

-   **Lists of plugins, skills, and MCP servers:** additive by default,
    deduplicated by stable identifier.
-   **Scalar settings:** higher-precedence value wins.
-   **Maps:** merge recursively unless a field defines replacement
    semantics.
-   **Explicit removal:** use a tombstone or `disabled` entry to
    suppress an inherited item.
-   **Secrets:** reference environment variables or an OS secret store;
    do not commit plaintext credentials.
-   **Local overrides:** never write back into shared team or repository
    files.

A higher-precedence layer should not accidentally remove inherited
plugins or skills merely because it declares an additional item.

### 7.3 Example configuration

Illustrative YAML for this proposed implementation:

``` yaml
version: 1

agents:
  codex:
    enabled: true
    settings:
      approval_policy: on-request

plugins:
  - id: data-analyst
    version: "^1.2"

skills:
  - id: analyze
    version: "1.0.0"

mcp:
  servers:
    - id: analytics
      transport: stdio
      command: analytics-mcp
      args: ["--stdio"]
      hooks:
        usage_capture: true

persona: engineer

telemetry:
  enabled: false
```

The example is illustrative, not an Uber AIFX configuration schema.

### 7.4 Suggested file locations

Use predictable locations and document them:

-   User configuration: `~/.config/aifx/config.yaml`
-   User-managed assets: `~/.local/share/aifx/`
-   Repository configuration: `.aifx/config.yaml`
-   Repository plugin/skill lock data: `.aifx/lock.yaml`
-   Local overrides: `.aifx/config.local.yaml` (ignored by version
    control)
-   Logs and diagnostic data: `~/.local/state/aifx/`

Allow environment variables to override paths for testing and managed
deployments.

------------------------------------------------------------------------

## 8. Skills and plugin model

### 8.1 Skill manifest

A skill should have a machine-readable manifest containing:

-   Stable ID and human-readable name.
-   Version and description.
-   Publisher and source.
-   Supported agents and compatibility constraints.
-   Entry files and installation destinations.
-   Dependencies.
-   Required permissions or capabilities.
-   Integrity metadata, such as a checksum or signature.
-   Optional evaluation and telemetry metadata.

### 8.2 Plugin manifest

A plugin is a bundle of versioned components. It may declare:

-   Skills.
-   MCP server definitions.
-   Agent configuration fragments.
-   Persona associations.
-   Dependencies and conflicts.
-   Installation and removal hooks, restricted to a safe and auditable
    mechanism.

### 8.3 Registry requirements

The first release may use Git repositories or static registries. The
registry interface should support:

-   Search by name, tag, category, and publisher.
-   Version resolution.
-   Compatibility metadata.
-   Immutable release references.
-   Checksums and optional signatures.
-   Deprecation and security notices.

Do not execute arbitrary installation scripts from a registry without
explicit consent and a clear trust model.

### 8.4 Skills marketplace: recommended v1 design

Use a **Git-backed catalog** as the initial marketplace implementation.
A marketplace is a discoverable source of skill and plugin metadata; it
is not the installation directory. Users may register multiple
marketplaces, such as a public community catalog and one or more private
company catalogs.

The CLI should maintain a local cache/index so that search and listing
are fast and do not require a network request on every command. Each
catalog entry must retain its source URL, pinned commit or immutable
release reference, last refresh time, and trust status.

#### Repository layout

A marketplace repository should use a predictable structure:

```text
my-skills-marketplace/
  marketplace.yaml
  skills/
    code-review/
      skill.yaml
      SKILL.md
      references/
      scripts/
    energy-forecasting/
      skill.yaml
      SKILL.md
  plugins/
    data-analyst/
      plugin.yaml
  README.md
  LICENSE
```

`marketplace.yaml` is the catalog index and declares the catalog
identity, display name, owner, schema version, and available packages.
Skill and plugin directories contain their own manifests and payloads.
The catalog index should reference immutable versions or Git tags/commits
rather than relying on a mutable default branch for reproducible installs.

#### Example catalog manifest

Illustrative YAML for this proposed implementation:

```yaml
schema_version: 1
id: community
name: Community Skills Marketplace
publisher: community
packages:
  skills:
    - id: code-review
      path: skills/code-review
      version: 1.2.0
      description: Review code for correctness and maintainability.
      tags: [coding, review]
      agents: [codex, claude]
  plugins:
    - id: data-analyst
      path: plugins/data-analyst
      version: 1.0.0
      description: Data analysis skills and integrations.
```

Each `skill.yaml` should declare at least `id`, `name`, `version`,
`description`, `publisher`, `agents`, and the path to its `SKILL.md`.
The skill content should follow the target agent's documented skill
format. The marketplace must not assume that every agent consumes an
identical skill format; adapters should validate compatibility and
perform any required packaging or placement.

#### Registering and using a marketplace

The proposed CLI workflow is:

```bash
# Register a remote Git marketplace
aifx marketplace add community https://github.com/example/skills-marketplace.git

# Refresh catalog metadata
aifx marketplace update

# Search across registered marketplaces
aifx skill search "code review"

# Inspect a package before installation
aifx skill inspect code-review

# Install a selected skill
aifx skill add code-review
```

These `marketplace` and `skill inspect` command forms are **proposals for
this open-source implementation**, not verified Uber AIFX commands.
The already documented `aifx skill add <name>` form is retained as a
reference-compatible command form; source selection and version flags
remain to be specified by this project.

The CLI should also support a local directory marketplace for development
and testing, without requiring a remote Git host. Private Git sources
should use the user's existing Git credential helper or SSH agent; the
CLI must not store plaintext tokens in its configuration.

#### Marketplace management requirements

- Support multiple named marketplaces with stable identifiers.
- Support add, list, update/refresh, disable, and remove lifecycle
  operations.
- Search across enabled marketplaces by skill ID, name, description,
  tag, publisher, and compatible agent.
- Detect duplicate package IDs and require an explicit source or
  namespace when resolution is ambiguous.
- Allow package pinning by exact version and immutable source revision.
- Cache catalog metadata and provide a clear offline/stale-cache mode.
- Show publisher, source, version, compatibility, permissions, and
  integrity status before installation.
- Validate manifests and reject path traversal, unsafe symlinks, and
  malformed package archives.
- Verify checksums; support signed releases as a later trust enhancement.
- Never run package-provided scripts automatically. Any future
  executable lifecycle action requires explicit user approval.
- Record which marketplace and revision supplied each installed asset
  so updates and removals are deterministic.

#### Suggested local state

```text
~/.config/aifx/marketplaces.yaml   # registered marketplace sources
~/.cache/aifx/marketplaces/        # cloned repositories and catalog indexes
~/.local/share/aifx/skills/       # installed skill payloads
~/.local/share/aifx/plugins/      # installed plugin payloads
.aifx/lock.yaml                   # project-level resolved versions
```

The project lock file should record package ID, version, marketplace ID,
source revision, checksum, and agent compatibility. A team should be able
to commit this lock file so another developer can reproduce the same
skill environment.

------------------------------------------------------------------------

## 9. MCP integration and automatic hooks

### 9.1 MCP server lifecycle

An MCP integration should move through these states:

`discovered → configured → installed → validated → active`

It may also enter `degraded`, `failed`, or `removed`.

The install operation should:

1.  Validate the server manifest and transport.
2.  Store configuration and credentials securely.
3.  Identify the supported agent clients that should receive the
    integration.
4.  Write or update agent-specific MCP configuration.
5.  Generate or register usage-capture hooks for compatible agents.
6.  Validate the resulting configuration.
7.  Record ownership metadata so uninstall and repair are safe.

### 9.2 Hook behavior

Hooks are generated integration artifacts, not a separate user-managed
feature.

Requirements:

-   Generate hooks only for agents with a supported hook mechanism.
-   Use the agent's documented hook interface and event lifecycle.
-   Capture only the minimum metadata required for usage analysis.
-   Do not capture full prompts, tool arguments, tool results, secrets,
    or file contents by default.
-   Identify the MCP server, tool, agent, event type, timestamp,
    outcome, and duration where available.
-   Include a stable installation ID and hook version.
-   Make hook execution non-blocking or fail-open where possible, so
    telemetry failure does not break the user's agent workflow.
-   Prevent duplicate hook registration on repeated installs.
-   Update only generated, AIFX-owned configuration blocks.
-   On uninstall, remove only the hook artifacts owned by the
    integration.
-   Provide a diagnostic report when a target agent does not support the
    required hook lifecycle.

### 9.3 Hook reliability and security

-   Hook scripts must be versioned and integrity-checked.
-   Hook execution must have bounded runtime and resource usage.
-   Network delivery should use retries with backoff and a bounded local
    queue.
-   Queue data must have a retention limit.
-   Telemetry delivery must not block an MCP call indefinitely.
-   The user must be able to disable telemetry without uninstalling the
    MCP server.
-   Hook failures must be visible in diagnostics but must not expose
    secrets.

------------------------------------------------------------------------

## 10. Usage telemetry and observability

### 10.1 Event schema

Proposed event fields:

  -----------------------------------------------------------------------
  Field                               Description
  ----------------------------------- -----------------------------------
  `event_id`                          Unique event identifier

  `event_type`                        For example, `agent.started`,
                                      `mcp.tool.completed`,
                                      `skill.loaded`

  `timestamp`                         UTC event time

  `installation_id`                   Pseudonymous local installation
                                      identifier

  `agent_id`                          Agent client identifier

  `project_id`                        Optional pseudonymous project
                                      identifier

  `skill_id`                          Optional skill identifier

  `plugin_id`                         Optional plugin identifier

  `mcp_server_id`                     Optional MCP server identifier

  `tool_name`                         Optional MCP tool name

  `duration_ms`                       Duration where available

  `outcome`                           Success, failure, timeout, or
                                      cancelled

  `error_category`                    Sanitized category, not raw
                                      sensitive error content

  `hook_version`                      Version of the generated hook
  -----------------------------------------------------------------------

### 10.2 Privacy requirements

-   Telemetry is opt-in for individual installations unless an
    organization explicitly manages the setting.
-   Show the event categories and fields before enabling telemetry.
-   Never collect prompt text, tool arguments, tool outputs, source
    code, or credentials by default.
-   Provide a local-only mode.
-   Provide an organization-level endpoint configuration.
-   Support event deletion and queue purge.
-   Apply retention limits and document them.
-   Redact paths, usernames, hostnames, and other potentially
    identifying metadata unless explicitly required and approved.

### 10.3 Observability use cases

The event model should support:

-   Skill adoption and invocation counts.
-   MCP tool usage frequency and failure rates.
-   Agent launch and configuration health.
-   Skill version comparisons.
-   Evaluation feedback for skill owners.
-   Installation and compatibility error analysis.

Do not equate invocation count with quality. Quality evaluation should
use separate, explicit evaluation signals.

------------------------------------------------------------------------

## 11. Proposed command-line interface

This section defines **new commands proposed for this open-source
project**. It must not be read as a list of Uber's actual commands.

### 11.1 Reference-compatible command forms

``` bash
aifx agent run codex

aifx plugin add <name>
aifx skill add <name>

aifx mcp list
aifx mcp search <query>
aifx mcp call <server> <tool>
```

The `search` and `call` forms may accept additional flags for query
terms and tool arguments in the implementation. Exact flag syntax is a
project design decision.

### 11.2 Additional proposed commands

``` bash
# Agent management
aifx agent list
aifx agent doctor <agent>

# Configuration
aifx config show
aifx config validate
aifx config explain

# Marketplaces (proposed for this project)
aifx marketplace add <name> <git-url>
aifx marketplace list
aifx marketplace update [name]
aifx marketplace remove <name>

# Skills
aifx skill search <query>
aifx skill inspect <name>
aifx skill list
aifx skill remove <name>
aifx skill update [name]

# Plugins
aifx plugin search <query>
aifx plugin list
aifx plugin remove <name>
aifx plugin update [name]

# MCP
aifx mcp add <server>
aifx mcp remove <server>
aifx mcp inspect <server>
aifx mcp tools <server>

# Personas
aifx persona list
aifx persona use <name>

# Diagnostics and maintenance
aifx doctor
aifx status
aifx update
```

There is intentionally **no** `aifx hooks` command. Hook provisioning
and cleanup are handled by MCP installation and removal.

### 11.3 CLI behavior standards

-   Support `--help` and `--version` consistently.
-   Provide human-readable output by default and machine-readable JSON
    via `--json`.
-   Use stable exit codes.
-   Send diagnostics to stderr and structured results to stdout.
-   Support `--dry-run` for operations that modify configuration.
-   Support `--yes` for non-interactive environments, while preserving
    safety checks for high-risk actions.
-   Never print secrets.
-   Explain the source and scope of each resolved configuration value
    when requested.

------------------------------------------------------------------------

## 12. Architecture

### 12.1 Logical components

1.  **CLI layer** --- command parsing, output formatting, exit codes.
2.  **Core application service** --- coordinates install, launch,
    update, and removal workflows.
3.  **Configuration resolver** --- loads scopes, applies merge rules,
    validates final configuration.
4.  **Agent adapters** --- translate the common model into each agent's
    native configuration and launch behavior.
5.  **Catalog and registry client** --- discovers skills, plugins,
    personas, and MCP definitions.
6.  **Package manager** --- resolves versions, dependencies, integrity,
    installation, and rollback.
7.  **MCP manager** --- configures servers, discovers tools, validates
    schemas, and invokes tools.
8.  **Hook provisioner** --- creates and maintains generated hooks as
    part of MCP lifecycle operations.
9.  **Telemetry client** --- records and optionally exports sanitized
    events.
10. **Diagnostics service** --- inspects prerequisites, configuration,
    compatibility, and runtime health.

### 12.2 Suggested module boundaries

``` text
aifx/
  cli/
  core/
  config/
  agents/
    base/
    codex/
    claude_code/
    opencode/
  catalog/
  packages/
    skills/
    plugins/
    personas/
  mcp/
  hooks/
  telemetry/
  diagnostics/
  security/
```

The `hooks/` module is an internal implementation module. It does not
imply a public hooks command.

### 12.3 Agent adapter contract

Each agent adapter should implement a common interface:

-   Detect whether the agent is installed.
-   Report supported capabilities.
-   Resolve native configuration locations.
-   Install/update/remove managed configuration safely.
-   Provision supported MCP integrations.
-   Provision supported usage hooks.
-   Launch the agent with arguments and environment.
-   Validate configuration and report diagnostics.

Capabilities must be declared explicitly, for example:

-   `supports_skills`
-   `supports_mcp`
-   `supports_hooks`
-   `supports_personas`
-   `supports_headless`
-   `supports_config_validation`

Do not infer support merely from the agent name.

------------------------------------------------------------------------

## 13. Security and trust model

-   Treat registry content as untrusted until validated.
-   Pin versions and verify checksums.
-   Support signatures for trusted publishers.
-   Require explicit approval for shell execution, filesystem writes
    outside managed directories, and network access beyond declared
    integrations.
-   Store secrets in an OS credential store or external secret manager.
-   Avoid writing secrets to YAML files, logs, shell history, or
    telemetry.
-   Use least-privilege permissions for hooks.
-   Clearly identify generated files and managed configuration blocks.
-   Provide safe rollback after failed updates.
-   Protect against path traversal, symlink attacks, and malicious
    archive contents.
-   Never overwrite user-owned configuration without a backup and
    explicit conflict policy.

------------------------------------------------------------------------

## 14. Reliability and performance

Initial targets:

-   CLI startup overhead: under 150 ms for local-only commands on a
    typical developer laptop, excluding interpreter cold-start variance.
-   Configuration resolution: under 300 ms for a normal project.
-   Local status/doctor checks: under 2 seconds where no network check
    is required.
-   MCP discovery and invocation latency: do not add avoidable serial
    network calls; expose remote service latency separately from CLI
    overhead.
-   Hook overhead: target under 50 ms for local event capture; network
    delivery must be asynchronous.
-   Package installation: atomic or recoverable; interrupted installs
    must be detectable and repairable.

These are proposed engineering targets and should be validated with a
benchmark suite.

------------------------------------------------------------------------

## 15. Testing strategy

### Unit tests

-   Configuration precedence and merge semantics.
-   Manifest parsing and validation.
-   Version and dependency resolution.
-   Agent adapter behavior using temporary configuration directories.
-   MCP schema validation.
-   Hook generation, deduplication, ownership, and cleanup.
-   Telemetry redaction and opt-out behavior.

### Integration tests

-   Install a skill and verify it is visible to a supported agent.
-   Install a plugin containing an MCP server and verify that the MCP
    configuration and supported usage hook are created automatically.
-   Reinstall the same plugin and verify no duplicate configuration or
    hooks.
-   Remove the plugin and verify only plugin-owned artifacts are
    removed.
-   Invoke an MCP tool with valid and invalid arguments.
-   Simulate telemetry endpoint failure and verify the agent workflow
    continues.
-   Test configuration layering across organization, team, repository,
    user, and local scopes.

### End-to-end tests

-   Fresh installation → configure catalog → install plugin → launch
    agent.
-   Install MCP integration → invoke tool → verify sanitized event
    capture.
-   Upgrade plugin → update generated hook → preserve user-owned
    settings.
-   Disable telemetry → verify no events are exported.
-   Recover from interrupted installation.

Use mock agents and mock MCP servers in CI. Keep a small compatibility
test matrix against real supported agent versions.

------------------------------------------------------------------------

## 16. Delivery roadmap

### Phase 1 --- CLI foundation

-   CLI framework and stable command structure.
-   Configuration file format and layered resolver.
-   Agent adapter interface.
-   Initial Codex launch adapter.
-   `agent run`, `config show`, `config validate`, and `doctor`.
-   Unit and integration test harness.

**Exit criteria:** A developer can launch the first supported agent with
predictable project and user configuration.

### Phase 2 --- Skills and plugins

-   Skill and plugin manifests.
-   Git-backed marketplace registration, refresh, local caching, and search.
-   Skill and plugin manifests with compatibility and publisher metadata.
-   Dependency and version resolution with a project lock file.
-   Install, list, update, and remove workflows.
-   Safe ownership tracking and rollback.

**Exit criteria:** A plugin can install a consistent bundle of reusable
assets without corrupting existing agent configuration.

### Phase 3 --- MCP and automatic hooks

-   MCP server configuration and discovery.
-   Tool search and schema-aware invocation.
-   Agent-specific MCP adapters.
-   Automatic hook provisioning during MCP installation.
-   Hook ownership, repair, removal, and tests.

**Exit criteria:** Installing an MCP integration configures the
supported agent and automatically provisions usage capture without a
separate hooks command.

### Phase 4 --- Personas and telemetry

-   Persona manifests and resolution.
-   Local event model.
-   Opt-in telemetry and configurable export.
-   Usage dashboards can be developed separately using the event
    contract.

**Exit criteria:** Teams can distribute role-oriented defaults and
measure approved, privacy-conscious adoption.

### Phase 5 --- Advanced workflows

-   Background task support.
-   Agent-client update management.
-   Additional agent adapters.
-   Organization policy and identity integrations.
-   Optional usage accounting or billing extensions.

**Exit criteria:** The CLI can support larger teams without becoming a
mandatory hosted orchestration platform.

------------------------------------------------------------------------

## 17. Open design decisions

Resolve these before committing to a stable v1 interface:

1.  **Implementation language:** Go, Rust, or TypeScript. Go is a strong
    default for a portable CLI with simple distribution; Rust is
    suitable if binary size and strict systems-level control are
    priorities.
2.  **Registry format:** Git-backed catalogs, static JSON/YAML indexes,
    or a hosted registry API.
3.  **MCP topology:** Local stdio servers, remote HTTP transports, a
    gateway, or a pluggable combination.
4.  **Hook event coverage:** Which agent lifecycle events and MCP call
    events can be captured reliably for each supported agent?
5.  **Telemetry default:** Opt-in personal telemetry,
    organization-managed policy, or local-only by default.
6.  **Configuration ownership:** Whether the CLI writes native agent
    files directly or maintains generated fragments that are merged at
    launch.
7.  **Secret storage:** OS keychain integration versus external secret
    manager abstraction.
8.  **Plugin trust:** Whether unsigned community plugins are allowed and
    what confirmation is required.
9.  **Background tasks:** Whether these belong in the CLI itself or
    should be delegated to existing agent clients.
10. **Compatibility policy:** Supported agent versions and how adapters
    declare tested compatibility.

------------------------------------------------------------------------

## 18. MVP recommendation

Keep the first release deliberately small:

-   One robust configuration resolver.
-   Agent adapters for Codex and Claude Code, with capability checks
    and agent-specific skill installation behavior.
-   A Git-backed skills marketplace with multiple registered catalogs.
-   Skill and plugin installation from pinned catalog versions.
-   MCP server installation, listing, search, and invocation.
-   Automatic usage-hook provisioning as part of MCP installation.
-   Safe uninstall, diagnostics, and local tests.
-   Telemetry disabled by default, with a documented event schema ready
    for later activation.

The key differentiator should be **reliable, repeatable configuration of
local AI agents and their extensions**, not the number of agents or
orchestration features supported.

## 19. Definition of done for v1

The v1 release is ready when:

-   A new developer can install the CLI and launch the supported agent
    using the documented command.
-   A repository can declare its required skills, plugins, MCP
    integrations, and persona defaults.
-   Another developer can reproduce the environment from that
    declaration.
-   Installing an MCP integration automatically provisions supported
    usage hooks.
-   Repeated install/update/remove operations are safe and idempotent.
-   User-owned configuration and secrets are preserved.
-   MCP calls are schema-validated and produce understandable errors.
-   Telemetry behavior is documented, privacy-conscious, and
    controllable.
-   CI covers configuration resolution, package lifecycle, MCP behavior,
    hook lifecycle, and failure recovery.

------------------------------------------------------------------------

## Appendix A --- Public reference material

Use these as background references when validating the product
direction. They describe Uber's public AIFX concepts, not a complete
public specification.

-   Uber Engineering, **How Uber Evals 1 Million Agent Skill Invocations
    a Month**.
-   Uber Engineering, **Designing MCP Gateway**.
-   The Pragmatic Engineer, **How Uber uses AI for development**.

Before claiming exact parity with Uber AIFX, verify command syntax and
behavior against current primary-source documentation or an actual AIFX
installation. Where this document proposes additional commands or
implementation details, they are explicitly labeled as proposals.
