# Slash commands

Type `/` in an interactive Codey session to browse commands. In full-screen mode you can also click a command to run it, or scroll the list with the wheel. Clicking a choice in an approval prompt only highlights it; press Enter to confirm.

| Command | Opens |
| --- | --- |
| `/settings` or `/config` | Searchable settings for appearance, notifications, input, sessions, text selection, and models. Use the left and right arrow keys to change groups and `/` to search across them. |
| `/meter` | Live session token counts and context capacity. When the provider reports usage limits, Codey shows the remaining allowance and reset times. |
| `/widgets [auto\|on\|off\|toggle\|dock\|reset\|add <name>\|hide <name>]` | Toggle and arrange draggable, resizable workflow widgets (Plan, Activity, Context & Usage with linear pacing, and Subagents). Auto-enables on large terminals (`>= 150x36`). |
| `/context` | Estimated tokens in the current model context, broken down by source. Available in the terminal and browser. |
| `/usage` | ChatGPT account analytics and usage resets where available, with an entry for the usage meter. |
| `/status` | Session configuration, provider and account details, and a usage overview. |
| `/web [port] [--host 127.0.0.1\|0.0.0.0] [--dangerously-use-unauthed]` | Start the browser remote, bound to `127.0.0.1:9000` with pairing by default. |
| `/web pair`, `/web status`, `/web stop` | Issue a fresh pairing code, show the listening address, or close the browser remote. |
| `/web forget` | Stop the listener and revoke all trusted browsers for its port. With no listener running, this clears trust for port 9000. |

Open the web remote in your browser and enter the eight-digit code shown in the terminal. Each code expires after two minutes and can pair one browser. By default, a paired browser can reconnect until the listener stops. Run `/web pair` in the terminal to pair another browser or replace an expired code.

On a private device, select **Trust this browser for 30 days** when pairing. After restarting or resuming the CLI, start `/web` again and visit the same URL using the same browser profile. Any session served by that Codey home at that address and port becomes accessible to the trusted browser during this period. Changing the hostname (including switching between `localhost` and `127.0.0.1`), port or scheme requires pairing again.

The browser stores an HttpOnly credential. Codey stores its hash and expiry in `$CODEX_HOME/web-trust-<port>.json` for up to 32 browsers per port. `/web stop` keeps trust. Use `/web forget` while serving that port to disconnect browsers and require fresh codes. Clearing site cookies removes trust from that browser. Use HTTPS or a local SSH tunnel on remote machines before enabling persistent trust.

On a remote machine, use `/web 9000 --host 0.0.0.0` to listen on all IPv4 interfaces. The built-in listener serves HTTP. Use a trusted network, an SSH port forward, or an HTTPS reverse proxy that preserves the original `Host` header for both HTTP and WebSocket requests.

Use `/web --dangerously-use-unauthed` to start without pairing. It can be combined with `--host 0.0.0.0`. Anyone who can reach that listener can read and control the session. Stop the current listener with `/web stop` before changing its authentication mode on the same port.

In the browser, choose **Show accurate diffs** in the working diff drawer to use Git’s minimal Myers diff and highlight edits within lines. The accurate view includes staged, unstaged, and untracked changes. Collapsed transcript actions summarize searches, commands, and edited files.

Paste, drop, or browse for attachments in the composer. The browser shows each file’s upload progress. Images are sent to models that support them, and other files are available to local Codey backends. On Linux hosts, the sidebar shows CPU and memory usage, with reclaimable file cache excluded from memory use.

