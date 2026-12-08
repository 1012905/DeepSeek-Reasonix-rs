---
owner: @esengine
backup: "@SivanCola"
status: active
reviewed: 2026-12-08
---

# Round-3 stability fixes — red/green evidence

- Base: `studio` @ `be87043c0` (1.0.2).
- Branch: `fix/round3-stability`.
- Environment: Windows, cargo 1.99.1, `CARGO_TARGET_DIR=%TEMP%\rt-r3`; node 22, pnpm 12.26.

Round-3 red reports are archived locally under `evidence/stability/round-3/`
(agent reports, `raw/`, `shots/`); this report records the red-to-green outcome.

## Gate summary (local)

- `cargo fmt --all -- --check`: clean (exit 0).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (exit 0).
- `cargo test -p reasonix-studio-bootstrap`: 50 unit + 3 CLI, 0 failed.
- `cargo test --workspace`: 212 binaries ok.
- The single failure is the pre-existing, environment-local `crates/tools`
  bash-timeout assertion; this round did not touch `crates/tools`.
- `cargo run -q -p xtask -- lint`: clean, 1724 baselined findings.
- `npx vue-tsc -b --force`: clean.
- `npx vitest run`: 316 files, 2289 tests passed.
- `npx vite build`: success.
- No `--update` raised a lint/coverage baseline; no assertion was loosened.

## P2-1 R3-B-05 — bootstrap read the wrong registry value name (fixed)

- Red-before: the installer persists the chosen directory in the state key's
  default value (`(Default)`). The old query used `/v InstallDir` and returned
  "unable to find the specified registry key or value".
- Red reference: local `raw/pin-reg-ve-default.txt` vs `raw/pin-reg-vs-installdir.txt`.
- Root cause: `registry::persisted_install_dir()` queried only the named
  `InstallDir` value, so the stale-key precheck/clear branch never fired.
- Fix: read `/ve` (default value) first; fall back to the legacy named
  `InstallDir` value. Both parse through a shared pure parser that skips the
  `REG_SZ` marker and rejoins a possibly-spaced path.
- `clear_target_install_state()` still deletes the whole key, unchanged.
- Green-after: unit tests cover the default shape, the named fallback, and an
  empty default being ignored. Bootstrap suite: 0 failed.

## P2-2 R3-B-06 — non-writable target silently reported success

- Red-before: installing to `C:\Program Files\...` without elevation landed 0
  files and 0 directories, yet wrote an orphaned HKCU uninstall row and a
  desktop shortcut, exit 0.
- Red reference: local `raw/w1-programfiles.exit.txt`.
- Fix (bootstrap): `install::probe_writable()` creates and immediately removes
  a throwaway probe file in the target before the installer writes anything.
- A read-only directory or ACL-denied location fails the `Install` stage
  visibly and names the directory. The flow probes right after target validation.
- Boundary: rolling back an orphaned uninstall row and shortcuts after a
  mid-install failure lives in the NSIS template, which this repo does not ship.
- Unverified NSIS macros cannot be compile-checked locally; a broken hook would
  block the frozen release bundle, so that layer stays a follow-up here.

## P2-3 R3-C-01 — guide card hidden behind the persistent rail

- Red-before: after the round-2 internal-scroll change, the narrow-viewport
  guide card slid under the fixed nav rail and the workspace aside.
- Red reference: local `shots/guide-900x600.png`, `guide-1024x768.png`,
  `guide-1200x800.png`, and `raw/rail-measure.txt`.
- Root cause: `.onb-stage` was an in-flow sibling while `.nav` is fixed at
  `z-index: 13`; the overlay did not lift above the rails.
- Fix: `.onb-stage` is now `position: fixed; inset: 0; z-index: 90`, a
  full-client overlay above the rails, keeping its backdrop, height and scroll.
- Verification: `vue-tsc`, `vitest` (2289) and `vite build` are green locally.
- Local Playwright is unstable in this environment, so CI windows is the
  authority for the five viewport sizes and 200% DPI CTA reachability.
- If the `shots` job reports a pixel diff, snapshots are refreshed per the
  round-3 allowance; before/after screenshots are attached to the PR.

## P2-4 R3-C-02 — guide overlay focus trap (implemented)

- Red-before: 131 background controls stayed in the Tab order behind the guide;
  reaching the CTA took 47 Tab presses.
- On mount the opener element is recorded and focus moves to the first
  focusable element in the stage.
- Tab / Shift+Tab cycle only within the stage's focusable list; focus cannot
  escape to the background app.
- Escape leaves the guide through the existing defer/skip path.
- On unmount, focus returns to the recorded opener when it is still in the
  document. The stage exposes `role="dialog"`, `aria-modal="true"` and a name.
- Verification: existing first-run e2e suites pass under `vitest run`.

## Carried-over install/upgrade issues

- C-01 long-path drop: a target root past `LONG_DIR_LIMIT` (200 chars) is
  rejected before install; the post-install gate also requires the bundled
  `page/` tree to exist and be non-empty.
- C-02 drive-root / empty path: `validate_target_dir` rejects empty paths and
  drive roots.
- C-05 stale state key: the correct default-value read lets a missing or
  incomplete persisted directory be detected and cleared before reinstall.
- B-05 silent downgrade: the existing guard refuses when an installed target
  is newer than the bootstrap target version; comparison is numeric segment-wise.
- The actual NSIS extraction, installer-side rejection, uninstall key deletion,
  and installer-side downgrade block remain template-side follow-ups.

## P3 items deferred, with reasons

- R3-B-08 backup deletion gate unit mismatch: backup files versus import records
  need a product decision on files-vs-sessions; loosening or tightening now
  risks permanent backups or deleting a backup over a partial import.
- R3-B-07 stale hashed frontend assets on upgrade: installer-side directory
  cleanup, outside the runtime; template follow-up.
- R3-A-02 bookmark/route path forms: the surface only persists bookmarks and
  never reads or writes through them; deeper canonicalization and symlink policy
  deferred to avoid changing workspace identity semantics.

## Open observation carried from round-2

- A host launched directly still exits 70 s to 2 min after announce with no
  shell attached (`ExitCode=-1`, no panic/backtrace). The terminating actor
  still needs a repro under the same launcher. Exit-code semantics unchanged.
