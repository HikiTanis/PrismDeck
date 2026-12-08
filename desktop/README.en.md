# PrismDeck (AI Conversation Manager v3.0) · Desktop Development Guide

[简体中文](README.md) · **English**

This directory contains the **PrismDeck (formerly AI Conversation Manager)** desktop application: a React 19 + TypeScript multi-window Liquid Glass UI hosted by Tauri 2 + Rust with a native 6-harness core. For end-user documentation see [README.en.md](../README.en.md); for system design see [docs/ARCHITECTURE.md](../docs/ARCHITECTURE.md).

## Prerequisites

Windows x64, Node.js 24 (x64 with Zstandard support), .NET SDK 8, Rust stable MSVC, and Microsoft C++ Build Tools (Desktop development with C++). Runtime also requires `.NET Framework 4.8` and `Microsoft Edge WebView2 Runtime`.

From the repository root:

```powershell
# Build UI, compatibility engine, and desktop binary, then run frontend/bridge/Rust/updater-smoke checks
.\desktop\scripts\build.ps1

# Full release-grade build, full test suite, and NSIS/Portable packaging verification
.\scripts\package.ps1 -SkipUiTests
```

Runnable desktop output is staged to `artifacts/desktop/`; verified release assets are written to `release/v<version>/`. Root `VERSION` must match `desktop/package.json`, `desktop/package-lock.json`, `desktop/src-tauri/Cargo.toml`, `desktop/src-tauri/Cargo.lock`, and `desktop/src-tauri/tauri.conf.json`.

For daily iteration inside `desktop/`:

```powershell
npm ci
npm run prepare:engine
npm run desktop:dev
```

Browser-only UI preview: `npm run dev` (uses synthetic fixtures in [demo.ts](src/demo.ts) and never reads real local data).

## Verification Commands

```powershell
# Inside desktop/
npm run build
npm test
npm run test:bridge
cargo test --manifest-path src-tauri/Cargo.toml --locked

# From repository root (DSH backend tests)
node --test tests/dsh/backend.test.cjs
```

- `npm test` (Vitest + Testing Library): Unified Vault grouping/filtering/selection, grouped multi-source backup/delete & failed-group retry, cross-provider shared-folder blocking, custom model price editor, Cockpit data consistency & deep-linking, 1:1 Usage History charts/heatmap, and in-app updater UX.
- `npm run test:bridge`: isolated synthetic fixtures verifying Codex, DSH, and Antigravity backup, 3-level descendant-tree import/copy/merge, deletion, recovery, Zstandard decoding, and Windows 8.3 short paths.
- `cargo test --locked`: Rust 6-harness telemetry & live speed, offline pricing catalogs + custom reference prices, history aggregation, all-6-source FTS5 indexing (2M-char cap), streaming native backup/import with unified limits, two-phase atomic tree trash + `.purging-*` crash recovery, OS-aware directory overlap & Gemini alias conflict protection, and dual-repo updater security checks.

## Module Layout

- **Frontend (`desktop/src/`)**:
  - `App.tsx`, `unifiedVault.ts`: concurrent 6-harness loading, normalized cross-harness workspace grouping, composite session keys, and Cockpit-to-Vault deep-linking.
  - `CockpitView.tsx`, `UsageHistoryView.tsx`, `ModelPriceEditor.tsx`: graphical live cockpit, 1:1 dual-axis charts, synced daily heatmap, custom reference price editor, and CSV exports with pricing coverage disclosure.
  - `Operations.tsx`: distinct `Back up selected conversations…` vs `Back up entire project & files…`, `Include descendants` toggle, grouped multi-source operations, cross-provider block notices, and failed-group-only retry.
  - `ConversationView.tsx`, `components/MarkdownText.tsx`: virtualized continuous reader, numbered navigation, full Claude `tool_result` rendering, safe Markdown, and Markdown copy.
  - `SearchAndPrivacyView.tsx`: all-6-source FTS5 search (`Ctrl+K`), Air-Gap offline toggle, custom harness directories, and Liquid Glass/HUD settings.
  - `OrbHudView.tsx`, `PopoverView.tsx`, `HudView.tsx`, `TaskbarWidgetView.tsx`, `useWindowDrag.ts`, `liveTelemetry.tsx`: live telemetry context, mutually exclusive Orb HUD & Tray Popover, smooth native dragging, and Windows taskbar widget.
- **Rust Host (`desktop/src-tauri/src/`)**:
  - `main.rs`: typed IPC, command allowlist, cross-provider shared project-folder guard, operation lock, and close protection.
  - `harnesses.rs`, `local_live.rs`, `opencode_live.rs`, `telemetry.rs`: 6-harness registry, local filesystem/WAL/SSE live speed & concurrent merge.
  - `pricing.rs`, `reference_prices.rs`, `antigravity_models.rs`, `history.rs`, `report_cache.rs`: bundled pricing catalogs, custom reference prices, Antigravity step model lookup, full-history aggregation, and SQLite metadata cache.
  - `native_export.rs`, `native_trash.rs`, `opencode_store.rs`, `local_archive.rs`: streaming native backup/import, two-phase atomic tree trash with `.purging-*` recovery, transactional OpenCode SQLite writes, and PrismDeck local archive.
  - `project_paths.rs`, `gemini_projects.rs`: Windows OS directory identity, NTFS case-sensitivity check, Unicode case-folding, and Gemini CLI alias registry.
  - `search_index.rs`, `window_shell.rs`, `updater.rs`: all-6-source FTS5 index, Acrylic/Mica multi-window lifecycle, and dual-repo SHA-256 updater.
- **Compatibility Engines (`src/CodexConversationManager/` & `adapters/`)**:
  - `DesktopReadBridge.cs`, `DesktopPreviewCache.cs`, `DesktopOperations.cs`, `DesktopPackages.cs`, plus Node DSH/Antigravity adapters.

## Packaging

`desktop/scripts/package.ps1` produces the NSIS installer (`PrismDeck`), Portable ZIP, `SHA256SUMS.txt`, and `update.json` (bundling Node.js runtime, C# engine dependencies, and third-party notices). Pass `-SkipBuild` to reuse an existing build.

Use root `scripts/package.ps1` as the canonical release entry point. Never commit `engine/`, `target/`, `dist/`, `release/`, `output/`, or real local data.
