---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-22
---

# ADR 0007 — The SFTP client dependency is admitted for `reasonix-remote`

- Status: accepted
- Date: 2026-12-22
- Supersedes: nothing. It admits the arm ADR 0006 left open, and it records
  the exec arm as one of two arms rather than as the remote file layer.

## Context

At admission, `Core/crates/remote/src/volume.rs` exposed the protocol-free
contract with only the exec arm implemented. HOST-073 in
`docs/parity/LEDGER.md` names the remaining remote-family work. This arm
implements SFTP without claiming the still-unmounted production caller.

The reference reaches a machine's files through
`internal/platform/remote/sftpfs`, which speaks SFTP rather than driving an
`sftp` binary. Its imports are `github.com/pkg/sftp` and
`golang.org/x/crypto/ssh` (`sftpfs.go:22-24`; `go.mod:28` pins `v1.13.12`),
and a search for `os/exec` or `exec.Command` across the package returns
nothing.

The subsystem is requested by hand: `sftpfs.go:121` sends the `subsystem
sftp` channel request so a server's refusal arrives as the typed
`ErrSubsystemRefused` (`:63,126`), and `:129` hands that session's pipes to
`sftp.NewClientPipe`. The two non-test files are 483 lines. An arm of that
surface is not portable from the standard library, which is the ground ADR
0006 recorded for the transport.

The exec arm landed at CP4 of HOST-073 and answers the twelve required
methods of the two traits (`Core/crates/remote/src/volume.rs:45-86`,
implemented at `execfs/mod.rs:323,368`), so every operation is reachable
with no new crate on a GNU far side. It is not the equal of the SFTP arm,
and four boundaries say so.

- A listing carries names only. `execfs/mod.rs:245-270` builds every entry
  with `size: 0`, `mod_time: 0` and `symlink: false`; the reference takes
  name, size, mode, mtime and the symlink bit from one `ReadDir`
  (`sftpfs.go:197-226`).
- The scripts assume GNU userland: `stat -L -c` (`execfs/scripts.rs:29`)
  and `readlink -f` (`:107`).
- `/bin/sh` is the arm's precondition (`execfs/mod.rs:1-3`), and a Windows
  far side has none. The reference's own CLI text names exec "slower and
  Linux-only" (`internal/frontend/cli/remote.go:373-375`).
- One transfer is bounded: `Core/crates/remote/src/exec.rs:17` sets
  `TRANSFER_CAP` at 256 MiB because the bytes pass through memory on this
  side, where the reference streams a whole file with no cap
  (`sftpfs.go:283-296`).

## Decision

### russh-sftp, requested exactly as it will be declared

    russh-sftp = { version = "4.0", default-features = false }

What follows is measured on two crates.io registry sources, neither vendored in
this tree: russh-sftp 4.0.0, read from the unpacked published package, and russh
0.66.2, the version the `russh` package in `Cargo.lock` pins. The original
admission was source-only; the arm subsequently builds and passes `cargo deny`
on Windows. POSIX metadata round trips remain CI-only, as in Go's oracle.

Its license is Apache-2.0, which `deny.toml:19-39` allows. Its manifest
declares `build = false` and the package carries no `build.rs`, so no
script runs at build time. Its dependency set names no C binding:
`bitflags`, `bytes`, `dashmap`, `jiff`, `log`, `serde`, `serde_bytes`,
`thiserror`, `tokio` and `tokio-util`, plus two entries gated to `wasm32` —
a triple `deny.toml:5-12` does not scan.

`russh` is a dev-dependency there and nothing else, so admitting this crate
puts no second russh in the product graph. Its two features, `async-trait`
and `raw-string`, are opt-in and neither is wanted, and it declares no
`default` set, so the request above is the whole feature story.

Only the protocol is missing here, not the transport. russh's `Channel`
speaks the subsystem request and yields the bidirectional stream that
russh-sftp's constructor asks for: `AsyncRead + AsyncWrite + Unpin + Send +
'static` (`src/channels/mod.rs:251,663`, `src/client/session.rs:39-44`,
registry source). russh 0.66.2 carries no SFTP codec of its own, so the port
adds a protocol arm over seams this tree already ships.

