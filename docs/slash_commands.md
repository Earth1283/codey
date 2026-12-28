# Slash commands

Type `/` in an interactive Codey session to browse commands.

| Command | Opens |
| --- | --- |
| `/settings` or `/config` | Searchable settings for appearance, notifications, input, sessions, text selection, and models. Use the left and right arrow keys to change groups and `/` to search across them. |
| `/meter` | Live session token counts and context capacity. When the provider reports usage limits, Codey shows the remaining allowance and reset times. |
| `/context` | Estimated tokens in the current model context, broken down by source. Available in the terminal and browser. |
| `/usage` | ChatGPT account analytics and usage resets where available, with an entry for the usage meter. |
| `/status` | Session configuration, provider and account details, and a usage overview. |
| `/web [port] [--host 127.0.0.1\|0.0.0.0] [--dangerously-use-unauthed]` | Start the browser remote, bound to `127.0.0.1:9000` with pairing by default. |
| `/web pair`, `/web status`, `/web stop` | Issue a fresh pairing code, show the listening address, or close the browser remote. |

Open the web remote in your browser and enter the eight-digit code shown in the terminal. Each code expires after two minutes and can pair one browser. A paired browser can reconnect until the listener stops. Run `/web pair` in the terminal to pair another browser or replace an expired code.

On a remote machine, use `/web 9000 --host 0.0.0.0` to listen on all IPv4 interfaces. The built-in listener serves HTTP. Use a trusted network, an SSH port forward, or an HTTPS reverse proxy that preserves the original `Host` header for both HTTP and WebSocket requests.

Use `/web --dangerously-use-unauthed` to start without pairing. It can be combined with `--host 0.0.0.0`. Anyone who can reach that listener can read and control the session. Stop the current listener with `/web stop` before changing its authentication mode on the same port.

In the browser, choose **Show accurate diffs** in the working diff drawer to use Git’s minimal Myers diff and highlight edits within lines. The accurate view includes staged, unstaged, and untracked changes. Collapsed transcript actions summarize searches, commands, and edited files.

Paste, drop, or browse for attachments in the composer. The browser shows each file’s upload progress. Images are sent to models that support them, and other files are available to local Codey backends. On Linux hosts, the sidebar shows CPU and memory usage, with reclaimable file cache excluded from memory use.

For an overview of Codex CLI slash commands, see [this documentation](https://developers.openai.com/codex/cli/slash-commands).
