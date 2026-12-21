# In-App Updates (PrismDeck / AI Conversation Manager)

[简体中文](UPDATES.md) · **English**

By default, PrismDeck checks GitHub Releases on `HikiTanis/PrismDeck` in the background on startup for the latest **stable** release. When no update is available, Air-Gap Offline Mode is enabled, or the network is unavailable, it stays silent and never interrupts your work. You can check manually at any time, disable automatic startup checks inside the Updates dialog, or turn on **Air-Gap Offline Mode** in Search & Privacy to disable all network activity.

When a newer stable release is found, PrismDeck displays its version and release notes and downloads only after you confirm **Update and Restart**. Updates cannot install while a backup, import, delete, or recovery is running, and new write operations are blocked while an update is being staged.

## Upgrading from 2.x, a 3.0 beta or 3.0.0

- On `v2.1.0` through `v2.2.1`, `v3.0.0-beta.x`, `v3.0.0`, `v3.0.1`, and `v3.0.2`, select **Check for updates** to find `v3.0.3`. Confirm to download and restart. Semantic version ordering places `3.0.3` above `3.0.0-beta.3`.
- The updater accepts only published stable releases with three numeric version components. You can download pre-release builds separately from GitHub Releases.
- Older updaters check the repository path and the filename. The following conventions keep these checks compatible with `v3.0.3`.
  - The desktop executable is `conversation-manager-desktop.exe`. Windows assets use `AI-Conversation-Manager-<version>-Windows-x64-Setup.exe` or `-Portable.zip`.
  - Download URLs in `update.json` use the original repository path, `HikiTanis/ai-conversation-manager`. GitHub redirects those URLs to `HikiTanis/PrismDeck`.
  - From `v3.0.0-beta.3` onward, the updater queries `HikiTanis/PrismDeck` first and accepts both repository paths. If your older client cannot retrieve the manifest or reports invalid package metadata, download the matching package manually. [Stable v3.0.3](https://github.com/HikiTanis/PrismDeck/releases/tag/v3.0.3)

## Installer Builds

When the updater finds `uninstall.exe` beside the app binary, it downloads the matching Windows x64 installer. After verifying the SHA-256 digest and exact byte size, a standalone helper waits for the main process to exit and passes the install location and restart request to NSIS using `/S /UPDATE /R /D=<current-dir>`. If installation fails, the error details include the cached installer path for retry.

> Manual installation defaults to a `PrismDeck` folder. Windows may retain shortcuts for both `AI Conversation Manager` and `PrismDeck`. Check the version after updating. If an old shortcut still opens 2.x, use the PrismDeck Start menu entry or run the installer manually. Avoid writing to the same AI data directory from both versions at once.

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
