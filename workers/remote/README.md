---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-19
---

# reasonix-studio-web

Serves the zero-install Reasonix Studio web page from `GUI/desktop-tauri/dist` and
runs the pairing service and relay that let that page drive a paired desktop.
Everything is one Cloudflare Worker plus one `RelayRoom` Durable Object per
device.

The relay forwards opaque ciphertext envelopes. It never decrypts, stores, or
buffers messages, so the desktop/browser crypto stays the only party that knows
the payload.

## Protocol

| Method | Path | Auth | Request / response |
| --- | --- | --- | --- |
| `POST` | `/v1/devices` | none | `{publicKey, capabilities}` → `201 {deviceId, deviceCredential}` |
| `POST` | `/v1/devices/{deviceId}/pair` | `Bearer <deviceCredential>` | `{code, expiresIn}`; code is 6 digits, single-use, 300 s TTL, and a fresh mint retires that device's previous code |
| `GET` | `/v1/pair/{code}` | none | `{deviceId, publicKey, relay, controlTicket}`; consumes the code; ticket lives 600 s. Unknown, malformed, expired, and revoked-device codes all answer the same `404 invalid_pair_code`; a throttled address answers `429 pairing_throttled` with `Retry-After`. Uniform in response *shape*, not in time — see the throttle section |
| `POST` | `/v1/devices/{deviceId}/rotate` | `Bearer <deviceCredential>` | `{deviceId, deviceCredential}`; the old credential stops working |
| `DELETE` | `/v1/devices/{deviceId}` | `Bearer <deviceCredential>` | `204`; closes both sockets with `4403` |
| `GET` (WebSocket) | `/v1/devices/{deviceId}/connect` | `Bearer <deviceCredential>` | desktop socket; speaks the Go host's gateway envelope |
| `GET` (WebSocket) | `/v1/sessions/connect` | subprotocol `reasonix.auth.<controlTicket>` (or `?ticket=`) | browser socket |

`relay` is the request origin with the `wss:` scheme. Messages in both
directions are capped at 64 KiB (65536 bytes).

### Desktop gateway envelope

The desktop path keeps the envelope the Go host (`internal/platform/remotecloud`)
already speaks, one JSON object per text frame:

- relay → desktop on open: `{type:"relay_hello", controllers, heartbeat, heartbeatMs}`.
  The host echoes `heartbeat` back as a raw text frame and pings on its own tick.
- relay → desktop: `{type:"controller_connected"|"controller_message"|"controller_disconnected", connectionId, scopes, payload}`.
  `scopes` is `["desktop"]`; `payload` is the sealed controller frame.
- desktop → relay: `{"to": connectionId, "payload": sealed}` and
  `{type:"disconnect_controller", connectionId}`.

The browser socket carries sealed payloads only: the first frame it receives is
the desktop's sealed `ready`, and everything after is one sealed request or
response per frame.

### WebSocket close codes

| Code | Meaning | Sent by |
| --- | --- | --- |
| `1003` | binary frame on a text protocol | relay |
| `1009` | message exceeds 64 KiB | relay |
| `4004` | desktop disconnected, or the desktop closed this session | relay → controllers |
| `4401` | desktop replaced by a newer connection | relay → old desktop |
| `4403` | device revoked | relay → both roles, on `POST /revoke` |
| `4408` | idle | reserved; not emitted yet |

The room holds at most one desktop socket and any number of controller sockets.
Controller traffic is forwarded to the desktop and desktop traffic to the named
controller; a message with no peer is dropped.

## Storage layout

KV (`PAIRING`):

| Key | Value | TTL |
| --- | --- | --- |
| `device:<deviceId>` | JSON `{publicKey, capabilities, credentialHash, createdAt}` | provisional: `DEVICE_PROVISIONAL_TTL_SECONDS` = 3600 s, durable once pairing or `rotate` proves ownership |
| `ticket:<sha256(controlTicket)>` | `deviceId` | 600 s |

Durable Object `PairLedger` (`PAIRS`, one instance named `ledger`), SQLite-backed:

| Key | Value | Lifetime |
| --- | --- | --- |
| `pair:<code>` | `{deviceId, expiresAt, probes}` | `expiresAt` = mint + 300 s |
| `owner:<deviceId>` | `{code, expiresAt}` — the device's one live code | the same `expiresAt` as its pair row |
| `budget` | `{tokens, updatedAt}` — the ledger-wide miss budget | refills toward capacity; may sit negative while a flood banks debt, floored at `-MISS_GLOBAL_BUDGET` |
| `sources:<0..31>` | `{<ip>: {tokens, updatedAt}, …}` — per-address miss budgets, sharded by address | ≤16 entries per row; idle entries dropped when a shard overflows |

