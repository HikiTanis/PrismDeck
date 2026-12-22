# Backup Formats, Limits & Import Semantics

[简体中文](BACKUP_FORMATS.zh-CN.md) · **English**

PrismDeck (formerly AI Conversation Manager) strictly separates **user-created formal backup packages** from **app trash**. Moving a session to trash is recoverable local removal, not a portable backup, and does not reclaim space until permanently purged.

In the Unified Vault, you can select conversations across multiple harnesses and filters:
- **`Back up selected conversations…`** exports **only the selected conversation IDs** (`projectIds: []`, `includeFiles: false`), producing one formal chat archive per provider. When **`Include descendants`** is enabled, linked child/grandchild subagent sessions (up to 3+ levels) are included consistently across backup and delete scopes; when unchecked, subagents are excluded even when backing up from a project entry.
- **`Back up entire project & files…`** is a separate action that packages a project's local files alongside its linked conversations (supported for `Codex`, `Google Antigravity`, and `DSH`).

Packages cannot be cross-imported between different providers; renaming a file extension never converts its internal manifest.

---

## Formats & Trash at a Glance (`v3.0.5`)

| Provider | Chat-only package | Full project + files package | Legacy import-only | App trash storage |
| --- | --- | --- | --- | --- |
| **Codex** | `.codexchat` | `.codexproject` | `.codexpack`, `.codexbundle` | Inside Codex home |
| **Google Antigravity** | `.agchat` | `.agproject` | — | Inside Antigravity home |
| **DeepSeek Harness (DSH)** | `.dshchat` | `.dshproject` | — | Inside DSH home |
| **OpenCode** | `.opencodechat` | — | — | `prismdeck_trash_v1` table inside `opencode.db` |
| **Claude Code** | `.claude-codechat` | — | — | In-place `.prismdeck-trash-<hex>` inside `~/.claude` |
| **Gemini CLI** | `.gemini-clichat` | — | — | In-place `.prismdeck-trash-<hex>` inside `~/.gemini/tmp` |

---

## Native Rust Formats (`.opencodechat`, `.claude-codechat`, `.gemini-clichat`)

These three providers use the unified `prismdeck-session-export` (schema `1`) ZIP container built directly in `native_export.rs` with **streaming `O(1)`-RAM I/O** and **identical limits enforced on both export and import** — guaranteeing that any archive created by PrismDeck can be inspected and restored by the same version:

| Resource limit | File-based (`Claude Code`, `Gemini CLI`) | Database-based (`OpenCode`) |
| --- | --- | --- |
| Max size per session entry | **1 GiB** (streamed) | **256 MiB** (JSON dump) |
| Max total expanded package size | **4 GiB** | **1 GiB** |
| Max sessions per package | **10,000** | **10,000** |
| Max `manifest.json` size | **8 MiB** | **8 MiB** |
| Max single JSONL line | **64 MiB** | — |

### OpenCode (`.opencodechat`)
- Local deletion checks ownership and sequence continuity in `event_sequence` and `event`. Trash retains these logs for restoration. Permanent deletion removes them with the session. Portable backups omit the logs because they may include replaced or removed messages. Manage sessions with sync owners, shares or inconsistent events in OpenCode.
- Exports complete relational dumps (`session`, `project`, `message`, `part`, plus optional `session_message` and `todo` rows) from an initialized `opencode.db` SQLite database.
- Supports **`Include descendants`**: recursively collects child/grandchild `parent_id` session trees so backup scope matches deletion scope.
- **Import semantics (`opencode_store.rs`)**: runs inside a single SQLite transaction, preserves original session IDs and project links, skips already-identical rows, and rejects conflicting existing sessions rather than overwriting.
- **Trash semantics**: recoverable deletion moves the selected session tree into the `prismdeck_trash_v1` table inside the same `opencode.db`. Export an `.opencodechat` archive to keep an external backup outside the database.

### Claude Code (`.claude-codechat`)
- Streams raw `.jsonl` main and subagent transcripts directly into the ZIP with exact byte-size and SHA-256 verification.
- Uses canonical IDs (`<sessionId>::subagent::<file_stem>`) to disambiguate subagents that share the parent's `sessionId`.
- Supports **`Include descendants`** (both from individual selections and project-entry backups) so parent + subagent trees are exported together when requested and cleanly omitted when unchecked.
- **Import semantics**: preserves original relative paths and session IDs, rejects symlink/traversal escapes, skips byte-identical existing files, and stops on conflicting content.
- **Two-phase atomic tree trash (`native_trash.rs`)**:
  - Moving a batch to trash, restoring a family group, or purging a group executes in two phases under a cross-process `.prismdeck-trash.lock` file: Phase 1 renames every member to a staging path; if any member is locked or fails, every earlier rename rolls back so trash never ends up half-deleted.
  - Same-batch parent + subagent files are grouped atomically by batch prefix (`tag[..28]`). If an operation was interrupted mid-staging (leaving `.purging-*` files on disk), PrismDeck automatically reunites them with their sibling batch on next launch so the full tree can be restored or purged cleanly.

