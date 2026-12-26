---
owner: @SivanCola
backup: @esengine
status: active
reviewed: 2026-12-26
---

# ADR 0008 — The WebSocket framing dependency is admitted for `reasonix-platform`

- Status: accepted
- Date: 2026-12-26
- Supersedes: nothing. It admits the third transport dependency, and it is the
  first one that lands in `reasonix-platform` rather than in a crate built for
  a transport.

## Context

The reference kernel drives a browser over the DevTools protocol in
`internal/platform/browser`: a three-method `transport` interface carries whole
JSON messages (`transport.go:13-19`), three implementations speak it — the
NUL-framed child pipe, the WebSocket endpoint, and a host-supplied endpoint that
hands over already-decoded messages — and one `conn` multiplexes request ids and
per-`sessionId` event fan-out above it (`cdp.go`).

The Rust kernel has the caller and none of the transport.
`Core/crates/tools/src/builtin/browser.rs:214-235` declares `BrowserHost` and
answers `browser.engine_missing` (`:34,233`) when no host is installed, and
`Core/crates/session/src/seams.rs:409-425` holds a `BrowserHostPort` that is
empty by construction.

So this record admits a dependency whose first consumer arrives in a later lane,
which is exactly the state ADR 0007 describes for its own arm
(`docs/adr/0007-sftp-client-dependency.md:232-236`).

An RFC 6455 frame parser cannot be written from the standard library and be
worth shipping, so the choice is the same one ADR 0006 made for SSH: name an
upstream implementation, with the feature set narrowed to what the crate needs,
in a record that says what was refused and why.

## Decision

### tungstenite, requested exactly as it is declared

    tungstenite = { version = "0.30", default-features = false, features = ["handshake"] }

Measured on the published package (0.30.0): `rust-version = "1.85"` against this
workspace's 1.99.1 (`Cargo.toml:42`), so MSRV is met with a year of margin;
`build = false` and the package carries no `build.rs`, so no script runs on any
of the six triples `deny.toml:5-12` scans; the license expression is
`MIT OR Apache-2.0`, both branches on the allow list (`deny.toml:19-39`), and
`cargo deny check licenses bans advisories sources` is green over the resolved
graph.

The lock cost is one `[[package]]` entry: 388 packages at the base of this
change, 389 at its head. All eight of its requirements — `bytes`,
`data-encoding`, `http`, `httparse`, `log`, `rand`, `sha1` 0.11.0, `thiserror`
2.0.21 — are already resolved in `Cargo.lock` at the version it takes, so
nothing arrives beside them.

`[bans] multiple-versions` is `warn` (`deny.toml:43`) and gains no entry: the
only duplicate major its report names among those dependencies is `sha1` 0.10.7
beside 0.11.0, and that pair is in the lock at the base commit too
(`Cargo.lock` carries both before this line does).

The crate's own size is 5 519 source lines, and it contains five `unsafe` sites —
the masking word-alignment cast in `protocol/frame/mask.rs` and four unchecked
UTF-8 conversions. That is a dependency fact, not a licence here: this crate's
`#![deny(unsafe_code)]` (`Core/crates/platform/src/lib.rs:8`) is untouched and
the admitted module contains no `unsafe` and no `#[allow]`.

`handshake` is the whole set wanted: `data-encoding`, `http`, `httparse`,
`sha1` — the key and accept-token math of the upgrade. TLS is a separate family
of features (`native-tls`, `native-tls-vendored`, `rustls-tls-native-roots`,
`rustls-tls-webpki-roots`) and `default = ["handshake"]` names none of them.

Writing the set out rather than taking the default is not decoration:
`[graph] all-features = true` (`deny.toml:13`) means the scanned graph is what
the member asks for, so a future upstream change to `default` cannot slide a
crypto backend into every crate that reaches `reasonix-platform`.

### It lands in `reasonix-platform`, in a `browser` module

- The reference puts the same code under `internal/platform`, and that tree is
  this crate's analog (`docs/adr/0001-crate-layout.md:34`). The half admitted
  here is OS-facing in the sense the crate's declared surface means: a loopback
  socket and the bytes a child process writes.
- It needs no domain crate. `reasonix-platform` may reach `reasonix-contract`
  and `reasonix-core` (`xtask/src/deps.rs:67`) and framing plus id correlation
  needs neither, so no edge is added and no policy arm moves. `cargo xtask
  deps --check` judges workspace edges, never third-party crates, which is why
  this ADR and `cargo deny` — not the graph — are what hold the admission.