Every row carries an expiry and `sweep` honours it, so a device that registers, mints,
and abandons leaves nothing behind once the code ages out — in the ledger through the sweep,
and in KV through the record's provisional expiry. The sweep runs on mint, the only
path that creates rows, and it is bounded: one page of `SWEEP_LIMIT` (256) rows per prefix,
resuming from a cursor row where the previous mint stopped.

A mint therefore lists a fixed number of rows whether the ledger holds ten or ten thousand,
and a backlog takes several mints to drain rather than making any one of them slower.

`sources` is 32 rows of 16 rather than one key per address because the synchronous Durable
Object KV API has no partial-row read: one row for the whole table made every redemption
fetch and rewrite ~25 KB, and sharding keeps that cost constant while still denying an
attacker a way to grow the ledger's key count.

The limit being protected is Durable Object storage — 10 GB per SQLite-backed object
on Workers Paid and 1 GB per object / 5 GB per account on the Free plan
([DO limits](https://developers.cloudflare.com/durable-objects/platform/limits/)).
`v2` is a `new_sqlite_classes` migration, so those are the numbers that apply; the
key-value backend's 128 KiB value cap would instead have bounded each `sources:<n>`
shard, which is why a shard holds 16 entries (~700 bytes) and not the whole table.

Credentials and tickets are stored only as SHA-256 hashes, and a ticket is
resolved by hashing what the socket presents, so the KV contents alone cannot
authenticate a device or a browser.

### Pairing code throttle

The six-digit code is a `10^6` secret with a 300 s life, and redemption is
unauthenticated by design: a guess carries nothing but its code string and the
address it came from. The row a wrong guess names does not exist, so there is
nothing to charge it against, and the device that minted the code is the victim
rather than the guesser — the charge goes to the address, plus a ledger-wide
backstop, and both answer with a delay rather than a refusal.

- **Per address** — `SOURCE_MISS_BUDGET = 30` misses, refilling at
  `SOURCE_MISS_REFILL_PER_SECOND = 0.1` (one token per 10 s). The address is read from
  `request.cf.connectingIp`, the field the platform writes; the `CF-Connecting-IP` header is
  never read, because a client-set value would let a guesser pick its own bucket.
- A caller the platform cannot attribute at all shares one bucket named `unknown`, so it is
  throttled as a single address. Unattributable is never treated as unlimited.
- **Ledger-wide** — `MISS_GLOBAL_BUDGET = 120`, refilling at
  `MISS_GLOBAL_REFILL_PER_SECOND = 4`. It bounds writes and CPU for the singleton,
  which is what a flood is actually aimed at; it is not part of the secrecy argument.

**The address layer is fragile, and `cf.connectingIp` is not unspoofable in general.**
Ordinary configuration removes it: the "Remove visitor IP headers" transform strips the
visitor address, and a worker-to-worker binding reaches this handler with no external client,
so every caller on that path lands in the one `unknown` bucket.

Per Cloudflare's header documentation, a same-zone subrequest derives `cf.connectingIp` from
the attacker-settable `X-Real-IP` — there a guesser can still name its own bucket — while
cross-zone traffic is pinned to a fixed IPv6 address, which collapses all such callers into
one bucket as well.

What the per-address layer really protects is direct traffic to this origin. Every other path
is bounded by the ledger-wide backstop alone.

- A guess is charged before it is answered: a code that names no row, and a probe of a row
  that had already expired. A redemption that issues spends neither bucket, so an honest user
  is never gated on a budget their own pairing consumed. `PAIR_CODE_MAX_PROBES = 3` then
  destroys a row that keeps being probed past its own expiry.
- Exhaustion answers `429 pairing_throttled` with the honest `Retry-After` — the `ceil` of the
  seconds until the binding bucket holds one token, at most 10 s for an address and at most
  `GLOBAL_RETRY_AFTER_CAP_SECONDS = 30` for the backstop. It is emitted before the row is read,
  so it is the same answer for every code and cannot name a live one. Only an actual rejection
  answers 404.
- The backstop is evaluated first and short-circuits, which is what keeps a flood off the sharded
  table. Unlike the address bucket, a request the backstop refuses is still charged: sustained
  pressure banks negative tokens, so the published wait grows from one refill tick toward its 30 s
  cap rather than sitting at one second forever. That is what makes holding the bucket open
  something the attacker has to keep paying for instead of something that costs nothing.
- **What an honest user feels while a flood is running** is one `429` whose `Retry-After` runs to
  the 30 s cap, then — because the cap under-promises by up to one refill tick — one more short
  `429`, and then a pairing that completes. The wait is not their own bucket's: a request the
  backstop refuses returns before the shard is read, so nothing spent under a flood is charged
  to them, and their own 10 s appears only once the backstop lets them through.
- **How long that outlives the flood** is set by the debt floor, not by how long the flood ran.
  Stored tokens cannot fall below `-MISS_GLOBAL_BUDGET`, and refilling from there to one spendable
  token is `ceil(121 / 4)` = 31 s at `MISS_GLOBAL_REFILL_PER_SECOND` — measured from the last
  request the flood made, since each refusal rewrites `updatedAt` and restarts that clock.
- So a flood that stops costs a legitimate caller about half a minute more, and one that does not
  keeps everyone, its own operator included, at the cap for as long as it is held.
- **The one extra write per refused request is taken on purpose.** A refusal costs the ledger a
  single small row — the budget record, tens of bytes — which is the cheapest write it can make,
  and spending it is the only way a sustained flood becomes expensive rather than free.
- It is not the write the read-only gate exists to prevent. That gate protects the sharded table,
  where refusing from a row would mean reading and rewriting 16 entries per address, so per-source
  refusals stay read-only and the two gates are asymmetric deliberately.
- A stored bucket whose shape cannot be read — non-numeric or non-finite `tokens` or `updatedAt` —
  is treated as absent, so it costs one window of refill rather than the limit. Read straight
  through it yields `NaN`, and `NaN >= 1` and `NaN > 0` are both false: the gate is skipped, the
  same `NaN` is written back, and the cap is gone permanently with no signal. Nothing non-finite
  is ever persisted, and an unusable shard entry is dropped on the next write to its row.
- A pairing row is read to that standard too: a `deviceId` in the form a mint can reserve, a finite
  `expiresAt`, an integer `probes`. Read straight through, a row missing `expiresAt` had its probe
  counter written back as `NaN`, a row missing `deviceId` was destroyed on the issuing path, which
  charges nothing, and a `null` row threw inside the transaction and took the charge with it. An
  untrusted row is read as absent, so it costs the guesser what any miss costs and the next mint's
  sweep reaps it.
- The ticket row is the one step of a successful redemption that lives outside that transaction,
  in KV. If that write fails the consume is undone — the code is re-reserved and the caller gets
  a retryable `503 pairing_unavailable` instead of a thrown request that spent their code.
  Consumption stays at-most-once because the ticket never reached a client, so there is nothing
  to issue twice.
- The write that makes the device record durable sits after the ticket, and is deliberately
  best-effort. By then the code is spent and a usable ticket exists, so a KV failure there must
  not reach the caller as an error: it would cost them a pairing they had already won, with
  nothing to retry.
- Losing that write costs the *proof* only. The record keeps the provisional expiry registration
  gave it, 3600 s against a 600 s ticket, so the session stands and the next `rotate` or pairing
  re-records it. Ordering the two writes the other way is worse: an undone ticket write would leave
  a permanent record for a pairing that never completed, which is the growth the provisional TTL
  exists to stop.
- Every decision — consume, charge, destroy — happens in one
  `ctx.storage.transactionSync`, so a code is single-use even under concurrent
  redemption. KV cannot host this: its binding API has no compare-and-swap, its reads
  may be 60 s stale, and a key accepts one write per second.

Codes are drawn by rejection sampling over the 32-bit space: draws at or above
`PAIR_CODE_DRAW_LIMIT = 4_294_000_000` are discarded, leaving exactly 4294 preimages per
code instead of the 4294/4295 split `% 1_000_000` produced. That is code generation, not part
of the throttle below, and neither it nor the digest compare in `authenticateDevice` closes a
pairing weakness.

**The uniformity on offer is in response shape, not in time.** Nothing here is constant-time and
nothing here claims to be: an issuing redemption destroys the pair row and its device index and
spends neither bucket, a charged miss writes both buckets, a code probed past its own expiry
writes the row it is counting, and a refusal the backstop turns away writes the backstop alone.

Those are different numbers of storage operations, so they are not the same duration, and no
test pretends otherwise. What *is* identical — and what the suite compares byte for byte, status,
`content-type` and body together — is the answer to an unknown, malformed, expired, or
revoked-device code, so a refusal never tells a guesser anything about the code it named.

**Guessing math.** A throttle cannot lower the number of guesses a `10^6` space
needs — a 50% hit against one specific live code is `ln(0.5)/ln(1 − 10⁻⁶) ≈ 693,147
guesses — it only sets the rate at which they can be spent. A token bucket spends at its
refill rate over any run longer than one window, so the sustained column is the refill:
the opening burst buys one extra window at most and then disappears from the average.

| Who | Sustained guesses per 300 s window | Code-lives to 50% | Wall clock | Requests |
| --- | --- | --- | --- | --- |
| One address, no rotation | `0.1 · 300 = 30` | ≈ 23,105 | ≈ 80 days | 693,147 |
| Any number of addresses | `4 · 300 = 1,200` | ≈ 578 | ≈ 48 hours | 693,147 |

The second row is the worst case, and reaching it is not free: holding the backstop at
1,200 misses a window means consuming the entire global refill, and each address may draw
only its own 30, so it takes `1,200 / 30 = 40` distinct addresses spending their full budget —
equivalently 40 addresses each arriving at 0.1/s — never the 22 that adding the burst to the
refill suggested.

A guess only pays if it lands inside the 300 s window of a code that is still unused. Because
one device holds one live code, the number of live codes is the number of people pairing at
that moment, and with `C` of them one guess hits *some* code with probability `C · 10⁻⁶`:
the guesses are charged to the one shared budget, so concurrency shortens that ≈48 h by the
factor `C` instead of costing the attacker anything.

**What this knowingly does not defend.** Source addresses are rentable by the
thousand, so per-address budgets slow a lazy attacker and not a botnet; a shared NAT
makes one household's misses everybody's delay, which is why the answer is a delay and
not a refusal.

Holding the backstop open costs an attacker ≥ 345,600 requests a day, and the bucket they spend
against now runs into debt, so the wait they publish grows to the 30 s cap instead of staying at
one second. What that costs a legitimate attempt, and how long it lasts once the flood stops, is
stated in the throttle bullets above; both are bounded by the debt floor rather than by how long
the flood ran.

It is still an availability trade and not a secrecy one: a sustained ~4 requests per second
consumes the whole global refill, so every first attempt from every address, fresh or not, answers
`429` for as long as the flood is kept up.

What the throttle buys is time on a guessing run against one specific code — ≈48 h of
sustained flood, ≈80 days from a single address — and an answer that never discloses whether
a code is live. What it does not buy is a smaller keyspace, nor a pairing flow that stays
usable under someone who tries. That residual risk is tracked as B25 in `docs/blockers.md`,
not settled here.

**Worst legitimate impact.** A user who mistypes repeatedly, or who shares an address
with an abuser, waits at most 10 s per attempt (one token per 10 s) and gets 30 attempts
for free after any quiet period. Under a flooded backstop the wait is the cap described
above, charged to the ledger rather than to anything that user did. The page's
`429` path is the existing `rate_limited` view ("Too many requests. Wait Ns, then
connect again."), so a throttle is never reported as bad typing.

## Deploy

Prerequisites:

- Build the page: `pnpm --dir GUI/desktop-tauri build` from the repository root.
  `GUI/desktop-tauri/dist` is gitignored, and the Worker uploads it as static
  assets, so a checkout without that build cannot deploy.
- The KV namespace already exists and is bound: the id in `wrangler.jsonc` is real,
  committed with `b68414aa05`. A different account creates its own once with
  `npx wrangler kv namespace create PAIRING` and pastes that id in.
- The `v1` and `v2` migrations in `wrangler.jsonc` create `RelayRoom` and
  `PairLedger` on first deploy; wrangler provisions both namespaces.

```bash
cd workers/remote
npm ci
npm run typecheck       # tsc --noEmit
npm test                # vitest run
npx wrangler dev        # local Worker + Durable Objects
npx wrangler deploy --dry-run   # what the release would carry; uploads nothing
npx wrangler deploy
```

Nothing in this directory is known to be serving anything. `Deploy remote worker`
has never succeeded (16 failures and 1 cancel, all from the two unconfigured
secrets), and `workers.dev` is unreachable from the development network, so no
statement here is backed by a request against a deployed origin.

The gate that does exist is a run, not a description of one: `--dry-run` must list
`env.PAIRS (PairLedger)`, `env.RELAY (RelayRoom)` and the KV namespace, and the
`Accept the deployed origin` step after `wrangler deploy` registers a device, mints
a code and redeems it over HTTPS, failing the run if any of the three answers
anything but `201`/`200`/`200`. That is what catches an unapplied `v2` migration or
a missing binding instead of a silent 404 for every user.

Secrets:

- The Worker itself has none. `PAIRING`, `RELAY`, and `PAIRS` are bindings.
- CI reads `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` from repository
  secrets; `.github/workflows/deploy-remote.yml` passes them to `wrangler`, and the
  `Validate` step ahead of `Deploy` runs `npm run typecheck` and `npm test` so a
  broken ledger never reaches a release. `Preview the release` sits between them.

### Cutting over from KV to the ledger

Codes minted before this deploy live in the `PAIRING` namespace, and the Durable
Object does not read that namespace, so any pairing in flight across the deploy
answers the same `404 invalid_pair_code` a wrong code does. That is deliberate: a
KV fallback read on the redeem path would hand back the unthrottled probe this
whole section exists to close. The safe sequence is therefore

1. Deploy the worker (wrangler applies the `v2` migration on the same release, so
   the ledger exists before the new code serves a request).
2. Wait `PAIR_CODE_TTL_SECONDS` — 300 s — so every pre-deploy code is past its own
   lifetime anyway, and tell users pairing did not finish to try again.
3. Ask them to open the pairing screen again; the desktop mints from the ledger.

Rolling back is the mirror image: the old worker reads `PAIRING` only, so codes
minted by the ledgered worker are unknown to it for the same reason.

If the `PAIRS` binding is missing or the migration has not been applied, every
ledger call throws inside the guarded acquisition, and the worker fails closed:
redemptions answer the ordinary 404 and mints answer `503 pairing_unavailable`,
rather than a Cloudflare 500.

## Deliberately unimplemented

- **JWT signing and verification.** `controlTicket` is JWT-shaped but unsigned;
  authority comes from the KV record, not from the token's claims.
- **Rate limits outside pairing.** Registration, device-credential checks, and
  socket upgrades are unthrottled; they guard 256-bit secrets rather than a six-digit
  code, so enumeration is not the threat there.
  - Registration is unauthenticated and self-service, and it had two growth vectors.
    - **KV device rows.** `POST /v1/devices` wrote `device:<id>` with no expiry and only an
      authenticated `DELETE` reaped it, so every request added a permanent row. A record is now
      provisional — `DEVICE_PROVISIONAL_TTL_SECONDS` — and becomes durable only where ownership
      is proved: consuming a code, or `rotate`. Bulk registration stops at that window.
    - **Ledger squatter rows.** `POST /v1/devices/{id}/pair` is authenticated with a credential
      the caller minted for itself, so filling pairing codes needs no victim. `reserve` refuses a
      code it already holds, and `requestPairCode` gives up after `MINT_ATTEMPTS = 5` collisions
      with `503 pairing_unavailable`.
      - An honest mint fails only if all five of its independent draws land on held codes, so the
        failure rate is the fifth power of the occupied fraction of the `10^6` space.
      - What bounds occupancy is that a device holds one live code and the sweep reaps it 300 s
        after expiry, so holding the space needs a re-mint per device every 300 s.
      - That is the remaining risk: it is a bounded but unthrottled write, and no TTL changes it.
        Closing it needs a registration or mint rate limit, which this does not have.
- **Per-address budgets under address rotation.** See "What this knowingly does not
  defend" above: the miss budget is charged to the platform's `cf.connectingIp`, which a
  client cannot set but can multiply, and which the configuration described under
  "The address layer is fragile" can strip or collapse into a single shared bucket. Both
  failure modes are a bounded delay, and no throttle event is ever reported as a wrong code.
- **End-to-end tests.** `src/pairing.test.ts` drives the worker against a fake
  KV and a fake ledger whose storage API matches the Durable Object's; no
  browser or desktop socket round-trip is covered.
- **Ticket throttling.** `GET /v1/sessions/connect` accepts a ticket as a query
  parameter, which reaches access logs; the ticket is 256-bit and single-purpose
  with a 600 s life. The pairing code travels in a path segment for the same
  reason, and the budget above is what bounds it.