### Gemini CLI (`.gemini-clichat`)
- Supports **both legacy `.json` and newer `.jsonl` (`$set` patch)** chat logs inside `~/.gemini/tmp/<alias>/chats/`, strictly separated from Google Antigravity.
- Validates JSON/JSONL syntax, session ID consistency, SHA-256 digests, and rejects truncated in-progress JSONL tails.
- **Windows OS-aware project alias conflict guard (`gemini_projects.rs` + `project_paths.rs`)**: during both read-only **Inspect** and **Import**, PrismDeck checks the target `projects.json` using real Windows filesystem identity and Unicode case-folding (while respecting NTFS case-sensitive directories). If the source alias (e.g. `Équipe` for Project A) collides with a target alias mapped to a different project (e.g. `équipe` for Project B), both Inspect and Import abort cleanly with zero files written.
- Uses the same two-phase atomic trash, rollback, and interrupted-staging recovery as Claude Code.

---

## Codex Formats (`.codexchat`, `.codexproject`, legacy `.codexpack`/`.codexbundle`)

Inspection, package creation, dry-run validation, `.jsonl.zst` decoding/recompression, and import run in the built-in C# engine without any third-party migration tool. **Codex CLI 0.148.0+** (or compatible desktop/VS Code runtime) is used only for official deletion and supported legacy-sidebar repair.

- **Container schemas**: one-project `.codexchat` (schema 2), one-project `.codexproject` (schema 3), multi-project `.codexchat` / `.codexproject` (schema 5).
- **`.codexchat` vs `.codexproject`**: `.codexchat` stores selected conversations (plus recursive descendant trees when requested); `.codexproject` adds project-directory file payloads (ordinary files, empty directories, timestamps; skips symlinks/junctions/ACLs/ADS).
- **Identity & path modes**: supports workspace path reassociation, **Merge by original ID** (lineage tracking for cross-machine round-trips), and **Copy as new conversations** (remapping 3-level parent-child Thread IDs together).
- **Compressed `.jsonl.zst` & paginated rollouts**: bounded streaming decode up to **8 GiB** (512 MiB per entry when rewriting IDs), atomic recompression on merge with rollback snapshots, and integer `ordinal` continuity checks.
- **Project-file conflict modes & limits**: Require empty destination (default), Keep existing files, or Overwrite with recovery ZIP backup. Limits: 50,000 entries and 128 GB expanded per archive, 32 GB per entry, 16 MB metadata, 64 MB single JSONL record during rewriting, rejects >=16 MB entries with >10,000:1 expansion ratio.

---

## Google Antigravity Formats (`.agchat`, `.agproject`)

Targets Windows Desktop **2.37.0** SQLite storage (`%USERPROFILE%\.gemini\antigravity`, with Windows 8.3 short-path normalization). Exit Antigravity before write operations.

- **`.agchat`**: selected conversation SQLite databases, auxiliary files, and native summary/index records.
- **`.agproject`**: adds a local project directory payload via the shared validated conflict layer.
- **Import semantics**: preserves original conversation ID and project ownership; skips already-contained history; merges strictly verified prefix extensions; **stops on divergent histories** rather than overwriting. Generating a copy with a new ID or reassigning an imported conversation to a different Antigravity project is not supported.

---

## DeepSeek Harness Formats (`.dshchat`, `.dshproject`)

Targets Desktop **0.2.0-rc.2** (`workspace v2` / `session v4`, `schema: 1`, `engine: deepseek-harness`).

- Supports `.jsonl` and multi-frame `.jsonl.zstd` logs (128 MiB per log; 2,000,000-character preview cap; up to 10,000 sessions and 50,000 declared files per session).
- Supports 3-level descendant trees, lineage merge (prefix continuations, preserving target-only attachments, rejecting conflicts), independent copy with parent-ID remapping, and transaction manifests inside `conversation-manager-trash` for interrupted-operation recovery.
- Automated write regression tests use isolated synthetic fixtures; keep independent backups when writing to real DSH stores.

---

## Confidentiality

All formal backup packages, overwrite recovery ZIPs, and app-trash records are **unencrypted**. Treat them as sensitive files containing prompts, responses, code, paths, and potential secrets; never attach real packages to public issues.
