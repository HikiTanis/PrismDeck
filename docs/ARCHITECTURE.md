# PrismDeck (AI Conversation Manager v3.0) Architecture

[简体中文](ARCHITECTURE.zh-CN.md) · **English**

## Hybrid Desktop, Native Rust Core & Compatibility Engines

PrismDeck upgrades the desktop frontend to **React 19 + TypeScript** with a multi-window Liquid Glass UI hosted in **Tauri 2 + Rust**. All six harnesses share a unified Rust native core for live speed, usage/billing analytics, FTS5 full-text search, cross-provider project-folder safety, and native backup/trash (`OpenCode`, `Claude Code`, `Gemini CLI`), while retaining the battle-tested **C# (.NET Framework 4.8) and bundled Node.js compatibility engines** for `Codex`, `Antigravity`, and `DSH`.

```text
React 19 / TypeScript (Liquid Glass Multi-Window UI)
  ├── Main Window (Cockpit, Usage History, Unified Vault, Search & Privacy)
  ├── Floating Orb HUD  <── mutually exclusive ──>  Tray Popover (pinnable)
  ├── Windows Taskbar Docked Widget (beside clock)
  └─> Tauri 2 / Rust Host (typed IPC, command allowlist, vibrancy, updater)
        ├── Native Rust Core (all 6 harnesses)
        │     ├── harnesses.rs           Dynamic 6-harness registry, catalog & reader
        │     ├── local_live.rs          Live 6-source filesystem/WAL/stream speed watcher
        │     ├── opencode_live.rs       Optional loopback OpenCode SSE + concurrent merge
        │     ├── telemetry.rs           Recent scan, token/cost/cache & project attribution
        │     ├── history.rs             Full-history daily, model, reasoning & CSV reports
        │     ├── report_cache.rs        Persistent usage-history.sqlite metadata cache
        │     ├── pricing.rs / reference_prices.rs / antigravity_models.rs
        │     │                          Offline catalogs + custom model-prices.sqlite + step lookup
        │     ├── search_index.rs        Local SQLite FTS5 search across all 6 harnesses (2M chars)
        │     ├── native_export.rs       Streaming O(1)-RAM backup/import (.opencodechat/.claude-codechat/.gemini-clichat)
        │     ├── native_trash.rs        Two-phase atomic tree trash, lock & .purging-* crash recovery
        │     ├── opencode_store.rs      Transactional SQLite import & prismdeck_trash_v1
        │     ├── local_archive.rs       PrismDeck-local archive table in vault.sqlite
        │     ├── project_paths.rs       OS directory identity, NTFS case-sensitivity & Unicode folding
        │     ├── gemini_projects.rs     OS-aware Gemini CLI projects.json alias registry
        │     ├── window_shell.rs        Windows Acrylic/Mica, Orb/Popover mutual exclusion & taskbar dock
        │     └── updater.rs             Dual-repo allowlist (PrismDeck + legacy) & SHA-256 verifier
        └── Compatibility Engines (Codex / DSH / Antigravity)
              ├── --desktop-read         Catalog, statistics & cached preview
              └── --desktop-operation    Backup, import, deletion, trash, repair, recovery
                    ├── C# Codex storage, Zstd rollouts & official CLI deletion
                    ├── Node DSH workspace v2 / session v4 (Zstd) adapter
                    └── Node Antigravity SQLite storage & merge adapter
```

The frontend has no arbitrary shell or filesystem execution surface. Rust validates every provider, action, and identifier, enforces bounded reads (32 MiB IPC limit, 90-second read timeout), serializes write mutations under a cross-operation lock, guards window closure during writes or updates, and enforces cross-provider shared project-folder protection before allowing directory deletions.

## Source Layout

- `desktop/src/`:
  - `App.tsx`: Unified multi-harness workspace, concurrent 6-source loading, inline source filter pills, cross-source selection retained across filters, and Cockpit-to-Vault deep-linking.
  - `unifiedVault.ts`: Platform-aware workspace path normalization, cross-harness project grouping, trailing-segment disambiguation, composite keys (`provider::home::id`), and grouped selection summaries.
  - `CockpitView.tsx`: Graphical live cockpit (speed dial, live speed curve, auditable token/cache concentric donut, multi-harness share & zero-credential quota arcs, workspace project leaderboard, recent pulse drawer).
  - `UsageHistoryView.tsx` & `ModelPriceEditor.tsx`: Usage & cost analytics workbench (`ResizeObserver` 1:1 dual-axis SVG chart, synced daily heatmap, interactive model donut, request-driven pulse bars, editable custom model reference prices, CSV export with pricing coverage disclosure).
  - `Operations.tsx`: Separate `Back up selected conversations…` vs `Back up entire project & files…`, `Include descendants` control, per-source grouped backup/delete/archive flows, cross-provider folder-block explanations, failed-group-only retry, and per-provider Import/Trash/Repair/Recovery tabs.
  - `ConversationView.tsx` & `components/MarkdownText.tsx`: Continuous virtualized message reader (`@tanstack/react-virtual`), numbered question navigation, full Claude `tool_result` display, safe Markdown rendering, collapsible thinking/tool cards, and Markdown copy.
  - `SearchAndPrivacyView.tsx`: Local SQLite FTS5 search (`Ctrl+K`), Air-Gap offline toggle, custom harness directories, Claude statusline configuration, and glass/HUD controls.
  - `OrbHudView.tsx`, `PopoverView.tsx`, `HudView.tsx`, `TaskbarWidgetView.tsx`, `useWindowDrag.ts`, `liveTelemetry.tsx`: Isolated live telemetry context, mutually exclusive Orb HUD & Tray Popover, smooth native drag, and Windows taskbar widget.
