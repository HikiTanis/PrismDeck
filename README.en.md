# PrismDeck (formerly AI Conversation Manager)

> **Public Beta `v3.0.0-beta.3` (Pre-release)**: **AI Conversation Manager** has evolved into **PrismDeck** — a local-first **Liquid Glass AI Agent Cockpit, Verifiable Usage & Cost Workbench, and Unified 6-Harness Conversation Vault** for Windows.

PrismDeck brings together **Codex, Google Antigravity, DeepSeek Harness (DSH), OpenCode, Claude Code, and Gemini CLI** in one local desktop workspace: real-time output speed, token & cost analytics, zero-credential quota tracking, full-text search, and safe backup/restore/trash workflows. Everything stays on your machine — PrismDeck **never reads browser cookies, OAuth tokens, or API keys**, and offers one-click **Air-Gap Offline Mode**.

[简体中文](README.md) · **Beta `v3.0.0-beta.3`** · [Download Beta](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.0-beta.3) · [v3.0.0-beta.3 Release Notes](docs/releases/v3.0.0-beta.3.md) · [Stable v2.2.1](https://github.com/HikiTanis/PrismDeck/releases/tag/v2.2.1)

---

## Highlights

- **6-Harness Live Speed & Liquid Glass Surfaces**: Watches all six local harness stores (plus optional OpenCode loopback SSE at `127.0.0.1:4096` with concurrent-session merge) for responsive live output speed (`tok/s`), active agent inspection, and reasoning-effort readouts. Includes a redesigned **Floating Orb HUD**, a pinnable **Tray Popover** (mutually exclusive with the Orb so they never overlap, with smooth native dragging), and a **Windows Taskbar widget** docked beside the clock.
- **Verifiable Usage & Cost Analytics**: Ships bundled offline price catalogs (Agent Speed + CC Switch + `models.dev`) plus **custom user reference prices** (`model-prices.sqlite`). Every figure preserves explicit **Measured / Estimated (`≈`) / Unavailable (`—`)** provenance, discloses unpriced request coverage in both the UI and CSV exports, and strictly separates API-equivalent cost estimates from subscription quotas (Codex local `5h / 7d` windows and optional Claude Code statusline JSON).
- **Unified 6-Harness Vault with Full Read/Write Management**: Groups scattered conversations across tools by normalized workspace path (or switches to Timeline view with saved preference, showing trailing path segments for same-named directories). Supports cross-source selection retained across filters, per-source packaged backups, optional descendant-inclusive (`includeDescendants`) tree exports, per-source delete previews, and failed-group-only retry.
- **Cross-Provider Shared Project-Folder Protection**: Before deleting a project directory from Codex, Antigravity, or DSH, the Rust host inspects all other 5 configured harnesses (including Antigravity multi-root workspaces and Windows OS directory identity / Unicode case-folding while honoring NTFS case-sensitive directories) and blocks deletion if any external conversation references that folder or an ancestor/descendant, or if any index is incomplete.
- **Local SQLite FTS5 Search Across All 6 Harnesses**: Opt-in local full-text search (`Ctrl+K`) indexing up to 2,000,000 characters per message, paired with a virtualized Markdown reader (full Claude Code `tool_result` rendering, collapsible thinking/tool cards, and Markdown copy).
- **Hardened Local Storage & Crash-Safe Trash**: Streaming `O(1)`-RAM backups up to 1 GiB per file-based session and 4 GiB per package, with identical `10,000`-session and `8 MiB` manifest ceilings enforced on both export and import. Claude Code and Gemini CLI use two-phase atomic tree trash/restore/purge with cross-process locking and automatic recovery of crash-interrupted `.purging-*` staging files.

---

## 6-Harness Support Matrix (`v3.0.0-beta.3`)

| Harness | Live Speed | Usage History & FTS5 | Chat Backup / Original-ID Import | Full Project + Files Backup | Trash / Restore / Purge | Archive & Key Capabilities |
| --- | :---: | :---: | :---: | :---: | :---: | --- |
| **Codex** | Local rollout watcher | Full history + local `5h/7d` quotas | `.codexchat` (+ legacy `.codexpack`/`.codexbundle`) | `.codexproject` | Official CLI delete + app trash | `.jsonl.zst`, 3-level trees, path reassociation, merge/copy, native archive |
| **Google Antigravity** | Local measured + step model lookup | Full history + FTS5 | `.agchat` (preserves original ID & project) | `.agproject` | App trash + restore | Desktop 2.37.0 SQLite, Windows 8.3 short paths, multi-root guard, native archive |
| **DeepSeek Harness (DSH)** | Local rollout watcher | Full history (incl. v4 Zstd) + FTS5 | `.dshchat` (merge / copy) | `.dshproject` | App trash + transaction recovery | Desktop 0.2.0-rc.2, `session v4` multi-frame Zstd, 3-level trees, native archive |
| **OpenCode** | SQLite/WAL + optional SSE concurrent merge | Full history + FTS5 | `.opencodechat` (optional descendants) | — | Transactional SQLite `prismdeck_trash_v1` tree | Initialized `opencode.db` writes, PrismDeck local archive (`vault.sqlite`) |
| **Claude Code** | Local JSONL watcher | Full history + optional statusline quota + FTS5 | `.claude-codechat` (optional subagents) | — | Two-phase atomic tree trash + crash recovery | Canonical subagent ID disambiguation, full `tool_result` view, PrismDeck local archive |
| **Gemini CLI** | Local JSON / JSONL watcher | Full history + FTS5 | `.gemini-clichat` (JSON & JSONL `$set`) | — | Two-phase atomic trash + crash recovery | Isolated from Antigravity, Windows OS-aware alias conflict guard, PrismDeck local archive |

> **Important before writing**: Always **exit the corresponding AI client completely** before running backup, import, archive, delete, or restore operations. All formal backup packages, app-trash entries, and local FTS5 search indexes are **unencrypted** — store and handle them as sensitive files.

---

## Download & Install (Windows x64)

Download from [v3.0.0-beta.3 Pre-release](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.0-beta.3) (or [v2.2.1 Stable](https://github.com/HikiTanis/PrismDeck/releases/tag/v2.2.1)):

| Asset | Description |
| --- | --- |
| `AI-Conversation-Manager-3.0.0-beta.3-Windows-x64-Setup.exe` | Per-user bilingual NSIS installer (installs independently as **PrismDeck** without overwriting stable `AI Conversation Manager`) |
| `AI-Conversation-Manager-3.0.0-beta.3-Windows-x64-Portable.zip` | Portable build — extract the entire folder and run `Start.cmd` or `conversation-manager-desktop.exe` (keep `engine/` alongside it) |
| `SHA256SUMS.txt` | Official SHA-256 checksums |
| `update.json` | Verified updater manifest (`prerelease: true`; never interrupts stable `v2.x` users) |

> **Why do release filenames keep the `AI-Conversation-Manager-...` prefix?**
> The repository was renamed to `HikiTanis/PrismDeck` (GitHub automatically redirects `HikiTanis/ai-conversation-manager`). Keeping the legacy asset prefix and `conversation-manager-desktop.exe` binary name preserves the seamless in-app upgrade chain for `v2.1.0`–`v2.2.1` installations when `v3.0.0` stable ships; the updated `v3.0.0-beta.3` updater validates both repository slugs.

### Requirements & Verification

- **System requirements**: 64-bit Windows 10/11, `.NET Framework 4.8`, and `Microsoft Edge WebView2 Runtime` (the installer can bootstrap missing WebView2; Node.js with Zstandard support is bundled under `engine/runtime/`).
- **Codex deletion / repair**: Requires a locally installed **Codex CLI 0.148.0+** (or compatible Codex Desktop / VS Code extension runtime). Reading, backup, and import run directly inside the built-in native engine.
- **Checksum verification**: Windows executables are currently **not Authenticode-signed**, so Windows SmartScreen may warn on first launch. Verify downloads against `SHA256SUMS.txt` before running:

```powershell
Get-FileHash -Algorithm SHA256 .\AI-Conversation-Manager-3.0.0-beta.3-Windows-x64-Portable.zip
```

---

## Privacy, Safety & Known Boundaries

- **Local-first & Air-Gap Offline Mode**: No accounts, no telemetry upload, no cloud sync. Outbound connections occur only for optional stable-release update checks and optional loopback `127.0.0.1` OpenCode SSE polling — both disabled completely by **Air-Gap Offline Mode** in Search & Privacy.
- **Zero-credential observation**: PrismDeck never reads browser cookies, OAuth tokens, API keys, or login credentials from any client.
- **Operational scope boundaries**:
  - **`Back up selected conversations…`** exports only the selected conversation IDs (and their descendant subagents when `Include descendants` is enabled) — never source files. **`Back up entire project & files…`** is a separate explicit action (Codex / Antigravity / DSH).
  - Antigravity imports preserve original ID and project ownership, skipping contained history and stopping on divergent histories rather than overwriting.
  - OpenCode writes require an initialized `opencode.db` SQLite store; recoverable deletion stores session trees inside `prismdeck_trash_v1` in that same database. Export an `.opencodechat` archive to keep an external copy.
  - DSH write paths are thoroughly tested against isolated synthetic fixtures; keep independent backups when writing to real DSH stores.

---

## Documentation (English / 中文)

| Topic | English | 简体中文 |
| --- | --- | --- |
| Overview | [README.en.md](README.en.md) | [README.md](README.md) |
| Architecture & Modules | [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) | [docs/ARCHITECTURE.zh-CN.md](docs/ARCHITECTURE.zh-CN.md) |
| Backup Formats, Limits & Import Semantics | [docs/BACKUP_FORMATS.md](docs/BACKUP_FORMATS.md) | [docs/BACKUP_FORMATS.zh-CN.md](docs/BACKUP_FORMATS.zh-CN.md) |
| Privacy, Local Storage & Air-Gap | [docs/PRIVACY.md](docs/PRIVACY.md) | [docs/PRIVACY.zh-CN.md](docs/PRIVACY.zh-CN.md) |
| In-App Updater & Verification | [docs/UPDATES.en.md](docs/UPDATES.en.md) | [docs/UPDATES.md](docs/UPDATES.md) |
| Desktop Development & Tests | [desktop/README.en.md](desktop/README.en.md) | [desktop/README.md](desktop/README.md) |
| Maintainer Release Checklist | [docs/RELEASING.md](docs/RELEASING.md) | [docs/RELEASING.zh-CN.md](docs/RELEASING.zh-CN.md) |
| Changelog & Release Notes | [CHANGELOG.md](CHANGELOG.md) · [v3.0.0-beta.3](docs/releases/v3.0.0-beta.3.md) | [CHANGELOG.md](CHANGELOG.md) · [v3.0.0-beta.3](docs/releases/v3.0.0-beta.3.md) |
| Security, Support & Contributing | [.github/SECURITY.md](.github/SECURITY.md) · [.github/SUPPORT.md](.github/SUPPORT.md) · [.github/CONTRIBUTING.md](.github/CONTRIBUTING.md) | [LICENSE](LICENSE) · [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) |

---

## Building from Source

Requires Windows x64, Node.js 24 (x64 with Zstd), .NET SDK 8, Rust stable MSVC, and Microsoft C++ Build Tools.

```powershell
# Build, run full test suites, package Setup.exe + Portable.zip, and verify checksums & contents
.\scripts\package.ps1 -SkipUiTests
```

Verified release artifacts are written to `release/v3.0.0-beta.3/`. See [desktop/README.en.md](desktop/README.en.md) for daily development and targeted test commands.
