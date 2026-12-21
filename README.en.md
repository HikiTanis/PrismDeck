# PrismDeck (formerly AI Conversation Manager)

The current source tree uses [MITNC-1.0 (MIT + NO CLAUDE)](LICENSE). Commercial use, modification and redistribution are permitted under its terms for everyone except Anthropic and the other parties defined in Section 2. Redistributors must retain the copyright notice, permission notice and Section 2 restrictions. Third-party components and earlier releases retain their respective licenses.

> **PrismDeck `v3.0.4` for Windows** tracks live output speed, estimates API-equivalent costs and organizes local conversations by project across six AI coding tools.

PrismDeck brings together **Codex, Google Antigravity, DeepSeek Harness (DSH), OpenCode, Claude Code, and Gemini CLI** in one local desktop workspace: real-time output speed, token & cost analytics, zero-credential quota tracking, full-text search, and safe backup/restore/trash workflows. Everything stays on your machine — PrismDeck **never reads browser cookies, OAuth tokens, or API keys**, and offers one-click **Air-Gap Offline Mode**.

[简体中文](README.md) · [Download stable for Windows x64](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.4) · [v3.0.4 release notes](docs/releases/v3.0.4.md) · [Upgrade instructions](docs/UPDATES.en.md)

---

**New in 3.0.4**  Right-click the floating orb or popover to switch layouts. Each remembers your choice. The full panel has a denser background for easier reading, while smaller widgets let more light through. Speed readings recover from missed updates and clear stale values after output stops. The Windows taskbar widget leaves more room for the notification area.

## Highlights

- **6-Harness Live Speed & Liquid Glass Surfaces**: Watches all six local harness stores (plus optional OpenCode loopback SSE at `127.0.0.1:4096` with concurrent-session merge) for responsive live output speed (`tok/s`), active agent inspection, and reasoning-effort readouts. Includes a redesigned **Floating Orb HUD**, a pinnable **Tray Popover** (mutually exclusive with the Orb so they never overlap, with smooth native dragging), and a **Windows Taskbar widget** docked beside the clock.
- **Usage and cost estimates** now include **GPT-6.3 Astra**, with a pricing tier selected for each request based on total input including cache. PrismDeck calculates API-equivalent costs from fresh input, cache reads, cache writes and output tokens recorded locally. You can override bundled reference prices from Agent Speed, CC Switch and `models.dev`. The UI and CSV exports flag unpriced requests. Costs appear as estimates (`≈`) or lower bounds (`≥`) when some requests lack a price. Subscription usage comes from local Codex `5h / 7d` windows or optional Claude Code statusline JSON. Check your provider’s invoice for actual charges. [Bundled rates and sources](desktop/src-tauri/pricing/prices.json)
- **Unified 6-Harness Vault with Full Read/Write Management**: Groups scattered conversations across tools by normalized workspace path (or switches to Timeline view with saved preference, showing trailing path segments for same-named directories). Supports cross-source selection retained across filters, per-source packaged backups, optional descendant-inclusive (`includeDescendants`) tree exports, per-source delete previews, and failed-group-only retry.
- **Cross-Provider Shared Project-Folder Protection**: Before deleting a project directory from Codex, Antigravity, or DSH, the Rust host inspects all other 5 configured harnesses (including Antigravity multi-root workspaces and Windows OS directory identity / Unicode case-folding while honoring NTFS case-sensitive directories) and blocks deletion if any external conversation references that folder or an ancestor/descendant, or if any index is incomplete.
- **Local SQLite FTS5 Search Across All 6 Harnesses**: Opt-in local full-text search (`Ctrl+K`) indexing up to 2,000,000 characters per message, paired with a virtualized Markdown reader (full Claude Code `tool_result` rendering, collapsible thinking/tool cards, and Markdown copy).
- **Hardened Local Storage & Crash-Safe Trash**: Streaming `O(1)`-RAM backups up to 1 GiB per file-based session and 4 GiB per package, with identical `10,000`-session and `8 MiB` manifest ceilings enforced on both export and import. Claude Code and Gemini CLI use two-phase atomic tree trash/restore/purge with cross-process locking and automatic recovery of crash-interrupted `.purging-*` staging files.

---

## 6-Harness Support Matrix (`v3.0.4`)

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

Choose the Windows x64 installer or portable ZIP. On `v2.1.0` through `v2.2.1`, `v3.0.0-beta.x`, `v3.0.0` through `v3.0.3`, use **Check for updates** and confirm the download and restart. [Stable release](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.4) · [Upgrade instructions](docs/UPDATES.en.md)

| Asset | Description |
| --- | --- |
| `AI-Conversation-Manager-3.0.4-Windows-x64-Setup.exe` | Per-user NSIS installer with Chinese and English setup screens. The app appears as **PrismDeck**. |
| `AI-Conversation-Manager-3.0.4-Windows-x64-Portable.zip` | Portable build — extract the entire folder and run `Start.cmd` or `conversation-manager-desktop.exe` (keep `engine/` alongside it) |
| `SHA256SUMS.txt` | Official SHA-256 checksums |
| `update.json` | Stable update manifest with download URLs, byte sizes and SHA-256 digests for both packages |

> **Why do release filenames keep the `AI-Conversation-Manager-...` prefix?**
> Older updaters check the asset name and repository path. PrismDeck keeps the existing filename prefix, the `conversation-manager-desktop.exe` executable and the original repository URLs in `update.json`. GitHub redirects those URLs to `HikiTanis/PrismDeck`. If an old shortcut still opens 2.x, launch PrismDeck from the Start menu or run the installer above.

### Requirements & Verification

- **System requirements**: 64-bit Windows 10/11, `.NET Framework 4.8`, and `Microsoft Edge WebView2 Runtime` (the installer can bootstrap missing WebView2; Node.js with Zstandard support is bundled under `engine/runtime/`).
- **Codex deletion / repair**: Requires a locally installed **Codex CLI 0.148.0+** (or compatible Codex Desktop / VS Code extension runtime). Reading, backup, and import run directly inside the built-in native engine.
- **Checksum verification**: Windows executables are currently **not Authenticode-signed**, so Windows SmartScreen may warn on first launch. Verify downloads against `SHA256SUMS.txt` before running:

```powershell
Get-FileHash -Algorithm SHA256 .\AI-Conversation-Manager-3.0.4-Windows-x64-Portable.zip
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
| Changelog & Release Notes | [CHANGELOG.md](CHANGELOG.md) · [v3.0.4](docs/releases/v3.0.4.md) | [CHANGELOG.md](CHANGELOG.md) · [v3.0.4](docs/releases/v3.0.4.md) |
| Security, Support & Contributing | [.github/SECURITY.md](.github/SECURITY.md) · [.github/SUPPORT.md](.github/SUPPORT.md) · [.github/CONTRIBUTING.md](.github/CONTRIBUTING.md) | [LICENSE](LICENSE) · [THIRD-PARTY-NOTICES.txt](THIRD-PARTY-NOTICES.txt) |

---

## Building from Source

Building and testing the packages requires Windows x64, Node.js 24 (x64 with Zstd), .NET SDK 8, Rust stable MSVC, Microsoft C++ Build Tools and the official Codex CLI for the deletion integration test.

```powershell
# Build, run full test suites, package Setup.exe + Portable.zip, and verify checksums & contents
.\scripts\package.ps1 -SkipUiTests
```

Verified release artifacts are written to `release/v3.0.4/`. See [desktop/README.en.md](desktop/README.en.md) for daily development and targeted test commands.
