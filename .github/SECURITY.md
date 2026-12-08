# Security Policy

## Supported Versions

| Version | Supported |
| --- | --- |
| Latest stable release (`v2.2.x`) | Yes |
| Active v3.0 public beta (`v3.0.0-beta.x`, currently `v3.0.0-beta.3`) | Yes (security fixes land in the next beta/stable) |
| Older releases | Upgrade first |

Local storage formats of Codex, Antigravity, DSH, OpenCode, Claude Code, and Gemini CLI can change independently of this project. Reproduce a problem on the latest release or active beta before reporting it.

## Reporting a Vulnerability

Use the repository's GitHub **Private vulnerability reporting** or private security-advisory feature on `HikiTanis/PrismDeck`. Do not open a public issue for path-traversal, arbitrary-file-write, unsafe-deletion, archive-validation, updater-integrity, local-index-corruption, or release-supply-chain findings until a fix is available.

Include a minimal synthetic reproduction and affected version. Never send a real data root, backup package, session file, SQLite database, access token, private path, or proprietary project.

## Security Boundary

- **No credential harvesting**: PrismDeck never reads browser cookies, OAuth tokens, API keys, or login credentials from any AI client. Subscription quota display relies solely on local Codex rollout records and an optional user-configured Claude Code statusline JSON file.
- **Local-first & Air-Gap option**: Aside from optional in-app update checks against `HikiTanis/PrismDeck` (and allowlisted legacy `HikiTanis/ai-conversation-manager`) and optional loopback `127.0.0.1` OpenCode SSE polling — both disabled in **Air-Gap Offline Mode** — PrismDeck makes no outbound network calls.
- **Archive, trash & cross-provider write safeguards**:
  - The C#, Node, and native Rust (`native_export.rs`, `native_trash.rs`, `opencode_store.rs`) engines validate archive and manifest paths, enforce identical export/import size and count ceilings, reject duplicate/traversal entries, symlinks, dangerous project roots, and Windows alias collisions (`gemini_projects.rs`), verify SHA-256 digests and session identity, and run two-phase atomic staging with rollback and cross-process locks.
  - Project-directory deletions in Codex, Antigravity, and DSH run an OS-aware cross-provider reference guard (`project_paths.rs`) across all other 5 configured harnesses (including Antigravity multi-root workspaces and Windows Unicode case-folding while honoring NTFS case-sensitive directories) before permitting folder deletion.

These controls reduce risk but do not make an untrusted backup package safe. Use **Inspect first (no writes)**, review package provenance, keep independent backups, and exit the corresponding client before import, deletion, archive writes, or recovery.

## Release Authenticity

Windows binaries are currently **not Authenticode-signed**. Official release assets include `SHA256SUMS.txt` and `update.json`; verify downloaded installers/ZIPs with `Get-FileHash -Algorithm SHA256` before running or extracting. Matching hashes detect altered downloads over HTTPS/GitHub's trust chain but do not replace code signing.

The in-app updater enforces dual-repository URL allowlists (`HikiTanis/PrismDeck` and legacy `HikiTanis/ai-conversation-manager`), official GitHub HTTPS redirect allowlists, exact byte-length and SHA-256 verification, zip-slip and Windows reserved-name checks, and atomic same-volume replacement with rollback on portable builds.
