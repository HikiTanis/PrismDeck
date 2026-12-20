# Contributing to PrismDeck (AI Conversation Manager)

Use synthetic histories and keep changes focused. The default README is Chinese (`README.md`); keep both Chinese and English docs (`README.md` / `README.en.md`, `docs/*.md` / `docs/*.zh-CN.md`, `CHANGELOG.md`, and `docs/releases/v<version>.md`) synchronized when behavior changes.

## Development

Windows x64, Node.js 24 (x64 with Zstandard), .NET SDK 8, Rust stable MSVC, and Microsoft C++ Build Tools are required.

```powershell
.\scripts\package.ps1 -SkipUiTests
```

This builds the React 19 / Tauri 2 desktop app and C#/Node compatibility engines, runs frontend, Rust, bridge, bilingual C# engine, DSH, Antigravity, and updater-smoke regressions, and verifies installer/portable packages under `release/v<version>/`. Omit `-SkipUiTests` on an interactive Windows desktop when testing retained WPF windows and render behavior.

See [desktop/README.en.md](../desktop/README.en.md) ([中文](../desktop/README.md)), [docs/ARCHITECTURE.md](../docs/ARCHITECTURE.md), and [docs/RELEASING.md](../docs/RELEASING.md). `VERSION`, npm manifests/lockfile, Cargo manifest/lockfile, and Tauri config must agree. Release tags (`v<version>`) must match `VERSION`.

## Contribution Rules

- Keep frontend changes in `desktop/src`, native 6-harness core/telemetry/pricing/FTS5/export/trash/OS-path-safety/windowing in `desktop/src-tauri/src`, and Codex/DSH/Antigravity compatibility engines in `src/CodexConversationManager` and `adapters/`.
- Use invented IDs and isolated temporary homes. Never commit real conversations, bundles, SQLite databases, absolute personal paths, secrets, or screenshots of private data.
- Include both Chinese and English for user-facing text and GitHub documentation.
- Keep metrics auditable and honest: preserve explicit **Measured / Estimated (`≈`) / Unavailable (`—`)** provenance, unpriced request coverage disclosures, and strict separation between API cost estimates and subscription quotas.
- Preserve path boundaries, OS-aware cross-provider project-folder protection (`project_paths.rs`), deletion scope review, stale-scope checks, operation locks, two-phase atomic rollback, `.purging-*` crash recovery, and failed-group-only retry.
- Keep provider package formats isolated (`.codexchat`/`.codexproject`, `.dshchat`/`.dshproject`, `.agchat`/`.agproject`, `.opencodechat`, `.claude-codechat`, `.gemini-clichat`, plus legacy Codex `.codexpack`/`.codexbundle` imports) and keep export/import limits unified so every exported package is restorable by the same version.
- Preserve Codex `.jsonl.zst` reading, complete decoded backup, lineage rewriting, and byte-preserving rollback tests.
- Do not commit `node_modules`, `engine/`, `target/`, `dist/`, `output/`, runtime caches, or release binaries. Distribute binaries through GitHub Releases.
- Describe changed behavior and actual validation in the PR. Retain known compatibility limits unless supported by new evidence.

By submitting a new contribution, you agree to license it under [MITNC-1.0 (MIT + NO CLAUDE)](../LICENSE). Preserve third-party license notices.
