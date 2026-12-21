---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-21
---

# ADR 0006 — The SSH dependency is admitted and lands in a new crate

- Status: accepted
- Date: 2026-12-21
- Supersedes: nothing. It retires one stale sentence of ADR 0001 and registers
  the crate that sentence could not have named.

## Context

The reference kernel reaches remote hosts through an in-tree SSH client,
`internal/platform/remote`. The Rust kernel has the configuration half of that
feature and none of the transport: the `[remote]` schema decodes in
`Core/crates/config/src/remote.rs`, and every verb of the remote family answers
`remote.not_available`. LEDGER HOST-073 records why — the rewrite was blocked on
a dependency decision, because an SSH client cannot be built from the standard
library.

On 2026-12-21 that decision was given: both a PTY dependency and an SSH
dependency are approved. This ADR is the record of what was approved, in which
crate, with which crypto backend, and under which host-key rule.

## ADR 0001's zero-dependency sentence is stale, not binding

Key choice 6 of ADR 0001 reads "M0 policy: zero external dependencies anywhere
in the workspace, including xtask". The shipped tree contradicts it: tokio, axum,
rustls, ring, bcrypt, cap-std and a `rusqlite` with bundled C SQLite are product
dependencies today, and the root manifest says in its own note that the contract
inventory is frozen and product dependencies now enter under `deny.toml`.

So this record grants no new permission. It applies the permission the tree
already runs under — an admission is measured against `deny.toml` (bans,
licenses, sources, advisories over all six target triples) plus the purity rule
in the root manifest — and it corrects the ADR that still describes M0. The
supply-chain test is unchanged and stays the harder one: `allow-git = []` and
`wildcards = "deny"` are hard failures, not warnings.

## Decision

### The transport is a new crate; the host book stays in `reasonix-config`

`reasonix-remote` is registered at layer 4 and owns the SSH transport: dialing,
authentication, the jump chain, host-key trust. It may reach
`reasonix-contract`, `reasonix-core`, `reasonix-platform`, `reasonix-safety` and
`reasonix-config`.

The host book — the `[remote]` schema, its validation, and its persistence —
stays in `reasonix-config`. The book is configuration, and a transport crate
that carried it would need a second writer beside the one that already exists.

That writer's three parts are in `reasonix-config` today: the layered decode
(`delta.rs::PartialRemote`), the single full renderer
(`render_scope.rs::render_toml_for_scope`), and the tree-diff patcher
(`preserve.rs::patch_user_config`) that applies a delta to the user's file.
Separating the book from them is the duplication AGENTS.md §Change discipline
refuses.

It is not a module of `reasonix-platform`, for three reasons:

- The crate's declared surface is "OS-facing primitives; the only crate that may
  know the OS". SSH is an application protocol with no OS API behind it; the
  client is the same code on all three platforms, so nothing about it is
  OS-facing.
- `policy("reasonix-platform")` allows `reasonix-contract` and `reasonix-core`
  only. A dialer must read `[remote]` entries, and `reasonix-config` depends on
  `reasonix-platform`, so that read would invert the graph. The reference tree
  gets away with `internal/platform/remote` importing
  `internal/contract/config` because its layer sets differ from these.
- `reasonix-platform` is one of the two crates held to a line-coverage floor
  that is enforced, and `deny(unsafe_code)` is its live attribute rather than
  `forbid`. A network client belongs with neither of those concessions.

### russh, with the ring backend and the default features off

The client is `russh` 0.66, requested exactly as it will be declared:

    russh = { version = "0.66", default-features = false, features = [
        "ring", "flate2", "cipher-aes-cbc", "cipher-aes-ctr",
        "cipher-aes-gcm", "kex-dh", "kex-ecdh", "key-ecdsa", "key-rsa",
        "key-encryption"] }

`russh`'s default features select `aws-lc-rs`, which is BoringSSL in C and pulls
`cmake`, `pkg-config` and a second crypto backend into the graph. That is the
reason the defaults are off, not a licensing detail.

Measured on the ustc mirror at russh 0.66.2: the default set resolves 175 crates
and adds `aws-lc-rs` 1.20.0, `aws-lc-sys` 0.48.0, `cmake` 0.1.58, `pkg-config`
0.3.34 and the post-quantum line (`ml-kem` 0.3.8, `kem` 0.3.0, `sha3` 0.12.0).
The requested set resolves 179 crates and adds no C build tool at all: its
crypto is `ring` 0.17.14, `untrusted` 0.9.0 and `windows-sys` 0.52.0, all three
already in the workspace lock as the rustls provider.

`key-encryption` is not optional here. The schema carries `passphrase_env`, so an
encrypted PEM private key must be readable; without that feature the only answer
to a passphrase-protected key on disk is a second crypto line.

