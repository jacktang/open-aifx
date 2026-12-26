# Configuration

```yaml
version: 1
agents:
  claude:
    model: sonnet
    settings:                     # Claude Code settings.json keys
      permissions:
        defaultMode: plan
  codex:
    enabled: true
    min_version: "0.134.0"        # optional
    settings:                     # Codex config.toml keys
      approval_policy: on-request
```

`aifx` passes these to the agent for that run only (`--model`, then `--settings` for Claude Code
or `-c key=value` for Codex). It does not edit the agents' own configuration files.

`plugins` and `skills` are installed as described in [marketplaces.md](marketplaces.md).
`mcp` is described in [mcp.md](mcp.md). A server definition with a `command` or `url` replaces the
whole definition from a lower layer. `persona` and `telemetry.enabled` are read and merged, but not
applied yet.

## Layers

Lowest precedence first:

| Layer | Location |
|---|---|
| organization | `AIFX_ORG_CONFIG`, or `layers.organization` in the user file |
| team | `layers.team` in the user file |
| repository | `.aifx/config.yaml` at the Git root |
| directory | `.aifx/config.yaml` between the Git root and the current directory |
| user | `~/.config/aifx/config.yaml` |
| local | `.aifx/config.local.yaml` (do not commit it) |

Organization and team layers are a local file or a pinned Git commit:

```yaml
version: 1
layers:
  team:
    git: git@github.com:example/aifx-team.git
    rev: 0123456789abcdef0123456789abcdef01234567   # full commit ID
    # the file read is config.yaml at the repository root
  organization:
    path: /etc/aifx/org.yaml
```

## Merge rules

- A higher layer replaces single values; maps merge key by key; lists inside `settings` are replaced.
- `plugins`, `skills`, `mcp.servers` and `mcp.gateways` add up, matched by `id`.
- `disabled: true` removes an inherited skill or server. A plugin declared by an organization,
  team, repository or directory layer cannot be removed.
- A repository or directory layer cannot enable telemetry.

## Trust

Files inside a project (`.aifx/...`) can change what an agent may run, so `aifx agent run` shows
them and asks before first use, and again after any change. In scripts, review them and pass
`--trust`, or ignore them with `--no-project-config`. `config show`, `validate` and `explain` read
them without trusting them.