- `desktop/src-tauri/src/`: Rust host, native 6-harness core, pricing, telemetry, FTS5 search, native export/trash, OS path safety, window shell, and verified dual-repo updater.
- `desktop/src-tauri/pricing/`: Bundled offline MIT-licensed price catalogs (`prices.json`, `supplement.json`, `LICENSE`).
- `src/CodexConversationManager/`: C# Codex engine, package validation, lineage, transactions, deletion, repair, preview cache, and retained WPF regression sources.
- `adapters/dsh/` & `adapters/antigravity/`: Bundled Node.js storage, package, merge, and recovery adapters.
- `desktop/tests/`, `desktop/src/*.test.tsx`, `tests/`: Frontend, Rust, compatibility bridge, Antigravity, DSH, and retained WPF tests.
- `scripts/`: Build, test, packaging, price-supplement generation, and release verification (`Verify-Release.ps1`, `package.ps1`).

## Multi-Harness Isolation & Cross-Provider Safety

While the Unified Vault aggregates all 6 harnesses by workspace path or timeline, **storage formats, data homes, backups, trash, and mutations remain strictly isolated per provider**:

- Each provider uses its own dedicated backup extension (`.codexchat`/`.codexproject`, `.agchat`/`.agproject`, `.dshchat`/`.dshproject`, `.opencodechat`, `.claude-codechat`, `.gemini-clichat`) and isolated trash store.
- Multi-source selections execute grouped per provider: backups generate one package per provider (exporting selected IDs only unless `Back up entire project & files…` is invoked); multi-source deletes run per-provider previews, default `projectMode: "none"` to preserve shared directories, and allow retrying only failed groups.
- **Cross-provider project-folder guard (`main.rs` + `project_paths.rs`)**: Whenever a user requests deleting a project directory in Codex, Antigravity, or DSH, the Rust host scans all other 5 configured harnesses — including every root in Antigravity multi-root workspaces (`workspace_uris`) — using OS directory identity and Windows Unicode case-folding (`CompareStringOrdinal`) while respecting per-directory NTFS case-sensitivity flags (`FileCaseSensitiveInfo`). Any external reference or unreadable/incomplete external index blocks directory deletion.

## Codex catalog and deletion

Lists and scope previews share a local SQLite cache of protected header metadata. A hit requires a matching hash of the bytes consumed by the decoder. A deletion command builds its own scope from the original files. Before each request it checks the live SQLite relationships, history dependencies and target hashes again. One app server handles a single batch in one data folder. A missing or mismatched acknowledgment stops subsequent requests.

The UI applies unique confirmed IDs to the affected projects, then refreshes the source in the background. If the refresh fails, the affected source stays read-only until verification succeeds.

## Telemetry Provenance, Pricing & Caching

- **Explicit provenance**: Every metric carries `measured`, `estimated` (`≈`), or `unavailable` (`—`). API-equivalent cost estimates are strictly separated from subscription windows (Codex local rollout `5h / 7d` rate limits and optional user-configured Claude Code statusline JSON).
- **Local pricing**: Bundled snapshots of Agent Speed (`prices.json`), CC Switch, and `models.dev` (`supplement.json`) resolve model costs locally; user-entered custom model prices are stored in `%LOCALAPPDATA%\PrismDeck\model-prices.sqlite`. Unpriced requests are surfaced explicitly in both UI summaries and CSV exports.
- **Usage metadata cache**: `%LOCALAPPDATA%\PrismDeck\usage-history.sqlite` caches per-response telemetry metadata (no conversation text) so unchanged files are reused quickly across restarts.
- **Preview cache (`DesktopPreviewCache`)**: Persists parsed Codex/DSH/Antigravity messages under `%LOCALAPPDATA%\CodexConversationManager\PreviewCache-v1` (24-hour TTL, ~512 MiB budget, invalidated on source change or deletion).
- **Search index (`search_index.rs`)**: Opt-in local SQLite FTS5 database under `%LOCALAPPDATA%\PrismDeck\`, covering all 6 harnesses up to 2,000,000 characters per message, with post-delete purge and failure surfacing.

## Distribution & Verification

`VERSION` is the single source of truth across `desktop/package.json`, `desktop/package-lock.json`, `desktop/src-tauri/Cargo.toml`, `desktop/src-tauri/Cargo.lock`, `desktop/src-tauri/tauri.conf.json`, `src/CodexConversationManager/CodexConversationManager.csproj`, READMEs, `CHANGELOG.md`, and `docs/releases/v<version>.md`.

`scripts/package.ps1 -SkipUiTests` runs full build, tests, NSIS + Portable packaging, `SHA256SUMS.txt` and `update.json` generation, and `scripts/Verify-Release.ps1`. GitHub Actions publishes stable tags as `Latest` and prerelease tags (e.g. `v3.0.0-beta.3`) as GitHub Pre-releases.
