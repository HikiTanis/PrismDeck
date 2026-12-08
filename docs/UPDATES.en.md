# In-App Updates (PrismDeck / AI Conversation Manager)

[简体中文](UPDATES.md) · **English**

By default, PrismDeck checks GitHub Releases on `HikiTanis/PrismDeck` in the background on startup for the latest **stable** release. When no update is available, Air-Gap Offline Mode is enabled, or the network is unavailable, it stays silent and never interrupts your work. You can check manually at any time, disable automatic startup checks inside the Updates dialog, or turn on **Air-Gap Offline Mode** in Search & Privacy to disable all network activity.

When a newer stable release is found, PrismDeck displays its version and release notes and downloads only after you confirm **Update and Restart**. Updates cannot install while a backup, import, delete, or recovery is running, and new write operations are blocked while an update is being staged.

## Stable vs Pre-release Channel Rules

- **Stable-user protection**: Stable releases (`v2.1.0`–`v2.2.1` and future `v3.0.0+`) accept only stable tags (non-draft, non-prerelease, plain three-part numeric semver). Publishing beta pre-releases (such as `v3.0.0-beta.3`) **never** prompts or disrupts stable users.
- **Beta-to-stable upgrade path**: Pre-release builds (`v3.0.0-beta.3`) compare semver cleanly against remote stable versions (`3.0.0-beta.3 > 2.2.1` and `3.0.0 > 3.0.0-beta.3`). While `v2.2.1` remains the latest stable release, beta builds report "Up to date"; once `v3.0.0` stable ships, beta builds detect and upgrade directly to `v3.0.0`.
- **Repository rename & legacy upgrade compatibility**: The repository is now `HikiTanis/PrismDeck` (GitHub automatically redirects `HikiTanis/ai-conversation-manager`). To keep `v2.1.0`–`v2.2.1` installations smoothly upgradable to future `v3.0.0` stable releases:
  - the desktop executable (`conversation-manager-desktop.exe`) and release asset naming (`AI-Conversation-Manager-<version>-Windows-x64-Setup.exe` / `-Portable.zip`) remain unchanged;
  - `update.json` download URLs stay compatible with the legacy repository path (which GitHub redirects over HTTPS to `HikiTanis/PrismDeck`);
  - the `v3.0.0-beta.3+` updater queries `HikiTanis/PrismDeck` first while allowlisting both `HikiTanis/PrismDeck` and `HikiTanis/ai-conversation-manager` for release tags and asset URLs.

## Installer Builds

Detects `uninstall.exe` beside the app binary and downloads the matching Windows x64 installer. After verifying SHA-256 and exact file size, a standalone updater helper waits for the main process to exit, launches the NSIS installer with `/S /UPDATE /R /D=<current-dir>` to preserve the install path, and restarts PrismDeck. If installation fails, the cached installer path and error details are preserved for retry.

> Note: Running the `v3.0.0-beta.3` (`PrismDeck`) installer manually alongside an existing `v2.2.1` (`AI Conversation Manager`) installation installs into an independent `PrismDeck` directory so both can coexist for testing. Never write to the same AI data directory with both versions simultaneously.

## Portable Builds

Downloads the full Portable ZIP and validates every archive entry path, required runtime/adapter manifest, and expanded byte budget (rejecting zip-slip and Windows reserved names). After the main process exits, the helper stages files on the same volume and atomically replaces only app-owned items (`conversation-manager-desktop.exe`, `engine/`, `Start.cmd`, `README.txt`, `LICENSE.txt`). Adjacent user files and AI client data folders are never touched.

Previous binaries are kept in `.update-backup-<pid>` inside the app folder. If replacement fails, the helper rolls back each entry and relaunches the previous version (or reports the exact backup directory if locked files block rollback). You may delete the old backup folder once the new version runs smoothly.

## Source & Integrity Verification

- Reads only **stable** releases from `HikiTanis/PrismDeck` (and allowlisted legacy `HikiTanis/ai-conversation-manager`), rejecting drafts, pre-releases, and downgrades.
- Asset URLs must match the allowlisted repository and version asset path; HTTPS redirects are restricted to official GitHub release hosts (`github.com`, `api.github.com`, `release-assets.githubusercontent.com`, `objects.githubusercontent.com`).
- Prefers the attached `update.json` manifest, falling back to the GitHub Releases API and then the public release page + `SHA256SUMS.txt`.
- Verifies exact byte length and SHA-256 checksum (relies on GitHub/HTTPS transport trust and does not substitute for Authenticode code signing).
- Existing files remain untouched until download, verification, and helper staging all succeed. Updater logs are written to `%LOCALAPPDATA%\io.github.hikitanis.aiconversationmanager\updates\`.

`v2.0.3` and earlier do not include the updater and must be upgraded manually; in-app updates were introduced in `v2.1.0`.

## Automated Verification

- `npm test` (`desktop/src/Updates.test.tsx`): startup checks, deferred prompts, user confirmation, opt-out toggle, retry flow, and operation mutual exclusion.
- `cargo test --manifest-path desktop/src-tauri/Cargo.toml --locked` (`updater.rs` tests): stable vs prerelease semver comparison, dual-repo allowlist, digest/size validation, path-traversal blocking, tamper detection, and portable rollback. Live GitHub integration tests are `#[ignore]` by default (`live_release_metadata_is_compatible -- --ignored`).
- `desktop/tests/updater-smoke.ps1`: isolated synthetic test exercising parent-exit wait, portable atomic swap/restart, and installer argument handoff.
