---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-30
---

# ADR 0009 — The credential backends are bounded subprocesses, and no keyring crate is admitted

- Status: accepted
- Date: 2026-12-30
- Supersedes: nothing. It closes the one dependency question ADR 0001 leaves open
  for `reasonix-platform`'s credential seam, and it is the first record in this
  tree that refuses a dependency the scan would have accepted.

## Context

`reasonix-config` migrates a legacy install's provider keys out of the platform
credential store and writes a per-key marker only when a probe proves the key is
absent. An error, a timeout, or an unknown answer leaves the key unmarked so the
next launch retries (`Core/crates/config/src/legacy_keyring.rs`, and the Go
helper `credentials_keyring_helper.go` it ports).

The probe itself is a seam owned by `reasonix-platform`, and until this lane only
the Windows Credential Manager arm existed: macOS and Linux answered `Unavailable`
unconditionally, so neither could ever mark a key absent, and a migrated secret
kept being re-probed on every launch.

Two production callers sit behind that seam and both speak the four-state
outcome: `Core/crates/assembly/src/legacy_rescue.rs` and
`Core/crates/cli/src/migration.rs`. Neither may learn what a keychain is, so
whatever this record decides has to arrive as `Found`/`Absent`/`Unavailable`.

The reference answers per OS and the answers are not one shape:

- **macOS** runs a child process. `internal/contract/config/credentials_keyring_default.go:25`
  calls `keyring.Get` from `zalando/go-keyring v0.2.8`, whose darwin backend is
  `/usr/bin/security` (`keyring_darwin.go:29`) driven through
  `exec.Command(execPathKeychain, "-i")` with the payload written to the child's
  stdin pipe and the script line capped at 4096 bytes (`keyring_darwin.go:74-95`).
- **Linux** speaks D-Bus in-process. `credentials_keyring_unix.go` dials
  `org.freedesktop.secrets` with `godbus/dbus/v5`, reads the login collection,
  and bounds every call by the shared migration context.
- **Neither platform is ever written.** Across the whole non-test Go tree the
  only keyring call is `Get`; there is no `Set`. So the read path has an oracle
  and the write path does not.

## Decision

### No keyring crate, and the reason is not the scan

The candidate family for a Secret Service client is `secret-service`, whose
manifest takes `zbus ^6` as a normal dependency, and `keyring`, whose Linux
backend is built on the same D-Bus layer. Measured against the RustSec set
cached on this host (`crates/zbus`, `crates/zvariant`, `crates/zbus_names`,
`crates/zvariant_derive`, `crates/zbus_polkit`):

| advisory | package | date | class | patched |
| --- | --- | --- | --- | --- |
| RUSTSEC-2026-0724 | zbus | 2026-12-26 | denial-of-service | `^5.19.1`, `>= 6.9.0` |
| RUSTSEC-0000-0000 | zbus | 2026-12-29 | denial-of-service | `^5.19.2`, `>= 6.10.0` |
| RUSTSEC-2026-0370 | zvariant | 2026-10-16 | unmaintained | none |
| RUSTSEC-2026-0371 | zbus_names | 2026-10-16 | unmaintained | none |
| RUSTSEC-2026-0372 | zvariant_derive | 2026-10-16 | unmaintained | none |
| RUSTSEC-2026-0278 | zbus_polkit | 2026-08-31 | privilege-escalation | `>= 5.1.0` |

The two zbus advisories are three days old at this writing and both have published
fixes — `zbus` 6.9.0 and 6.10.0 are on the index and not yanked — and the three
`unmaintained` rows are `informational`, which `cargo-deny` warns on rather than
fails: `deny.toml`'s `[advisories]` arm sets `yanked = "deny"` and no
`unmaintained` severity, so its default stands.

**So the honest reading is that a fresh resolve could be made advisory-clean, and
this lane refuses the family anyway.** A record that claimed the scan forced the
decision would be a claim about a green being earned by an absence, which is the
failure AGENTS.md §Change discipline forbids.

What the refusal rests on is the shape of the thing. A D-Bus client in this crate
would run inside the process that holds the user's provider keys, would own a
session-bus connection and its message codec as attack surface, and would add a
graph whose maintainers merged three of its crates into one.

The same read — one lookup of one string, bounded by a deadline the caller already
sets — is available from the tool the platform installs for its own keychain, with
no codec and no bus connection in this process.

The dependency position this lane leaves behind is measurable:

- `Cargo.lock` names none of `zbus`, `secret-service`, `keyring`, `dbus`, `ashpd`.
- `cargo deny check` at this head reports
  `advisories ok, bans ok, licenses ok, sources ok`.
