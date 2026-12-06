# Reasonix 0.3.0 → 0.10.0 Bootstrap Upgrade Drill — Second Round

- Drill date: 2026-12-06 (Asia/Shanghai, UTC+8)
- Gate: A, item 4 (real end-to-end bootstrap upgrade, not a "code ready" claim)
- Isolation: all drill work under `C:\drill0100\{home,legacy}`; child processes launched
  with redirected `USERPROFILE` / `HOMEDRIVE` / `HOMEPATH` / `APPDATA` / `LOCALAPPDATA` / `HOME`.
- No push, no PR, no commit. Source edits live only in this worktree.
- Drill bundle provenance: a local **unsigned `unsigned-local-drill`** artifact built only for
  this Gate A verification; it must **not** be published to the GitHub Release.
  Release browse link: <https://github.com/1012905/DeepSeek-Reasonix-rs/releases?q=Reasonix+Studio>

## Inputs

| Artifact | Path | Size / note |
|---|---|---|
| 0.3.0 legacy installer | `%TEMP%\verify-030\ReasonixStudio-windows-amd64-installer.exe` | 49,455,750 B; silent `/S /D=<dir>`; uninstaller `uninstall.exe /S` |
| 0.10.0 drill bundle | `%TEMP%\rt-shared\release\bundle\nsis\Reasonix Studio (Rust)_0.10.0_x64-setup.exe` | 31,295,684 B, unsigned, drill only |
| Bootstrap binary | built from worktree crate `reasonix-studio-bootstrap`; `%TEMP%\rt-shared-c\release\reasonix-studio-bootstrap.exe` | `CARGO_TARGET_DIR=%TEMP%\rt-shared-c`, `CARGO_INCREMENTAL=0` |

Red-line check: real `%USERPROFILE%\.reasonix` file count **34 before, 34 after** the second
round. No real-profile file was deleted or read for session/key content.

## Defect disposition

### D1 — Entry executable-name contract (blocking)

- Fact: the packaged 0.10.0 entry binary is `reasonix-studio.exe` (Tauri shell Cargo package
  name `reasonix-studio`; registry `MainBinaryName` confirms it).
- Chosen fix: **align the bootstrap constant to the actual artifact** (option A), rather than
  renaming the Tauri product/binary.
- Rationale: the display name, Start Menu entry, and Add/Remove Programs name are carried by
  `tauri.conf.json` `productName` and are decoupled from the on-disk binary filename. Renaming
  the Cargo package/binary would touch the host, launch references, and risks degrading the
  display name. The bootstrap is a one-shot migration shim; changing one constant is the
  smallest possible surface.
- Change: `apps/reasonix-studio-bootstrap/src/target.rs:25`
  `TARGET_APP_EXE_NAME = "reasonix-studio.exe"`.
- Display-name alignment: `desktop-tauri/src-tauri/tauri.conf.json` `productName` set to
  `"Reasonix Studio (Rust)"` to match the bootstrap `TARGET_PRODUCT_NAME` / registry display
  name; the binary name itself is unchanged.
- Verified on disk: installed entry `reasonix-studio.exe` 14,588,928 B; registry
  `MainBinaryName = reasonix-studio.exe`.

### D3 — Legacy data layout (three candidate roots)

- Fact: 0.3.0 actually writes `%LOCALAPPDATA%\reasonix` and `%APPDATA%\reasonix`; `~/.reasonix`
  is retained as a legacy candidate. The old bootstrap assumed a single `~/.reasonix` root.
- Change: `apps/reasonix-studio-bootstrap/src/backup.rs:72` `plan_sources` now backs up every
  existing root among `~/.reasonix`, `%LOCALAPPDATA%\reasonix`, `%APPDATA%\reasonix`. Import walks
  each backup label subdirectory separately and merges the counts:
  `apps/reasonix-studio-bootstrap/src/import.rs:84` `run_import_sources`.
- Verified: the seeded roaming root was backed up and imported into the new data root.

### D2 — Bundle must ship the CLI

