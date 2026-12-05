# Install, upgrade and automatic updates

`Reasonix Studio (Rust)` releases come from **this repository's Releases**:

<https://github.com/1012905/DeepSeek-Reasonix-rs/releases>

There is no separate update server, app-store listing, npm channel or third-party mirror. **0.9.0 is withdrawn** and its binaries are delisted; **0.3.0 is legacy (rollback only)**; **0.10.0 is current**.

## Which build should I install?

- **0.10.0 — Current**: the main installer button; moving from 0.3.0 is a one-time manual upgrade.
- **0.3.0 — Legacy, rollback only**: old-user rollback entry; do not use it for a new install.
- **0.9.0 — Withdrawn**: binaries delisted; do not install.

**0.10.0 is current.** The 0.3.0 updater will not be offered 0.10.0; moving from 0.3.0 to 0.10.0 is a one-time manual upgrade. After 0.10.0, later releases update in-app.

## Upgrade from 0.3.0 to 0.10.0 (one time)

If you are on 0.3.0, double-click the 0.10.0 installer. It will:

1. Back up the old `~/.reasonix` data directory automatically before installing.
2. Install `Reasonix Studio 0.10.0 (Rust)` to `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`, then uninstall 0.3.0.
3. Import sessions and configuration into `~/.reasonix-rs` on first launch.

This is a one-time manual upgrade, not an automatic update. After it finishes, 0.10.0 coexists with upstream `Reasonix Studio`; the data directories stay separate.

If the automatic path fails, use the folded “Manual steps (rarely needed)” section in the download panel: back up `~/.reasonix`, uninstall 0.3.0, install 0.10.0, then choose Import on first launch. Full detail is in [Migration](./MIGRATE.md).

## Automatic updates after 0.10.0

Starting with 0.10.0, in-app updates are **enabled by default**: no switch to turn on, and no update source to configure.

The updater reads only the `latest.json` catalog published with this repository's Releases:

<https://github.com/1012905/DeepSeek-Reasonix-rs/releases/latest/download/latest.json>

The catalog lists one installer per platform and architecture; the updater picks the entry matching the running platform and architecture. The `versions.json` index used by the retired Go client is no longer published; no other update catalog is released besides `latest.json`.

Update flow:

1. Reads the `latest.json` metadata above.
2. Downloads the installer selected for the running platform and architecture.
3. Checks the bytes against that release's `SHA256SUMS` and its detached **minisign** signature.
4. Starts the installer only after both checks pass.
5. Reports the result; a failure leaves the running version in place.

The updater never installs from an unknown host and never continues silently after a signature mismatch.

## Verification rules

- **SHA-256 mismatch**: discard the download; install nothing.
- **Invalid or missing minisign signature**: refuse the install; the current version keeps running.
- **Signature and hash both match**: only then may the installer start.

Do not disable verification, and do not install a package copied from a mirror or a chat attachment. A release page without a signature or checksums is incomplete; report it.

## Failure and rollback

Updates stage and verify before applying. A metadata read failure, interrupted download, signature or hash mismatch, full staging disk, or installer error does not replace the running installation.

There is no “downgrade” button in the app. To roll back to 0.3.0:

1. Quit the app.
2. Back up the current data directory: `~/.reasonix-rs` for 0.10.0; 0.3.0 / 0.9.0 use the old home described in [Migration](./MIGRATE.md).
3. Download the Legacy installer from [`studio-v0.3.0`](https://github.com/1012905/DeepSeek-Reasonix-rs/releases/tag/studio-v0.3.0); verify its `.minisig` and `SHA256SUMS`.
4. Before installing 0.3.0, rename or clear the old home or it will fail to open; the exact steps are in [Migration](./MIGRATE.md).

0.9.0 assets are delisted and cannot be a rollback target.

## Platform limits

- **Windows x64**: ships the 0.10.0 installer and 0.3.0 Legacy; 0.9.0 is delisted. 0.10.0 installs to `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`; in-app updates after that.
- **macOS Apple Silicon**: ships the 0.10.0 installer and 0.3.0 Legacy; 0.9.0 is delisted. First 0.10.0 install is manual; in-app updates after that. No Intel build.
- **Linux x64**: ships the 0.10.0 installer and 0.3.0 Legacy; 0.9.0 is delisted. First 0.10.0 install is manual; in-app updates after that. No arm64 package.

This page does not promise app-store updates, silent background installs, or an installer for a platform that has no asset in a release.

## Where to ask

If an install, upgrade or rollback is stuck, ask in the **DeepSeek-Reasonix-rs community group (QQ, 1127438296)**. It is community-run, not an upstream official group. Reproducible bugs still belong in GitHub Issues.
