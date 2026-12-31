# MCP and Code Mode

`aifx mcp` calls tools on MCP servers from the shell. Nothing has to be installed into an agent:
the agent runs `aifx mcp search` and `aifx mcp call` like any other command.

```bash
aifx mcp add files -- npx -y @modelcontextprotocol/server-filesystem ~/notes
aifx mcp add tickets --url https://mcp.example.com/mcp --header 'Authorization: Bearer ${TICKETS_TOKEN}'
aifx mcp list                      # servers, and where each is declared
aifx mcp inspect tickets           # protocol version, server software, tool count
aifx mcp search create ticket      # every word must match the server, tool or description
aifx mcp tools tickets create --json   # the input schema
aifx mcp call tickets create --arg title='Login fails' --arg priority=2
aifx mcp call tickets list --args '{"filter":{"open":true}}' --output open.txt
aifx mcp remove tickets
```

Quote `${...}` with single quotes, so that your shell does not expand it first.

`--arg` values are read as JSON unless the schema says the argument is a string. Arguments are
checked against the tool's schema before anything is sent. `--json` prints the whole result;
without it only text is printed. `--output` writes the result to a file only you can read.

## Where servers come from

Servers are declared under `mcp` in any [configuration layer](configuration.md), or added with
`aifx mcp add`, which writes `packages.yaml` (`--scope project` writes the repository's).

```yaml
mcp:
  servers:
    - id: files
      command: npx
      args: ["-y", "@modelcontextprotocol/server-filesystem", "."]
      env: {LOG_LEVEL: warn}
    - id: tickets
      url: https://mcp.example.com/mcp
      headers: {Authorization: "Bearer ${keychain:tickets}"}
  gateways:
    - id: corp
      url: https://gateway.example.com/servers
      headers: {Authorization: "Bearer ${CORP_TOKEN}"}
```

A gateway is a URL that answers `GET` with a list of HTTP servers:

```json
{"servers": [{"id": "search", "url": "https://mcp.example.com/search", "description": "Code search"}]}
```

Gateway headers are also sent to the listed servers that have the same scheme, host and port,
and to no others. A locally configured server wins over a gateway server with the same name;
`gateway/name` selects the gateway's.
`search` shows where each tool comes from. At most 200 servers are taken from one gateway.

Project files are used only after you have approved them, because a `command` runs on your
machine. `aifx agent run --trust` approves them.

## In the agents

A configured server is also added to each agent's own MCP settings, so it works with no further
command. `aifx mcp add --no-install`, or `install: false`, keeps a server out; `aifx mcp` still
reaches it. Gateway servers are never added.

| Declared in | Claude Code | Codex |
|---|---|---|
| Your configuration, team or organization | `~/.claude.json` | `~/.codex/config.toml` |
| The repository or a directory in it | `.mcp.json` | `.codex/config.toml` |
| `config.local.yaml` | not added | not added |

Each entry runs `aifx __mcp <name>`, so URLs, headers and secrets stay in `aifx` configuration.
`CLAUDE_CONFIG_DIR` and `CODEX_HOME` are honoured.

- Only the text of the entries `aifx` wrote is changed or removed, and a file that `aifx` did not
  create is never deleted. An entry of the same name that you wrote,
  or edited, is left alone with a warning.
- `aifx doctor` shows each entry and what stops a server from starting. `aifx doctor --repair`
  writes missing and outdated entries.
- Home entries hold the path of the `aifx` you ran; repair them after moving it. Project files
  are shared, so they run `aifx` from `PATH`.
- Claude Code asks you to approve servers from `.mcp.json`. Codex reads `.codex/config.toml`
  only in projects you trust.
- Names containing `.` are not accepted by agents; use those servers through `aifx mcp`.
- Claude Code rewrites `~/.claude.json` while it runs. If an entry disappears after a change
  made during a session, run `aifx doctor --repair`.
- For servers reached over HTTP the proxy passes requests and replies; it does not hold open a
  separate stream for messages the server sends on its own, and does not sign in with OAuth.

## Credentials

Do not put secrets in YAML. In `env` and `headers` values:

- `${NAME}` reads an environment variable.
- `${keychain:NAME}` reads the OS keychain, service `aifx`, account `NAME`.
  - macOS: `security add-generic-password -s aifx -a NAME -w`
  - Linux: `secret-tool store --label NAME service aifx account NAME`

Values under names such as `Authorization` or `*_TOKEN` must be references, with nothing literal
around them except a scheme such as `Bearer` (or `name=` in a cookie). `args` and URLs are
not expanded, and are shown by `aifx mcp list`, so keep secrets out of them.

Plain `http` is accepted only for loopback addresses.

## Protocol

`aifx` speaks MCP `2026-07-28` and falls back to the `initialize` handshake (`2025-11-25`) for
older servers, over stdio and streamable HTTP. Tools only: resources, prompts, OAuth sign-in and
servers that ask the client for more input are not supported.

## Agents

While trusted configuration declares a server or gateway, `aifx` keeps a skill called `aifx-mcp`
in the agents' skill directories, so agents know these commands exist. A skill of that name that you
wrote or edited is left alone. A project's copy is removed only by `aifx mcp remove`.

An agent's sandbox may block network access; Codex does by default. A `call` to a remote server
then fails until you allow it.
