# open-aifx

An open-source CLI, inspired by Uber's `aifx`, for configuring and launching AI coding agents.

**Status:** M0 (foundations). The binary only reports help and version so far.
See the [roadmap](docs/ROADMAP.md).

## Build

Needs Rust 1.89 or newer, on Linux or macOS.

```bash
cargo build --release
./target/release/aifx --version
cargo test
```

Refresh golden files with `UPDATE_GOLDEN=1 cargo test`.

## Files

Defaults are `~/.config/aifx`, `~/.local/share/aifx`, `~/.local/state/aifx` and `~/.cache/aifx`.
Override them with `AIFX_CONFIG_DIR`, `AIFX_DATA_DIR`, `AIFX_STATE_DIR` and `AIFX_CACHE_DIR`
(or the `XDG_*_HOME` variables).

Exit codes are listed in [docs/exit-codes.md](docs/exit-codes.md).