- A new crate for one module would amend ADR 0001's table, count and graph, and
  add a registered name, for code that reaches nothing outside its own module.

### Two protocol states over three handles of one socket

tungstenite's synchronous `WebSocket` is a single state machine that both reads
and writes, so one instance cannot serve a CDP client: the read loop blocks in
`read` waiting for an event while a command has to go out, and a mutex around one
state machine makes that block hold the write path.

`WsTransport` therefore holds two states — the reader left by
`client_with_config`, the writer built with
`WebSocket::from_raw_socket` — over `try_clone` handles of the same `TcpStream`,
with every byte funneled through one `Mutex<TcpStream>` whose `write` consumes
the whole buffer per call. What that buys, each of them checkable rather than
asserted:

- one frame is one lock acquisition, so two concurrent commands cannot
  interleave partial frames on the wire;
- a blocked reader never holds the write path, and a pong the reader flushes
  never races a command frame's bytes;
- `close` touches the writer's state and then `shutdown(Shutdown::Both)`, which
  wakes a blocked reader instead of deadlocking against its lock;
- the read loop is one thread per `Conn`, spawned by `Conn::new`, which is how
  `terminal`, `git`, `opendoc` and `probe` already do blocking work in this
  crate.

`Conn` completes every pending waiter with the transport's typed death rather
than leaving a caller blocked, and `Subscription`'s `Drop` removes its own
registration, so a handler that goes away cannot strand an unbounded queue.

### The message cap is this port's addition, not the reference's bound

`transport::MAX_CDP_MESSAGE_BYTES` is 32 MiB, applied as tungstenite's
`max_message_size` and `max_frame_size` and as `StreamTransport::with_cap`'s own
count. The reference sets no bound at all: no `SetReadLimit` call exists in the
package, and the pipe's `ReadBytes(0)` (`transport.go:26-32`) accumulates until
the delimiter.

So the number is a ceiling, not a measurement — nothing in this tree has counted
CDP payloads, and no reading here should be quoted as if it had. It is chosen to
sit above any single response a tool renders into a transcript and far below the
point where a confused renderer's stream exhausts the process holding the user's
credentials, and the const is the one place a later lane narrows it.

An oversize message is `BrowserError::FrameTooLarge { limit }`: rejected by
identity at the frame layer, with the socket then shut down, rather than a buffer
that has to be re-synchronised afterwards.

### Why TLS stays off

The endpoint is `ws://127.0.0.1:<port><path>`, composed from the port and the
websocket path the browser writes into its own profile directory
(`engine.go:86,152-157`). Encrypting that
hop would guard bytes that never leave the machine, and it would put a second TLS
stack beside `reasonix-provider`'s rustls into every release binary.

So `WsTransport::dial` refuses `wss` with `BrowserError::Unreachable` instead of
either dialing in the clear or growing a feature; the caller can tell a scheme it
should not have asked for from a socket that would not open. A CDP endpoint on
another machine is a different decision with its own record, not a feature flag
on this one.

## The port endpoint is not a trust boundary

The reference states the weakness of the transport it falls back to, in the
comment above the fallback itself:

> `usePipe` is false where a child cannot inherit descriptors 3 and 4. The port
> endpoint it falls back to is reachable by any local process while it runs.
> — `engine.go:35-37`

While an engine runs on the port transport, any local process that can reach that
port can drive the browser; the `/devtools/browser/<id>` path from the profile's
file is the only thing it must also know, and the profile directory is
user-owned, not process-owned. Three consequences this lane holds to, so the
record and the code agree about what is claimed:

- The module asserts nothing about who is on the other end. `WsTransport::dial`
  takes the URL from its caller and enforces the scheme only: it neither
  establishes loopback nor refuses a non-loopback authority. That predicate
  belongs to the engine's policy, which is where the reference keeps it
  (`policy.go:187`), and putting it in a framing primitive would hide a policy
  decision behind a transport call.
- Nothing in `browser/` reads a profile directory or a port file. Launch,
  discovery and the directory's permissions are the engine lane's, and keeping
  them out is what makes this module testable without a browser.
- The ceiling is AGENTS.md §Trust domain's: an incomplete observation never
  establishes scope. "We dialed 127.0.0.1" is not "only this process can drive
  the browser". That claim is available only over the pipe, so the honest
  reading of this ADR is that the admitted transport closes no local-reachability
  gap; Option C's lane is what closes it.

## Alternatives rejected

### Option B — hand-rolled RFC 6455 framing in `reasonix-platform`

Zero new crates, and the crate already writes bytes to a socket.