- Fact: without `reasonix-rs.exe` inside the package the import chain cannot run.
- Change: `desktop-tauri/tools/build-host.mjs:37-43` builds both the host
  (`reasonix-studio-host.exe`) and the standalone CLI (`reasonix-rs.exe`) and copies them into
  `src-tauri/bin/`; the Tauri resource mapping already copies `bin/` → `bin/` in the bundle.
  The bootstrap `resolve_cli` prefers the install-dir `bin/` CLI and falls back to `PATH`.
- Verified: installed `bin\reasonix-rs.exe` 18,504,704 B and `bin\reasonix-studio-host.exe`
  29,410,304 B are present next to the entry exe.

### D5 — Import count parsing

- Fact: the CLI real report line is
  `Imported N (S skipped, F failed) from <dir>.`; the dry-run line is
  `Dry run: N entries would be imported (S skipped, F failed).` The old key:value parser always
  yielded 0.
- Change: `apps/reasonix-studio-bootstrap/src/import.rs:145` `parse_report` rewritten to accept
  both real CLI line shapes; helpers `parse_cli_line` / `first_usize` / `all_usize` added.
  Two parser unit tests: `parses_the_real_cli_import_report_line`,
  `parses_the_real_cli_dry_run_line`.
- Verified: bootstrap reported `2 imported, 0 skipped, 0 failed`, matching the two records on
  disk.

### D4 — 0-byte lock files in the real profile (retrospective)

- First-round observation: two 0-byte locks appeared under
  real `~/.reasonix/locks/config-edits-a27e2bb0209f0d07/` at 08:09:30 and 08:09:36.
- Source review of the Go sibling: the config path layer delegates to `os.UserHomeDir()`,
  `os.UserConfigDir()`, `os.UserCacheDir()`. On Windows these read the `USERPROFILE`, `APPDATA`,
  `LOCALAPPDATA` environment variables; no `SHGetKnownFolderPath` / known-folder API call was
  found in that layer.
- Second-round check: with all six profile environment variables redirected, the real profile
  stayed at 34 files and **no new lock was written at 09:00**.
- Conclusion: there is **no evidence** that the legacy host bypassed `USERPROFILE` through a
  known-folder API. The first-round locks are attributed to incomplete environment isolation
  (or a second-stage relaunch that reset the environment) in that round. This is a drill-
  environment limitation only; it is not a product release blocker. Real-profile files were not
  deleted.

### D6 — Install directory and NSIS `/D=` (newly diagnosed this round)

- Facts from the generated `installer.nsi`:
  - Tauri 2.13 `currentUser` default `$INSTDIR = $LOCALAPPDATA\<productName>` (no `Programs`
    segment).
  - `RestorePreviousInstallLocation` reads the previous dir from
    `HKCU\Software\<publisher>\<product>` default value; a stale prior-install key redirects a
    reinstall back to the old directory.
  - NSIS `/D=` is an unquoted exception; `std::process::Command` quotes any spaced argument, so
    the quoted `/D=` reached the stub quoted and was ignored.
- Changes:
  - `apps/reasonix-studio-bootstrap/src/install.rs:29-34` `target_install_dir` now resolves to
    `local_appdata.join(TARGET_INSTALL_DIR_NAME)` (the `Programs` segment was dropped) to match
    the Tauri 2.13 currentUser default; the NSIS child is invoked with `/S` only.
  - Drill-residue registry keys from manual `/D=` tests
    (`esengine\Reasonix Studio (Rust)`, `github\Reasonix Studio (Rust)`, and the leftover
    Uninstall row) were removed. The real upstream `Reasonix Studio 2.59.0` registry row was
    left untouched.
- Residual: the original task expectation was `%LOCALAPPDATA%\Programs\Reasonix Studio (Rust)`.
  This Tauri version actually installs to `%LOCALAPPDATA%\Reasonix Studio (Rust)`. Whether the
  packaging should force a `Programs` subdirectory is a release-packaging decision that was not
  made in this drill.

## Main flow — second-run verification

