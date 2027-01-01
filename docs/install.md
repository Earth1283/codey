## Installing & building

### System requirements

| Requirement                 | Details                                                         |
| --------------------------- | --------------------------------------------------------------- |
| Operating systems           | macOS 12+, Ubuntu 20.04+/Debian 10+, or Windows 11 **via WSL2** |
| Git (optional, recommended) | 2.23+ for built-in PR helpers                                   |
| RAM                         | 4-GB minimum (8-GB recommended)                                 |

### Build from source

For the fastest local build and link on `PATH`, run `./compile.sh` from the repository root. It builds with `--profile dev-small` (stripped, no debuginfo) and symlinks `~/.local/bin/codey` to `codex-rs/target/dev-small/codey`.

> **Toolchain & disk-space tip**: Run `cargo` commands from inside `codex-rs/` so rustup activates the toolchain pinned in `codex-rs/rust-toolchain.toml`. For local tests, pass `--profile dev-small` (e.g., `cargo test --profile dev-small -p codex-tui`) so they reuse `codex-rs/target/dev-small` instead of creating a separate ~22 GB `codex-rs/target/debug` cache. If `codex-rs/target/debug` already exists and you need disk space, `rm -rf codex-rs/target/debug` removes it safely without affecting `./compile.sh`.

Cargo uses the Rust toolchain pinned in `codex-rs/rust-toolchain.toml`. On Linux, install a C/C++ toolchain, CMake, `pkg-config`, and the OpenSSL development libraries.

```bash
# Clone the repository and navigate to the root of the Cargo workspace.
git clone https://github.com/Earth1283/codey.git
cd codey/codex-rs

# Install the Rust toolchain, if necessary.
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"
rustup component add rustfmt
rustup component add clippy
# Install helper tools used by the workspace justfile:
cargo install --locked just
# DotSlash fetches pinned development tools such as buildifier on first use.
cargo install --locked dotslash
# Install nextest for the `just test` helper.
cargo install --locked cargo-nextest

# Install Codey to Cargo's bin directory.
cargo install --locked --path cli --bin codey

# Launch the TUI with a sample prompt.
codey "explain this codebase to me"

# After making changes, use the root justfile helpers (they default to codex-rs):
just fmt
just fix -p <crate-you-touched>

# Run the relevant tests (project-specific is fastest), for example:
just test -p codex-tui
# `just test` runs the test suite via nextest:
just test
# Avoid `--all-features` for routine local runs because it increases build
# time and `target/` disk usage by compiling additional feature combinations.
```

## Tracing / verbose logging

Codey is written in Rust, so it honors the `RUST_LOG` environment variable to configure its logging behavior.

By default, each TUI launch writes its own plaintext diagnostics under `$CODEX_HOME/log/tui/`. Each run keeps its two most recent files, up to 1 MiB each. At startup the TUI removes runs that have been inactive for 72 hours. These files exclude embedded app-server events and spans and use a fixed filter, so `RUST_LOG=off` does not disable them.

Setting `log_dir` moves these files to `<log_dir>/tui/` and enables an additional `codex-tui.log` that honors `RUST_LOG`.

```bash
codey -c log_dir=./.codex-log
tail -F ./.codex-log/codex-tui.log
```

The non-interactive mode (`codey exec`) defaults to `RUST_LOG=error`, but messages are printed inline, so there is no need to monitor a separate file.

See the Rust documentation on [`RUST_LOG`](https://docs.rs/env_logger/latest/env_logger/#enabling-logging) for more information on the configuration options.