For an overview of Codex CLI slash commands, see [this documentation](https://developers.openai.com/codex/cli/slash-commands).

## Workspace tools

In the terminal, open `/meter` to follow the current plan step, file edits and up to five recent command exits alongside token usage.

### Workflow widgets

On large fullscreen terminals, Codey displays live, mouse-driven workflow widgets alongside the conversation.

- **Activation**: Controlled by `[tui] widgets` in `config.toml` (`auto` by default, `on`, or `off`). In `auto` mode, widgets appear automatically at `>= 150×36` (and hide non-destructively when the terminal shrinks). In `on` mode, widgets stay enabled down to `100×24`. Use `/widgets` to open the picker, or pass inline args: `/widgets on`, `off`, `auto`, `toggle`, `dock`, `reset`, `add <name>`, or `hide <name>`.
- **Default docked widgets**:
  - **Plan / Checklist** (`plan`): Live `update_plan` steps, completion bar, and active-step spinner.
  - **Activity & Commands** (`activity`): Running and recent commands with durations, exit status, and edited file counts.
  - **Context & Usage** (`usage`): Context window gauge and 5h/weekly rate-limit bars with an inline colored vertical tick showing expected linear pace (`elapsed / window`). Resizing the card larger expands elapsed window labels, safe remaining burn rate, session token breakdowns, a clickable `[↻ Refresh]` button, and per-meter exhaustion estimates (e.g., `Your usage is estimated to run out in ...`).
  - **Subagents / Tasks** (`subagents`): Live spawn tree statuses; click a row to focus or open that subagent.
- **Additional opt-in widgets** (enable via `/widgets` picker or `/widgets add <name>`):
  - **Session & Controls** (`session`): Clickable Model/effort and Permissions rows, active `/goal` and `/web` remote controls (`[Start]`, `[Pair]`, `[Stop]`), `[Diff]`, and `[Compact]` with an inline `[✓ Confirm compact]` / `[× Cancel]` confirmation step.
  - **Visual Settings** (`settings`): Tactile mouse-driven settings panel with `Look` / `Input` / `Alerts` tabs, visual toggle switches, segmented pill selectors, a live syntax-highlighted theme swatch with `◀` / `▶` theme cycler, and a draggable mouse scroll-speed slider.
  - **MCP & Servers** (`mcp`): Live MCP server health (persisted across startup rounds), click any server row to expand/collapse inline diagnostics or recent server calls, recent MCP tool activity, and `[Inspect /mcp]` / `[Verbose]` chips.
  - **Host Resources** (`system`): Live Linux CPU, memory (excluding reclaimable page cache), load average, and hoverable block sparklines with `[Pause]`/`[Resume]` and `[↻ Refresh]`.
  - **Context Breakdown** (`context`): Color-coded stacked bar of context window categories (`ThreadContextUsage`), bidirectional hover highlighting between bar segments and category rows, `[↻ Refresh]`, and `[Compact]` with inline confirmation.
- **Mouse controls**:
  - Drag a widget's **title bar** to detach it into a floating card (with z-order bring-to-front and magnetic edge snapping). Drag near the right edge to see the drop-zone preview and snap it back into the rail.
  - Double-click a title bar or click `↗` / `⊞` to pop out or dock; `▾` / `▸` collapses or expands; `×` hides the widget.
  - Drag the **right-rail divider**, **horizontal splitters** between docked cards, or a floating card's **right edge**, **bottom edge**, or **bottom-right `◢` corner** to resize. Scroll with the mouse wheel directly inside any widget.
- **Persistence**: Mode (`auto`, `on`, `off`) is saved in `config.toml` under `[tui] widgets`. Widget positions, sizes, rail width, z-order, visibility, and collapsed state are saved in `$CODEX_HOME/tui-widgets-layout.json`.

In a paired browser, use **Commands** in the sidebar or press **Alt+K**. The palette opens with four recent or suggested commands. Choose **All commands** to browse, or type to search commands and recent sessions. Use the arrow keys to move, Tab to complete and Enter to run. **Ctrl/Cmd+K** still focuses the composer. Click **Connected** beside the host address to reconnect.

- **Activity** summarizes what's happening, what's done and what's left. It renders Markdown from the current plan or the assistant's checklist and uses the latest response when no plan is available. Expand longer lists with **Show more**.
- **Inbox** links to approvals, questions and sessions reporting an error or waiting for input. Browser notifications are opt-in for the current tab. The recent list refreshes every 15 seconds while visible or when notifications are on. Opening a session switches the attached CLI and all its paired browsers. The remote depends on that CLI process.
- **Replay** steps through the loaded transcript, including retained command output and edits. It never reruns commands or restores files.
- **Context** opens the source breakdown, forks a chat or requests compaction. Pin paths in this tab to add them back to a draft after compaction. Pins do not automatically send file contents.
- **Preview** loads a browser-reachable HTTP(S) development server in a sandboxed frame. Use a different hostname from the remote to avoid sharing pairing cookies across ports. For example, open Codey on `127.0.0.1` and a trusted local app on `localhost`. For remote hosts, forward the application separately. Framing policies and sandbox restrictions can prevent some apps from working.
- **Workflows** saves named prompt steps in browser storage for this origin and folder. Draft a workflow and review it in the composer before sending.
- **Insights** shows reported token counts and repeated commands. Session comparisons use the latest readings seen in this tab.

### Checkpoint recovery

Use **Checkpoints** in a paired local workspace while the agent is idle. **Save checkpoint** reads tracked regular files beneath the current directory. It skips untracked files and symlinks. Pause other writers for a consistent snapshot. The listener keeps up to eight checkpoints and 128 MiB of file contents in memory. Stopping the listener drops them.

**Compare** lists changed paths. **Recover copy** asks before writing a fresh directory on the host under the system temporary directory. Review the returned path and copy back only the files you want. This recovers contents without permissions or other metadata. Remove the temporary copy when finished. **Discard** removes the in-memory snapshot after confirmation.

Checkpoint operations use Git only to list tracked files. They never stage, stash, commit, create refs or change the current checkout.

### Inline screenshots

To show a screenshot in a paired Codey Remote transcript, run this on the CLI host using the same `CODEX_HOME` as the listener.

```sh
python3 scripts/publish-preview.py /tmp/screenshot.png --alt "Updated header"
```

Include the printed Markdown in a message. Click the inline preview to open the full image. Supported formats are PNG, JPEG, GIF and WebP up to 16 MiB.

A link such as `![Updated header](sandbox:/tmp/header.png)` looks up `header.png` only in `$CODEX_HOME/tmp/codey-previews` (default `~/.codex/tmp/codey-previews`). Codey does not expose the system temporary directory. Use simple filenames starting with a letter or digit and containing only letters, digits, dots, underscores and hyphens.

Any paired browser using that Codey home can view a published image given its URL. Copies survive restarts for session replay. Delete the copy in the previews folder to retire it. Image serving is disabled for unauthenticated listeners.
