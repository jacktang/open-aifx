# open-aifx

An open-source CLI, inspired by Uber's `aifx`, for configuring and launching AI coding agents.

**Status:** M3b in progress. `aifx` launches Claude Code and Codex with layered configuration,
installs skills and plugins from marketplaces, calls MCP tools from the shell and adds MCP
servers to both agents. Plugins cannot carry MCP servers yet. See the [roadmap](docs/ROADMAP.md).

## Build

Needs Rust 1.89 or newer, on Linux or macOS.

```bash
cargo build --release
./target/release/aifx --version
cargo test
```

Refresh golden files with `UPDATE_GOLDEN=1 cargo test`.

## Use

```bash
aifx doctor                       # check configuration and agents
aifx agent run claude             # or: codex
aifx agent run codex --dry-run    # show what would be launched
aifx agent run codex -- exec "explain this repo"
aifx config explain               # where each value comes from
aifx mcp search create ticket     # find a tool on any MCP server
```

See [docs/configuration.md](docs/configuration.md) for the file format, and
[docs/marketplaces.md](docs/marketplaces.md) for skills and plugins, and
[docs/mcp.md](docs/mcp.md) for MCP.

## Files

Defaults are `~/.config/aifx`, `~/.local/share/aifx`, `~/.local/state/aifx` and `~/.cache/aifx`.
Override them with `AIFX_CONFIG_DIR`, `AIFX_DATA_DIR`, `AIFX_STATE_DIR` and `AIFX_CACHE_DIR`
(or the `XDG_*_HOME` variables).

Exit codes are listed in [docs/exit-codes.md](docs/exit-codes.md).
The architecture and design are in [docs/DESIGN.md](docs/DESIGN.md).