- `deny.toml` is untouched: no `[licenses]` entry, no `[advisories]` ignore, no
  `[bans]` skip. The lane that adds a dependency for this seam is a new record
  beside this one, not an edit to it.

### The backend is a subprocess, per platform

| OS | what runs | where |
| --- | --- | --- |
| Windows | `advapi32` `CredReadW`/`CredWriteW`, in-process | `keyring.rs`'s `mod windows`, moved verbatim |
| macOS | `/usr/bin/security` | `keyring/macos.rs` |
| Linux | `secret-tool` (libsecret-tools) | `keyring/linux.rs` |
| anything else | nothing compiled in → `Unavailable` | `keyring.rs`'s unported arm |

Every backend is written against one injected seam so the decision table is
decidable on a host that cannot run the tool — the same reason `wsl::list` takes
a runner:

```text
trait CredentialRunner { fn run(&self, call: &Invocation) -> Option<ToolReply>; }
```

with `Invocation { program, argv, env, stdin }` and
`ToolReply { code, stdout, stderr, stopped }`. Neither type derives `Debug`,
because `argv`/`stdin` carry a secret on a write and `stdout` carries one on a
read; a `{:?}` in a log line is the leak this prevents.

The child is the bounded one this crate already uses for `git`:
`crate::git::spawn`, which calls `env_clear()`, re-adds only the names it is
given, writes the payload to stdin, kills the whole process tree at the deadline,
and reports `stopped` rather than inventing an exit code. The credential child is
therefore not a second spawn implementation to audit.

`tool_env` is an allow-list, not a deny-list: `DBUS_SESSION_BUS_ADDRESS`,
`DISPLAY`, `HOME`, `XDG_RUNTIME_DIR`, plus a pinned `LC_ALL=C`. A deny-list would
let the next provider-variable name walk into a child of the process that holds
every key.

### The secret travels on stdin, never in argv

This is the divergence that would otherwise be invisible. `ps` shows argv to
every user on the box; a pipe does not. So:

- macOS writes `security -i` with the whole `add-generic-password` line on stdin.
  argv for the write is `-i` alone. The account and service operands are still
  shell-quoted, because they land inside a line a shell parser reads, and the
  line is refused past 4096 bytes.
- Linux hands `secret-tool store` the secret on stdin, which is also the only way
  the tool accepts it.
- Windows has no child, so there is no argv to leak into.

The stored form is the oracle's: `go-keyring-base64:` followed by standard
alphabet base64 (`base64.StdEncoding`), and the read path accepts the older
`go-keyring-encoded:` hex form too, because entries written by a Go-era Reasonix
are in the store a user is migrating from. A prefixed value that will not decode
is `Unavailable`, not `Absent` — a corrupt secret and a missing secret get
opposite treatments from the migration, and the second one writes a marker.

### Linux is narrower than the oracle, and that is the accepted cost

The reference dials the bus itself, so a GNOME box with no `secret-tool` binary
still migrates. This port needs `libsecret-tools` installed. The accepted shape
is that the missing tool is `Unavailable`: no marker is written, the key stays
unprobed-but-pending, and every later launch retries. What the port must never do
is read "I could not ask" as "it is not there", because that answer is the one
that deletes a user's chance of importing their key.

The tool is also narrower in what it can see: `secret-tool` matches on attribute
pairs the same way the oracle does (`service`, `username`), but it exposes no
collection choice, so an entry stored in a non-default collection is invisible
here and was reachable there. That is reported as `Absent` only when the tool
answered cleanly — an exit status it gives without a word on stderr — and the
divergence is why the round-trip test on Linux skips rather than fails when the
bus declines.

### An absence verdict needs a positive signal, everywhere

`security(1)` has no exit code for "no such item": it writes the prose
`could not be found`. That is the one text match in this seam, it lives at the
boundary that produces the diagnostic, and it leaves as `KeyringState::Absent`;
nothing downstream re-derives it, which is what AGENTS.md §Standing rules requires
of a classification. `secret-tool` gives a code (1) but shares it with service
errors, so the port separates those by whether the tool complained, and a
complaint is `Unavailable`.

## Alternatives rejected

### A `zbus`-backed in-tree D-Bus client

Closest to the reference on Linux, and the only alternative that keeps a
libsecret-less box migratable. Rejected on the graph argument above: it puts a
message codec in the credential process and it makes this crate's dependency set
the maintenance surface of a family that merged three crates in one release
window. If a future measurement shows a real population of users whose keyring
predates `secret-tool`, the fix is a documented fallback path, not a quiet
feature flag.