Rejected on where the surface sits: the frame parser is the attack surface — mask
keys, the three length forms, continuation state, control frames arriving
mid-message, a close that must be echoed once — and it would live inside a
declared sensitive area, where a parsing bug is a resource-exhaustion bug in the
process holding the user's credentials.

Upstream has run this parser against the Autobahn suite for a decade; a port of
it here would be verified only by oracles this lane authors, which is the failure
class ADR 0007 names for hand-rolling the SFTP codec
(`docs/adr/0007-sftp-client-dependency.md:189-193`). Measured against the
alternative, the cost avoided is one lock entry, so the trade is not close.

### Option C — the CDP pipe as the first transport

`--remote-debugging-pipe` is strictly better on the trust axis: no listener
exists, so no other local process can drive the browser
(`transport.go:20-24`). It is deferred, not refused:

- the reference does not use it on Windows at all (`engine.go:37`), so the
  platform this kernel ships first is the platform where it is unproven, and the
  mechanism for inherited descriptors differs per OS there;
- it needs descriptors placed on a child process, which is a launch change in a
  sensitive crate, while this lane is scoped to framing with no launch;
- landing it first would make the module's own tests require a browser child.

`StreamTransport<R: Read, W: Write>` is the seam that keeps the deferral cheap:
the pipe's NUL framing is ported here over any reader and writer, so the hardening
lane supplies descriptors and gets a `Transport` with no trait change and no
change to `Conn`.

### An async client, or a runtime in this crate

`tokio-tungstenite` is not admitted. `reasonix-platform` carries no runtime today
(`Core/crates/platform/Cargo.toml:10-31`), which names neither tokio, hyper nor
rustls, and every frontend, plus `reasonix-safety`, reaches this crate; putting
an executor behind it to house one client would make a runtime a precondition of
OS primitives.

Blocking reads on an owned thread are the crate's existing shape, and the
`Transport` trait is blocking so a runtime-backed implementation can satisfy it
later without moving the seam.

## What this ADR does not admit

- No engine, pool, tab, session, launch, discovery, or policy arrives with the
  dependency. The browser family's ledger rows stay refused by their callers
  until the lane that installs a `BrowserHost` impl, so no row of
  `docs/parity/LEDGER.md` moves here and `cargo xtask parity --check` reads the
  same TOTAL.
- No wire field, no route, no port: `reasonix-tools`, `reasonix-session`,
  `reasonix-assembly` and `reasonix-serve` gain no dependency and no handler, so
  `cargo xtask ports` and both parity readings are unchanged by construction.
- No `CODE_BROWSER_*` mapping. `browser::fail::BrowserError` is engine-side
  identity only; a refusal code is a wire-visible contract owned by
  `reasonix-tools::refusal`, and the projection between the two is lane 3's with
  its own evidence.
- No second transport dependency, no async runtime, and no TLS feature. If the
  pipe lane or an attach-to-remote flow eventually needs either, that is a new
  record beside this one, not an edit to this one's feature list.

## Consequences

- `reasonix-platform` now has a network-protocol dependency, so its declared
  surface — "OS-facing primitives; the only crate that may know the OS" — is
  read as covering a loopback transport while CDP itself stays unOS-facing.
- What keeps that reading honest is the excluded half: the module cannot read
  config, spawn a browser, or decide policy, because the graph arm at
  `xtask/src/deps.rs:67` does not let it. If the engine later needs those, the
  module moves to a crate that may reach them, which is an ADR 0001 amendment
  rather than an import added here.
- The crate is one of the three held to an enforced line-coverage floor,
  92.7 % (`xtask/coverage-baseline.json:8-11`), and it starts charging for every
  line admitted.
- `Core/crates/platform/tests/browser_transport.rs` therefore pins each branch a
  peer can produce — split TCP reads, both extended length forms, continuation
  reassembly, ping and close control frames, the oversize cap, transport death,
  response correlation, per-session isolation — plus each arm of the
  tungstenite-to-`BrowserError` projection. A branch a test cannot reach
  deterministically is named in that file instead of left silently uncovered.
- `rand` arrives as a dependency of the handshake, for the upgrade nonce. Nothing
  here generates a secret that matters: the port's only secret is the path the
  browser chose, and the pipe has no handshake at all, so no reader should take
  the CSPRNG in the graph as a defense of the endpoint.
- The pipe lane should narrow this record rather than extend it. Where the pipe
  works, the port path becomes what the reference calls it — the Windows
  fallback — and the trust statement above should then read as scoped to the
  fallback instead of to the family.