Its cost is graph volume, stated now rather than discovered later. Seven of
its requirements — `bitflags`, `bytes`, `log`, `serde`, `thiserror`,
`tokio-util` and `tokio` — resolve in this `Cargo.lock` today at a version
each one accepts; `dashmap`, `jiff` and `serde_bytes` are names it does not
carry.

`dashmap` arrives with `lock_api`, `parking_lot_core` and a `hashbrown`
0.14 line beside the 0.17.1 line the lock has today. `multiple-versions` is
`warn` (`deny.toml:43`), so these are counted and not refused.

The arm's lock
diff adds 13 package instances: dashmap 6.2.1, gloo-timers 0.4.1,
hashbrown 0.14.5, jiff 1.1.1, jiff-core 1.1.1, jiff-static 1.1.1,
lock_api 0.4.14, parking_lot_core 0.9.12, portable-atomic 1.15.0,
portable-atomic-util 0.2.8, redox_syscall 0.5.18, russh-sftp 4.0.0,
and serde_bytes 0.11.19.

This counts the resolved lock, including target-gated
packages, not only packages compiled on Windows. `cargo deny check` passes;
jiff's `Unlicense OR MIT` expression is satisfied by the allowed MIT branch.

The crate's `server` module is gated only against `wasm32`, so it compiles
into a client-only build: 441 of its 5 681 source lines. And its own
published lock resolves russh 0.65.1 for its tests, not the 0.66.2 this
tree runs, so the pair this record proposes is unproven against upstream's
own test build.

### It enters the manifest with its caller

ADR 0006 applied this rule to russh
(`docs/adr/0006-ssh-client-dependency.md:174-177`), and ADR 0001 applies it
to every entry: a product dependency is justified by the crate that pulls
it in (`docs/adr/0001-crate-layout.md:98-99`). The decision is recorded
here and the manifest line arrives with the slice that pulls it.

That slice is the one giving a remote volume a live caller: the `/remotes*`
family behind a real handler, and a russh handle reachable past
`Core/crates/remote/src/connector.rs:345-346`.

`EstablishedSession::ssh` and `subsystem` expose the handle and claimed byte
stream (`Core/crates/remote/src/dial.rs:56,65`); the connector implements both
(`connector.rs:494-529`), and the pool lends them (`pool.rs:182,189`). The
SFTP arm can therefore land behind the volume seam before the handler mount;
there is still no production volume caller.

`Core/crates/serve/src/remote.rs` answers `no_remote()` on every verb of
the family, so neither arm has a caller today. Until that wiring lands,
`Mode::Sftp` is a variant no production path constructs
(`Core/crates/remote/src/volume.rs:16-19`), and an unused dependency is
paid for by every release build.

### Arm selection keeps Go's order

The order is decided with the dependency because it is behavior. SFTP is
opened first and only a subsystem refusal selects exec; any other failure
to open SFTP is returned as it is, since the scripts ride the same channel.
That is the reference's rule (`internal/platform/remote/client.go:177-201`).

The mode a volume reports is wire-visible text
(`Core/crates/remote/src/volume.rs:16-28`), so which arm answered is
something a peer reads rather than an internal detail.

### The dependency stays behind the volume seam

`reasonix-remote` is the only production crate that may name it.
`reasonix-testkit` may declare the same version without default features as an
optional normal dependency activated only by `sshtest`, for the in-process
SFTP server oracle. Testkit remains test-only and remote consumes it only as a
dev-dependency. This exception changes no production dependency graph policy.

The graph gives the remote crate config, safety, contract and platform and nothing else
(`docs/adr/0001-crate-layout.md:70,105-110`); the enforced policy adds core,
which contract already reaches (`xtask/src/deps.rs:107-113`). A russh-sftp
type in a public signature would therefore put the dependency into every
frontend's manifest beside it.

The seam resists that without new work. The two traits name only this
crate's `Cancel`, `Entry`, `Mode`, `FileMode`, `Kind` and `ExecError`
(`Core/crates/remote/src/volume.rs:45-86`), which is what that module's
"protocol-free half" means, and `execfs` is the module today that keeps the
exec arm's protocol out of them (`Core/crates/remote/src/lib.rs:11-22`).

