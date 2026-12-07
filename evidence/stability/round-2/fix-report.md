---
owner: @esengine
backup: "@SivanCola"
status: active
reviewed: 2026-12-08
---

# Round-2 stability fixes — red/green evidence

- Base: `studio` @ `c7849af3c`.
- Branch: `fix/round1-stability-audit`.
- Environment: Windows, cargo 1.99.1, `CARGO_TARGET_DIR=%TEMP%\rt-fix`.

Round-1 red reports (original repro and raw output):

- `evidence/stability/round-1/B-lifecycle.md`
- `evidence/stability/round-1/C-install-ui.md`
- `evidence/stability/round-1/A-security-protocol.md`

## Gate summary

- `cargo fmt --all --check`: clean (exit 0).
- `cargo clippy --workspace --all-targets -- -D warnings`: clean (exit 0).
- `cargo test -p reasonix-serve --lib`: 313 passed, 0 failed (x3).
- `cargo test -p reasonix-session`: green.
- `cargo test -p reasonix-studio-bootstrap`: 41 unit + 3 CLI, 0 failed (x3).
- Shell workspace `cargo test`: 131 passed, 0 failed.
- Shell workspace `cargo clippy --all-targets -- -D warnings`: clean (exit 0).
- `cargo check -p reasonix-studio-bootstrap --all-targets --target x86_64-unknown-linux-gnu`: clean (exit 0); the root workspace cannot cross-check on this host (no `x86_64-linux-gnu-gcc`), so every `cfg(windows)`/`cfg(unix)` branch was paired by hand and verified against the Windows host build.
- `cargo run -q -p xtask -- lint`: clean, 1724 baselined findings.
- No `--update` raised a lint or coverage baseline; no assertion was loosened.

## Follow-up to the round-1 commit (PR #331 CI red)

- Linux compile: `registry.rs` exposed a Windows-only import
  `TARGET_PRODUCT_NAME` and const `TARGET_PUBLISHER` on the non-Windows leg;
  both are now under `#[cfg(windows)]`, Windows behavior unchanged.
- CodeQL `deserialization-of-user-controlled-data` on the probe reply: the
  socket bytes were handed to `serde_json::from_slice`. The probe reply is now
  the fixed line protocol described under B-03; socket bytes are parsed by hand
  with a 256 B cap, and only the local lock file (written by this process) is
  read as JSON.

## C-07 (P1) — published bootstrap drifted from tagged source

- Symptom (red-before): the 1.0.0 bootstrap rejects `--yes` and resolves the
  install directory under the old `%LOCALAPPDATA%\Programs\<name>` layout.
- The tagged source already declares `--yes` and uses the leaf directory, so
  the shipped binary was not built from the tagged source.
- Red reference: `round-1/C-install-ui.md` §C-07 and §C-08.
- Root cause: the release lane built the bootstrap from a plain `cargo build`
  with no compiled-in identity. A stale artifact could be copied into `dist/`
  with nothing detecting the drift before signing and upload.
- Fix: `build_info.rs` embeds `CARGO_PKG_VERSION` and `REASONIX_GIT_COMMIT`,
  exposed through `--build-info` as `version=<semver> commit=<sha>`.
- Fix: the release workflow injects `REASONIX_GIT_COMMIT=${{ github.sha }}`.
- Fix: a post-build step runs `--build-info` and fails closed unless version
  matches the release version and commit equals the tagged SHA.
- Green-after: bare source build reports `version=1.0.0 commit=unknown`.
- Green-after: with `REASONIX_GIT_COMMIT=c4bf7db67deadbeef`, it reports
  `version=1.0.0 commit=c4bf7db67deadbeef`, exit 0.
- Tests: `build_info::tests::render_carries_version_and_commit`,
  `build_info::tests::an_uninjected_commit_reads_as_unknown`.
- Residual: the frozen 1.0.0 asset was not touched; the guardrail prevents
  recurrence on the 1.0.1 line.

## B-01 (P2) — rejected second instance stayed resident

- Symptom (red-before): a second launch that found the holder ran the notice
  dialog then called `app.exit(0)`, but the shell stayed alive with 26 threads
  and no child host. Red reference: `round-1/B-lifecycle.md` §T1.1.
- Root cause: the pre-handshake `ExitRequested` guard calls
  `api.prevent_exit()` when `code.is_none() && !handshaken`. The second
  instance never handshakes, so its explicit leave was held back.
- Fix: `boot::Lease` gains an `already_running` flag; the held path sets it
  before `app.exit(0)`.
- Fix: the guard predicate is extracted to
  `boot::should_prevent_exit(handshaken, code, already_running)`.
- Fix: no `std::process::exit` bypass was added; the held path acquired no
  lock and opened no log, so there is no lease to drain.
- Green-after: test
  `boot::tests::a_rejected_second_instance_is_never_held_back_by_the_guard`.
- Shell suite 130 passed x3.

## B-03 (P2) — lock liveness was a TCP connect only

- Symptom (red-before): a stale lock whose port an unrelated program reused was
  mistaken for a live holder, refusing launch. Red reference: §T1.3b.
- Root cause: `live_port` only opened a loopback TCP connection; any listener
  that accepts counts as alive.
- Fix: the holder's show socket speaks a small line protocol. A `probe`
  command elicits `REASONIX-INSTANCE/1 <pid> <port>\n`.
- Fix: `live_port` sends `probe`, reads one reply line capped at 256 B, and
  accepts the holder only when the hand-parsed header/version match and pid
  and port echo the lock.