### `keyring`, or another ready-made credential crate

It moves the decision about encoding, collection, and absence classification out
of this tree, and the encoding is the point: a Go-era entry may carry either
prefix or none, and a generic decoder has to be told which. It also arrives with
the same D-Bus graph on Linux.

### Linking `Security.framework` instead of running `security(1)`

`Core/crates/platform/src/lib.rs:8` is `#![deny(unsafe_code)]`, and a framework
binding means `extern "C"` declarations plus `CFStringRef` ownership: it would add
its own `#[allow(unsafe_code)]` sites to the ten modules carrying the 48 the crate
has today.

That is not a cost this seam needs. The tool the OS ships gives the same answer,
the reference runs that tool, and a child here is bounded by the spawn this crate
already uses for `git` — a framework call inside the credential process is bounded
by nothing this port controls.

### Keeping macOS and Linux `Unavailable`

That was the state at the base of this lane, and it is not neutral: an
unavailable probe means a user on those platforms never finishes the legacy
migration and pays the probe cost on every launch.

## Consequences

- `reasonix-platform` now starts credential children on macOS and Linux, so the
  crate's declared surface ("OS-facing primitives") is read as covering the
  platform's own credential tools. `cargo xtask deps --check` sees no new edge:
  the module reaches `reasonix-core` for the scrubbed env snapshot and nothing
  else outside the crate.
- The whole seam is compiled and tested on every host, not only on its own OS:
  `keyring/macos.rs` and `keyring/linux.rs` are `pub mod` unconditionally so
  their argv, encoding, and verdict tables are decided on Windows, where the CI
  leg that would otherwise be their only runner cannot reach them.
- `PROBE_BUDGET` is 900 ms while `reasonix-config` gives the batch one second and
  checks it before each key, so one stuck tool can overrun the batch by at most
  900 ms and never by an unbounded amount. A stopped child is `Unavailable` by
  construction: `git::spawn` reports the deadline it hit rather than a code.
- Linux has no runner on this host — a cross-target build dies in `ring` — so the
  ubuntu CI leg is the only place the real `secret-tool` round trip executes, and
  it is written to skip when the bus declines. Every Linux verdict in this record
  is proven through the fake runner; none of it is proven against a keyring here.
- `docs/parity/LEDGER.md` PATHS-012 moves from `deferred` to `done` with this
  code, and CONFIG-020 does not: its row also names the process-env credential
  pin (Go `pinCredentialAssignments`), which no amount of keyring work supplies.
- That pin has two halves and only one is portable here. `recordCredentialSource`
  is provenance, and `Core/crates/config/src/credential_source.rs` carries it.
  `os.Setenv` is a process-wide mutation this tree declines: edition 2024 makes
  the write `unsafe` and `Core/crates/config/src/lib.rs:20` forbids `unsafe`.
- The pin is parent-side and it feeds the read path: `pinCredentialAssignments`
  (`internal/contract/config/credentials.go:456`) writes the raw key into this
  process, and `ResolveCredentialForRoot` reads it back with `os.Getenv` at
  `:534`, so a session built right after a write resolves it without a restart.
  No child gets it from there: every child goes through
  `internal/base/secrets/redact.go:140` `ProcessEnv`.
- The strip is by name, not by origin: `filterRegisteredCredentialEnv`
  (`internal/base/secrets/redact.go:124`) drops any child-env entry whose name is
  registered, whoever wrote it, and it runs whether or not the user opted into
  `filter_subprocess_env`.
- An empty registry is therefore not a neutral state. With
  `Core/crates/core/src/secrets/subprocenv.rs:70` `register_credential_env_keys`
  unwritten in production, a person who exports `DEEPSEEK_API_KEY`, or any slot
  `Core/crates/config/src/apikey_env.rs` derives, hands that value to every bash,
  MCP-stdio, sidecar, git, probe and terminal child; the reference hands it to none.
- The predicate is ported and its input is not.
  `Core/crates/core/src/secrets/subprocenv.rs:137` `process_env_from` mirrors both
  Go halves, and the only Rust reader of a name set is the private migration
  helper `Core/crates/config/src/legacy_keyring.rs:360` `credential_env_names`.
  Boot-time registration and a public name set are a tracked follow-up slice, not
  an open design question, and no keyring change closes it.
- A `cargo deny check` red in a later lane is the signal to re-open this record.
  The scan is green here and the ADR's argument is deliberately not "the gate
  would have failed"; it is "we will not put a bus client in the credential
  process", which stays true whether or not the next zbus advisory is fixed.
