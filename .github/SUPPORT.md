# Support

PrismDeck (formerly AI Conversation Manager) distributes official builds for **64-bit Windows 10/11** with `.NET Framework 4.8` and `Microsoft Edge WebView2 Runtime`. Node.js (with Zstandard support) is bundled under `engine/runtime/`.

## Supported Harnesses (`v3.0.0`)

- **Codex**: built-in native C# engine handles reading, `.jsonl.zst` decoding/merges, backup (`.codexchat`/`.codexproject`), 3-level descendant trees, and import (including legacy `.codexpack`/`.codexbundle`). Official deletion and supported legacy-sidebar repair require **Codex CLI 0.148.0+** (or compatible desktop/VS Code bundled runtime).
- **Google Antigravity**: Windows Desktop 2.37.0 SQLite storage (`.agchat`/`.agproject`, Windows 8.3 short paths, multi-root workspace guard, local measured speed + step model attribution). Exit Antigravity before backup, import, archive, deletion, or recovery. Imports preserve original conversation ID and project ownership.
- **DeepSeek Harness (DSH)**: Desktop 0.2.0-rc.2 (`workspace v2` / `session v4` JSONL and multi-frame Zstd, `.dshchat`/`.dshproject`, 3-level descendant trees, usage & FTS5 search). Exit DSH before archive, deletion, import, or restoration.
- **OpenCode**: local SQLite (`opencode.db`) + WAL monitoring, optional loopback SSE (`127.0.0.1:4096`) with concurrent-session merge, `.opencodechat` backup/import (with optional descendant trees), transactional SQLite trash (`prismdeck_trash_v1`), and PrismDeck-local archive (`vault.sqlite`). Exit OpenCode before writes.
- **Claude Code**: local `~/.claude/projects/**/*.jsonl` sessions with canonical subagent ID disambiguation, full `tool_result` rendering, `.claude-codechat` streaming backup/import, two-phase atomic tree trash with crash-interrupted `.purging-*` recovery, optional statusline JSON quota, and PrismDeck-local archive. Exit Claude Code before writes.
- **Gemini CLI**: legacy `.json` and newer `.jsonl` (`$set` patch) sessions under `~/.gemini/tmp/*/chats/` (strictly isolated from Antigravity), `.gemini-clichat` streaming backup/import with Windows OS-aware `projects.json` alias conflict protection, two-phase atomic trash, and PrismDeck-local archive. Exit Gemini CLI before writes.

## Before Opening an Issue

1. Confirm the issue on the [latest stable release](https://github.com/HikiTanis/PrismDeck/releases/latest) and include your exact version.
2. For an import issue, run read-only **Inspect first** before attempting writes. For deletion, archive, or recovery issues, ensure the corresponding client is completely exited first.
3. Record the app version, Windows version, relevant harness/client version, backup extension (if applicable), and the exact redacted error text.
4. Reproduce with synthetic data whenever possible.

Never post a real backup package, session JSONL/JSON file, SQLite database, username, private path, prompt, project source file, or secret. Redact screenshots before attaching them.