- Fix: no deserialization routine touches the socket bytes; the lock file
  itself remains local trusted JSON written by this process. This also clears
  the CodeQL `deserialization-of-user-controlled-data` finding on the reply.
- Fix: a non-speaking listener, EOF, timeout, over-long line, wrong header,
  non-numeric token, or mismatched reply is stale.
- Green-after:
  `instance::tests::a_port_held_by_a_non_speaking_listener_is_not_a_live_holder`.
- Green-after:
  `instance::tests::a_probe_reply_with_a_mismatched_pid_is_not_a_live_holder`.
- Green-after:
  `instance::tests::a_reply_in_the_old_json_dialect_is_not_a_live_holder`.
- Existing `a_lock_left_by_a_dead_launch_is_taken_over` still passes.

## B-02 (P2) — stale lock residue after force kill

- Symptom (red-before): 10/10 force-killed launches left `instance.lock`
  behind. Red reference: `round-1/B-lifecycle.md` §T1.3.
- Root cause: stale removal ignored a read-only attribute, and liveness was the
  weak TCP check fixed under B-03.
- Fix: `remove_lock_file` clears the read-only attribute on the Windows path
  before deleting.
- Fix: takeover covers dead pid, closed port, unrelated non-speaking port,
  malformed JSON, zero-byte lock, and read-only lock.
- Green-after: `instance::tests::a_malformed_lock_file_is_taken_over`.
- Green-after: `instance::tests::a_zero_byte_lock_file_is_taken_over`.
- Green-after:
  `instance::tests::a_read_only_stale_lock_file_is_cleared_on_takeover`.
- Instance suite 10 passed x3.

## B-04 (P2) — `/update/install` check-then-spawn race

- Symptom (red-before): two concurrent install requests both passed the
  busy-phase check before either spawned, so both returned 202.
- Root cause: the busy check and spawn were not atomic. The phase stays `Idle`
  until the background task fetches the catalog and reaches `Downloading`.
- Fix: `Inner` gains a `starting` flag held under the same lock that checks the
  phase. `start_install` refuses (409 `update.install_running`) when busy or
  starting. The flag clears once a real phase is entered or the start fails.
- Green-after:
  `updater::updater_tests::a_second_concurrent_install_is_refused_while_the_first_is_starting`.
- The second back-to-back call returns `Running` while the first still holds
  the pre-spawn flag; the slot frees after the background task records its
  result. Serve suite 313 passed x3.

## C-05 (P2) — persisted state key resurrected a deleted directory

- Symptom (red-before): the NSIS persisted
  `HKCU\Software\github\Reasonix Studio (Rust)` InstallDir key survived
  uninstall; a later silent reinstall revived the deleted custom path.
- Red reference: `round-1/C-install-ui.md` §T4.3.
- Fix: after a successful target install, `registry::clear_target_install_state`
  deletes that persisted state key; an absent key is a no-op.
- Fix: detection drops registry rows whose recorded `InstallLocation` no longer
  exists, so stale residue cannot point a migration at a deleted directory.
- Green-after: `registry::tests::non_windows_clear_is_a_noop_ok`.
- Green-after: `detect::tests::a_row_pointing_at_a_deleted_directory_is_dropped`.

## C-01 (P2) — long install path silently dropped packaged files

- Symptom (red-before): a 205-character `/D=` install path dropped a font file
  with no error. Red reference: `round-1/C-install-ui.md` §T1.5.
- Fix: post-install verification reports missing critical sidecars (host, CLI)
  and walks the tree for entries at or over the 259-char Windows path limit.
- Either surfaces as a migration warning naming the file or path. The bootstrap
  still does not claim over-long path support.
- Residual: per-file font manifest comparison belongs to the NSIS template,
  which is not in this repository. A dropped non-sidecar font under an extreme
  path can only be flagged indirectly by the long-path audit.

## A-F1 (P3) — newline API key returned a 500 plaintext

- Symptom (red-before): `POST /provider-setup` with a key containing a newline
  fell through to a 500 plaintext store-write error. Red reference: §F1.
- Fix: `NewlineValue` and `InvalidKey` errors map to a 400
  `request.bad_value` JSON envelope with `params.field=apiKey`, not a 500. The
  rejected key never reaches the store.
- Green-after:
  `provider_setup::tests::a_key_with_a_line_break_is_a_400_bad_value_not_a_store_failure`.

## A-F3 (P3) — old provider API key lingered in `.env`

- Symptom (red-before): switching provider left the previous active provider's
  derived `*_API_KEY` slot in the credential file. Red reference: §F3.
- Fix: on setup apply, the previous active provider's slot is captured before
  the reference changes; after the write it is pruned when no remaining config
  provider entry still declares it.
- Fix: slots another entry still uses are kept; the cleared-tombstone convention
  is preserved.
- Green-after:
  `provider_setup::tests::switching_provider_prunes_the_old_active_providers_orphan_slot`.
- Green-after:
  `provider_setup::tests::a_slot_still_declared_by_a_remaining_entry_is_kept_on_switch`.

## A-F5 (P3) — JSON refusals lacked `nosniff`

- Symptom (red-before): JSON refusal responses did not carry
  `X-Content-Type-Options: nosniff`. Red reference: §F5.
- Fix: `refuse::refuse_response` sets
  `X-Content-Type-Options: nosniff` on every JSON envelope.
- Green-after: `refuse::tests::json_envelope_carries_nosniff`.
