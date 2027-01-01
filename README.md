<p align="center"><strong>Codey CLI</strong> is a coding agent from ClosedAI that runs locally-ish on your computer.</p>

Based on the open-source Codex CLI, it can read, edit, and run code in your workspace.

## Quickstart

Install `codey` from this checkout after setting up the [source build prerequisites](./docs/install.md#build-from-source).

```sh
./compile.sh
codey --help
```

`./compile.sh` builds with the `dev-small` profile (from `codex-rs/`) and symlinks `codey` to `~/.local/bin` by default. You can also install via Cargo into `~/.cargo/bin`:

```sh
cd codex-rs
cargo install --locked --path cli --bin codey
codey --help
```

On macOS or Linux, run `. "$HOME/.cargo/env"` if your shell needs to load Cargo's PATH setup.

Run `codey` to start an interactive session. Use `codey exec` to run a prompt non-interactively, or `codey resume` to reopen a saved session.

In a session, use `/settings` to adjust preferences, `/meter` to see live token counts and limits, `/widgets` to arrange workflow widgets, or `/context` to see where the context is going. Use `/web` to pair a browser with the session. See [slash commands](./docs/slash_commands.md) for controls.

Working in an 80×24 terminal or a short split pane? At 25 rows or fewer, Codey removes two rows of padding around the prompt and lets long drafts scroll. Press `?` at an empty prompt to see shortcuts. When the list spans multiple pages, use ↑/↓ or Page Up/Page Down to browse and Esc to return.

On large fullscreen terminals (`≥ 150×36`), Codey automatically enables **workflow widgets** in a right-hand rail: **Plan / Checklist**, **Activity & Commands**, **Context & Usage** (with an inline colored linear-pace marker and exhaustion estimates when resized larger), and **Subagents / Tasks**. Drag title bars to float cards or snap them back into the rail, drag corners/edges/splitters to resize, and use `/widgets` to toggle or reset. Widget mode lives in `[tui] widgets` (`auto`, `on`, `off`) and layouts persist in `$CODEX_HOME/tui-widgets-layout.json`.

Codey supports ChatGPT sign-in and OpenAI API keys. Run `codey login --help` for authentication options. It uses the upstream `CODEX_HOME` setting and defaults to `~/.codex`, so existing settings and sessions are available.

## Docs

- [Installing and building](./docs/install.md)
- [Upstream contribution guidelines](./docs/contributing.md)
- [Upstream Codex documentation](https://developers.openai.com/codex)

This repository is licensed under the [Apache-2.0 License](LICENSE).
