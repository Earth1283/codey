<p align="center"><strong>Codey CLI</strong> is a coding agent from ClosedAI that runs locally-ish on your computer.</p>

Based on the open-source Codex CLI, it can read, edit, and run code in your workspace.

## Quickstart

Install `codey` from this checkout after setting up the [source build prerequisites](./docs/install.md#build-from-source).

```sh
cd codex-rs
cargo install --locked --path cli --bin codey
codey --help
```

Cargo installs the command to `~/.cargo/bin` by default. On macOS or Linux, run `. "$HOME/.cargo/env"` if your shell needs to load Cargo's PATH setup.

Run `codey` to start an interactive session. Use `codey exec` to run a prompt non-interactively, or `codey resume` to reopen a saved session.

In a session, use `/settings` to adjust preferences, `/meter` to see live token counts and limits, or `/context` to see where the context is going. Use `/web` to pair a browser with the session. See [slash commands](./docs/slash_commands.md) for controls.

CodeY supports ChatGPT sign-in and OpenAI API keys. Run `codey login --help` for authentication options. It uses the upstream `CODEX_HOME` setting and defaults to `~/.codex`, so existing settings and sessions are available.

## Docs

- [Installing and building](./docs/install.md)
- [Upstream contribution guidelines](./docs/contributing.md)
- [Upstream Codex documentation](https://developers.openai.com/codex)

This repository is licensed under the [Apache-2.0 License](LICENSE).