| # | Check | Result | Evidence |
|---|---|---|---|
| 1 | Legacy 0.3.0 uninstalled | **PASS** | `C:\drill0100\legacy` absent; HKCU legacy `Reasonix Studio 0.3.0` row gone |
| 2 | New 0.10.0 installed | **PASS** | `C:\drill0100\home\AppData\Local\Reasonix Studio (Rust)`; entry `reasonix-studio.exe` 14,588,928 B; `bin\reasonix-rs.exe` 18,504,704 B; `bin\reasonix-studio-host.exe` 29,410,304 B |
| 3 | Data imported to new data root | **PASS** | `.reasonix-rs\config.json` 69 B; `.reasonix-rs\sessions\drill-migrated-001\rec-1.jsonl` 145 B |
| 4 | Backup cleaned per rule | **PASS** | no `backup-*` dir under `.reasonix-rs`; `upgrade.log` `backup_deleted=true` |
| 5 | `upgrade.log` fields complete, no session body | **PASS** | timestamp, `old_versions`, `new_version`, `imported=2`, `backup_path`, `freed_bytes=381`; zero matches for session text/`session_id`/record file name |
| 6 | 0.10.0 launches; imported session visible | **PARTIAL** | Probe-spawned `reasonix-studio.exe` (pid 85416) and host (pid 74240) were alive at check. The window did not surface in the screen capture; the imported session was verified on disk only and was **not visually confirmed** in the 0.10.0 session list |

Bootstrap final exit code: **0**. Bootstrap stdout:

```
Reasonix Studio bootstrap finished.
Detected:
  - Reasonix Studio 2.59.0 2.59.0
  - Reasonix Studio 0.3.0
Backup: C:\drill0100\home\.reasonix-rs\backup-20261206-010033
Removed legacy:
  - Reasonix Studio
Import: 2 imported, 0 skipped, 0 failed
Target health: launched
Backup deleted; reclaimed 381 bytes.
```

## Failure branches (first-round logs retained; not re-run this round)

| Branch | Behavior observed | Evidence |
|---|---|---|
| Missing uninstaller | Typed missing failure, bootstrap stopped; legacy files untouched | `branch-missing-uninstaller.log` |
| User cancel | This build has no interactive confirmation path; silent mode cannot reproduce a reject. Only the undefined-flag exit shape was recorded; the cancel path was **not genuinely exercised** | `branch-user-cancel.log` |
| Disk full | ACL-denied write directory simulated; typed failure, legacy install not damaged | `branch-disk-full.log` |

## Automated tests

`cargo test -p reasonix-studio-bootstrap`: **34 unit tests + 3 CLI tests**, all `ok`, exit 0.

## Unresolved / not verified

1. The target UI window did not surface in the screen capture; the imported session is confirmed
   on disk only, not in the 0.10.0 session list.
2. Gate count semantics: the gate compares CLI imported+skipped **entries** against the backup
   manifest **total file count**. Cache / non-recognized files in a legacy local root would
   inflate the file count and can trigger a `CountMismatch`. The drill source was cleaned to
   importable records only; a real legacy tree carrying local cache needs a re-check.
3. Only the uninstall and import child processes are pinned to `REASONIX_RS_HOME`; the
   probe-launched target inherits the bootstrap environment. Whether the launched UI reads the
   imported data root was not verified.
4. Install directory `Programs` vs `Local\<name>` packaging decision is pending (see D6).
5. The user-cancel branch was not genuinely exercised (see above).

## Evidence files

- `second-run.log` — step timeline, bootstrap stdout/exit, on-disk verification block
- `second-run.bootstrap.stdout.txt`, `second-run.bootstrap.exit.txt` — split bootstrap capture
- `0.10.0-after-upgrade.png` — screen capture at check time (desktop wallpaper; target window did
  not surface)
- `main-flow.log`, `branch-missing-uninstaller.log`, `branch-user-cancel.log`,
  `branch-disk-full.log` — first-round raw captures retained
- `README.md` — provenance note