Three feature families are deliberately left out. `dsa` and `cipher-3des` are
retired algorithms that the reference client does not offer either. `hash-sha1`
backs only the legacy HMAC suites. `kex-mlkem` and `key-mldsa` are post-quantum
negotiation; if a remote needs them that is a dialer option with its own record,
not a default the release build pays for.

Cost against the workspace lock, measured on this tree: 102 crates the lock does
not yet name, and 21 second-major version lines. `multiple-versions` is `warn`,
so that is graph volume rather than a failure.

The duplicates worth naming are `digest` 0.10.7 beside 0.11.3, `sha2` 0.10.9
beside 0.11.3, `hmac` 0.12.1 beside 0.13.0, `cipher` 0.4.4 beside 0.5.2 and
`crypto-common` 0.1.7 beside 0.2.2: russh sits on the RustCrypto 0.11/0.13 line
while `reasonix-serve`'s password mode is pinned to 0.10/0.12. Unifying them is
a separate change that moves a live session signature.

### Host keys: strict by default, trust on first use only through a prompt

The policy mirrors the reference implementation in
`internal/platform/remote/knownhosts.go`, which this crate reproduces rather
than redecides.

- Two key stores, with different authority. The user's OpenSSH `known_hosts`
  files are consulted read-only and never written. Accepted keys are appended to
  one Reasonix-managed file under the remote state root
  (`<home>/remote/known_hosts`), serialized so two dials cannot interleave an
  append.
- A key that matches any store authenticates. A key that contradicts a stored
  record fails the dial with a typed mismatch identity carrying the presented
  fingerprint and the file and line of every conflicting record; the caller
  classifies it by identity, never by matching the message.
- A first-seen key is decided by a prompt. With no prompt wired — a headless
  serve host, a scheduled worker — the dial is rejected. Fail-closed is the
  default, so the sandbox-seam rule that an unconfigured policy is refused
  rather than silently widened is the same rule here.
- Accepting is durable before it is trusted: the append lands before the dial
  proceeds, and a verification observer runs only after that point.
- The managed file is a credential path. It stays out of every agent-visible
  read, exactly as `known_hosts` is held out of the reference's own file reads.

### The release targets and `all-features = true`

`deny.toml` scans six triples with `all-features = true`. Two consequences are
binding on this crate rather than aspirational.

`all-features` applies to workspace members, so any optional feature this crate
declares is enabled during the scan. The crate therefore declares no feature
that turns `russh`'s defaults back on: an `aws-lc` passthrough would put a C
build tool into the scanned graph and into the musl triples, and it would be a
feature no binary in this repository can ship. The requested feature set is the
only set.

On the triples themselves: `cargo deny` scans
`x86_64-unknown-linux-musl` and `aarch64-unknown-linux-musl`, and both are
satisfied because `ring` already builds for them in this lock, while `aws-lc-sys`
would need a C toolchain plus `cmake` on each.

What the tree actually ships is narrower than that scan: the release legs in
`.github/workflows` are `x86_64-pc-windows-msvc` and `x86_64-unknown-linux-gnu`.
Musl is a policy triple today, not a published artifact, so admitting a
dependency whose musl build needs a C compiler would pass CI and fail the first
musl leg that is ever added.

## What this ADR does not admit

The approved PTY dependency belongs to no crate here. In the reference tree PTY
lives in `internal/platform/terminal` (`creack/pty`, and ConPTY on Windows);
`internal/platform/remote` has no PTY import, and the terminal request it sends
is an SSH channel request (`pty-req`), which russh speaks without any OS
primitive. Recording the approval against this crate would spend it twice.

`russh` itself is decided and verified here but enters the manifest with the
dialer. The host-book slice opens no connection, and an unused dependency is
paid for by every release build. The root manifest states the same rule for
every entry: a dependency is justified by the crate that pulls it in.

## Consequences

- `cargo xtask deps --check` gains a registered name and one policy arm, and
  ADR 0001's table, count, graph and key choice 6 are amended rather than
  contradicted. A future reader finds one account of the layering in each of the
  two records.
- `reasonix-remote` exists as an empty crate with a declared surface. Until the
  dialer lands, nothing imports it, so the crate costs compile time only and the
  host book is still reachable without it.
- The host book becomes writable. The schema stays `Deserialize`-only by
  design: `render_remote_section` is the section's single byte-author and
  `preserve::patch_user_config` diffs it, so a derived `Serialize` would be a
  second writer beside the one that exists.
- The verbs that answer the book stop refusing when a manager reads and writes
  it through that writer. Until then HOST-072's unconfigured arm stays the
  answer, and the remaining remote verbs stay refused until the transport that
  would back them exists.
- Any later decision to unify the RustCrypto lines — to drop the duplicate
  `digest`/`sha2`/`hmac` majors — must move `reasonix-serve`'s HMAC session
  signature and its tests with it, not just the version numbers.