`#![forbid(unsafe_code)]` (`Core/crates/remote/src/lib.rs:9`) is unaffected:
russh-sftp carrying unsafe code is a dependency fact, not a licence for a
crate in this workspace — ADR 0001 key choice 8 states it for the crate.

## Alternatives rejected

- `ssh2` 0.9.7, through `libssh2-sys` 0.3.4: that crate build-depends on
  `cc`, `pkg-config`, `semver` and `vcpkg` (the msvc target), and links
  `libz-sys` on every target plus `openssl-sys` (unix, and an optional
  feature on windows). That is the C-toolchain ground ADR 0006 turned
  `aws-lc-sys` down for
  (`docs/adr/0006-ssh-client-dependency.md:88-90,155-158`), on the six
  triples `deny.toml:5-12` scans.
- `openssh-sftp-client` 0.15.12 (MIT, no build script, no russh coupling):
  the fallback if `dashmap` or `jiff` are refused on graph grounds. Its
  `openssh` 0.11 coupling is an optional feature, not a required dependency,
  but that feature is the crate's session spine, and `openssh` wraps the
  local `ssh` binary — unix-only, control-master bound, key-auth only. A
  second transport beside russh and a binary this kernel does not exec is an
  architectural cost, not a graph-size one.
- Hand-rolling the v3 codec in `reasonix-remote`: zero new crates, and
  russh already gives the channel. Rejected on cost — russh-sftp's own
  client plus protocol codec is 4 223 of its 5 681 source lines — and on
  evidence: no run in this environment has spoken to a real
  `sftp-server`, so every oracle would be self-authored.

License was never the objection to the first candidate: the allow list
carries BSD-2-Clause, BSD-3-Clause and MPL-2.0 among others
(`deny.toml:25-31`). And a self-consistent test is what hid the reversed
`FileMode` bit block until `c1ec624af`, as HOST-073 records
(`docs/parity/LEDGER.md`, HOST-073) — the failure class hand-rolling would
re-enter.

## What this ADR does not admit

Nothing enters a manifest here: no line in
`Core/crates/remote/Cargo.toml`, no `Cargo.lock`, no `deny.toml` change and no
LEDGER row. The graph this record describes is the graph of the next lane, not
of this commit.

No `cargo deny check` has been run against the prospective graph, so the
advisories and the registry sources of `dashmap`, `jiff` and `serde_bytes`
are unverified. russh-sftp building against russh 0.66.2 on each of the six
triples is likewise unproven.

Those belong to the lane that adds the manifest line, with the
`all-features = true` reading ADR 0006 makes binding
(`docs/adr/0006-ssh-client-dependency.md:145-153`) and the narrower set of
legs the tree actually ships (`:160-164`).

No recursive-directory helper comes with the admission. russh-sftp has
neither `create_dir_all` nor `remove_dir_all` — a search for `dir_all`
across its `src` returns nothing — so Go's `MkdirAll` and recursive
`Remove` (`internal/platform/remote/sftpfs/sftpfs.go:365-370,398-411`)
stay walked in `reasonix-remote` over the two single-level calls, with
their own typed outcomes.

No PTY, no port forward, and no far-side agent is admitted here. The last
two stay HOST-073's blocked terms, and the PTY approval stays where ADR
0006 left it — unspent against any crate.

## Consequences

- `sftpfs` stops reading as blocked on a decision and starts reading as
  blocked on a caller: the dependency has a version, a license reading, a
  crate and an arm order. The row's evidence names the slice that mounts a
  caller or the wiring that hands out a russh handle, and this record moves
  no row.
- `reasonix-remote` carries two volume arms behind one `Files`/`Volume`
  seam, which makes the divergence between them a tested claim. Listing
  metadata, the transfer bound and far-side OS reach each need an
  assertion naming which arm answers, because the exec arm answers three of
  the four worse than the reference does.
- The production manifest line lands in remote only, with the test-only
  testkit exception above, so `cargo xtask deps
  --check` judges it against the policy arm that exists today; neither the
  ADR-0001 graph nor `xtask/src/deps.rs` moves with it.
