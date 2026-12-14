# Privacy & Local Data Boundaries

[简体中文](PRIVACY.zh-CN.md) · **English**

PrismDeck (formerly AI Conversation Manager) is **local-first**. It has no telemetry upload, no analytics, no advertising, no user accounts, no cloud sync, and no credential harvesting.

---

## Network Activity & Air-Gap Offline Mode

PrismDeck makes optional network requests only in three narrow, transparent cases:

1. **In-app update checks** (can be disabled in the Updates dialog or globally via **Air-Gap Offline Mode**): reads public release metadata from `https://github.com/HikiTanis/PrismDeck` (with legacy redirect compatibility for `HikiTanis/ai-conversation-manager`) to check for new **stable** releases. No conversation content, file paths, or machine identifiers are sent.
2. **Optional OpenCode local SSE stream** (off unless enabled by the user; disabled in **Air-Gap Offline Mode**): connects only to the address configured by the user (default loopback `http://127.0.0.1:4096`) to receive live text deltas.
3. **Installer WebView2 bootstrap** (`Setup.exe` only): if Microsoft Edge WebView2 Runtime is missing on Windows, the NSIS installer may download the official Microsoft WebView2 bootstrapper.

Enabling **Air-Gap Offline Mode** in Search & Privacy disables both update checks and OpenCode SSE immediately. Local file/WAL monitoring for all six harnesses continues to work completely offline; turning off usage monitoring stops all filesystem watchers.

---

## Zero-Credential Quota Observation

PrismDeck **never reads browser cookies, OAuth tokens, API keys, or login credentials** from Codex, Antigravity, DSH, OpenCode, Claude Code, or Gemini CLI:

- **Codex quotas**: read locally from Codex's own `rate_limits` fields inside local rollout logs.
- **Claude Code quotas**: read only from a local JSON file (`~/.claude/prismdeck-statusline.json` or a user-specified path) if the user explicitly configures Claude Code's statusline hook.

---

## Local Data PrismDeck Can Read

Depending on detected installations and user-configured data homes, PrismDeck can read:

- **Codex**: session `.jsonl` and compressed `.jsonl.zst` rollouts, SQLite task index (`sqlite/codex.db` / `codex-dev.db`), desktop project/task state, sidebar cache records, and project files explicitly selected for `.codexproject` backup.
- **Google Antigravity**: local SQLite conversation/summary databases (`%USERPROFILE%\.gemini\antigravity`, including step generation metadata when resolving missing transcript model IDs and multi-root `workspace_uris`) and project files selected for `.agproject` backup.
- **DeepSeek Harness (DSH)**: workspace metadata, `session v4` `.jsonl` / multi-frame `.jsonl.zstd` logs, parent relationships, archive state, and project files selected for `.dshproject` backup.
- **OpenCode**: local SQLite `opencode.db` (and its WAL file) / legacy `storage/` JSON message records, plus optional loopback local server SSE events.
- **Claude Code**: local `~/.claude/projects/**/*.jsonl` main and subagent transcripts, plus an optional user-configured statusline JSON file.
- **Gemini CLI**: local `~/.gemini/tmp/*/chats/session-*.json` and `*.jsonl` (`$set` patch) sessions plus `~/.gemini/projects.json` (strictly separated from Antigravity).

For Codex, inspection, backup, dry-run, `.jsonl.zst` decoding, and import run inside the built-in native C# engine. Official conversation deletion and supported legacy-sidebar repair invoke a locally available **Codex CLI 0.148.0+** (or compatible desktop/VS Code runtime) via its local app-server protocol; PrismDeck never uses it to send prompts or call models.

---

## Local Data PrismDeck Can Write

### Application Preferences, Caches & Local Databases
- `%LOCALAPPDATA%\io.github.hikitanis.aiconversationmanager\`: WebView preferences and in-app updater staging/logs.
- `%LOCALAPPDATA%\CodexConversationManager\PreviewCache-v1\`: unencrypted desktop preview snapshots (24-hour TTL, ~512 MiB cleanup budget; invalidated on source change or deletion).
- `%LOCALAPPDATA%\PrismDeck\`:
  - On Windows, `codex-cli-v1-*.bin` holds up to 32 short-lived Codex CLI version records protected by Windows DPAPI for the current user. Records expire after 10 minutes and contain no conversation data. Deleting them triggers fresh version checks. Executable paths come from the current installation and explicit configuration.
  - `codex-session-index-v1.sqlite` speeds up Codex lists and deletion previews. It stores file-key digests and Windows DPAPI-protected metadata such as thread IDs, parent IDs, working directories and header hashes for up to two data folders. It excludes message text, prompts, titles and instructions. PrismDeck checks the source bytes before reusing a record. The deletion command reads the original files and current relationships independently. Close PrismDeck and remove this cache to rebuild it on the next list or preview. If it cannot be read or written, PrismDeck uses the original files.
  - Privacy settings and optional SQLite FTS5 search index (covering all 6 harnesses, updated only on demand).
  - `usage-history.sqlite`: persistent per-response telemetry metadata cache (log paths, session IDs, timestamps, model, token counts, derived metrics — **no conversation text**). Close PrismDeck and delete this file and its `-wal`/`-shm` sidecars to clear it.
  - `model-prices.sqlite`: user-entered custom model reference prices from Usage History (applied locally to otherwise unpriced requests across all 6 sources alongside bundled Agent Speed, CC Switch, and `models.dev` price snapshots).
  - `vault.sqlite`: PrismDeck-local archive states (keyed by provider, home, and session ID) for providers that do not carry a native archive flag (`OpenCode`, `Claude Code`, `Gemini CLI`).

### User-Initiated Writes to Harness Stores & Output Paths
- **Formal backup packages** (`.codexchat`/`.codexproject`, `.agchat`/`.agproject`, `.dshchat`/`.dshproject`, `.opencodechat`, `.claude-codechat`, `.gemini-clichat`) written only to user-chosen file paths.
- **Codex / Antigravity / DSH**: import, archive, deletion, app-trash records, pre-write safety snapshots inside the provider's data directory, and user-confirmed project-folder restoration or deletion (protected by the cross-provider shared-directory guard).
- **OpenCode**: transactional SQLite writes into initialized `opencode.db`; recoverable deletion stores the deleted session tree in `prismdeck_trash_v1` inside `opencode.db` until restored or explicitly purged.
- **Claude Code & Gemini CLI**: original-path restore (skipping identical files and stopping on conflicting content); recoverable deletion renames files in place to `.prismdeck-trash-<hex>` under a cross-process `.prismdeck-trash.lock` until restored or explicitly purged.

---

## Sensitive Content Warning

Formal backup packages, overwrite recovery ZIPs, app-trash entries, preview caches, and the local FTS5 search index are **not encrypted**. They may contain prompts, assistant responses, tool outputs, source code, local paths, and credentials/secrets.

Store backups securely, encrypt them before transmitting over untrusted channels, and purge copies you no longer need. Never attach real data roots, backup packages, session logs, SQLite databases, access tokens, or unredacted screenshots to public issues.
