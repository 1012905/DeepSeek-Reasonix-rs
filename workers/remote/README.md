---
owner: @esengine
backup: @SivanCola
status: active
reviewed: 2026-12-18
---

# reasonix-studio-web

Serves the zero-install Reasonix Studio web page from `gui/desktop-tauri/dist` and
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
| `GET` | `/v1/pair/{code}` | none | `{deviceId, publicKey, relay, controlTicket}`; consumes the code; ticket lives 600 s. Unknown, expired, and throttled codes all answer the same `404 invalid_pair_code` |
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
| `device:<deviceId>` | JSON `{publicKey, capabilities, credentialHash, createdAt}` | none |
| `ticket:<sha256(controlTicket)>` | `deviceId` | 600 s |

Durable Object `PairLedger` (`PAIRS`, one instance named `ledger`), SQLite-backed:

| Key | Value |
| --- | --- |
| `pair:<code>` | `{deviceId, expiresAt, probes}` |
| `owner:<deviceId>` | the device's one live code |
| `budget` | `{tokens, updatedAt}` — the failed-redemption budget |

Credentials and tickets are stored only as SHA-256 hashes, and a ticket is
resolved by hashing what the socket presents, so the KV contents alone cannot
authenticate a device or a browser.

### Pairing code throttle

The six-digit code is a `10^6` secret with a 300 s life, so redemption is
bounded by state the requester cannot reset:

- `REDEEM_MISS_BUDGET = 120` misses, refilling at
  `REDEEM_MISS_REFILL_PER_SECOND = 2`. A miss is charged before the code is
  answered, and once the budget is dry the ledger rejects without reading the
  row. Minting, expiring, and redeeming never refund it, so an attacker sweeps
  at most `120 + 2·T` codes in any window of `T` seconds — 600 in one code's
  300 s life, about 600× below the space.
- A row that outlives its own expiry tolerates `PAIR_CODE_MAX_PROBES = 3`
  probes and is then destroyed.
- Every decision — consume, charge, destroy — happens in one
  `ctx.storage.transactionSync`, so a code is single-use even under concurrent
  redemption. KV cannot host this: its binding API has no compare-and-swap, its
  reads may be 60 s stale, and a key accepts one write per second.
- Codes come from rejection sampling: draws at or above
  `PAIR_CODE_DRAW_LIMIT = 4_294_000_000` are discarded, leaving exactly 4294
  preimages per code instead of the 4294/4295 split `% 1_000_000` produced.

## Deploy

Prerequisites:

- Build the page: `pnpm --dir gui/desktop-tauri build` from the repository root.
  `gui/desktop-tauri/dist` is gitignored, and the Worker uploads it as static
  assets, so a checkout without that build cannot deploy.
- Create the namespace once: `npx wrangler kv namespace create PAIRING`, then
  paste the printed id into `wrangler.jsonc` (the committed value is a
  placeholder).
- The `v1` and `v2` migrations in `wrangler.jsonc` create `RelayRoom` and
  `PairLedger` on first deploy; wrangler provisions both namespaces.

```bash
cd workers/remote
npm ci
npm run typecheck       # tsc --noEmit
npm test                # vitest run
npx wrangler dev        # local Worker + Durable Objects
npx wrangler deploy     # production
```

Secrets:

- The Worker itself has none. `PAIRING`, `RELAY`, and `PAIRS` are bindings.
- CI reads `CLOUDFLARE_API_TOKEN` and `CLOUDFLARE_ACCOUNT_ID` from repository
  secrets; `.github/workflows/deploy-remote.yml` passes them as environment
  variables to `wrangler deploy`.

## Deliberately unimplemented

- **JWT signing and verification.** `controlTicket` is JWT-shaped but unsigned;
  authority comes from the KV record, not from the token's claims.
- **Rate limits outside pairing.** Registration, device-credential checks, and
  socket upgrades are unthrottled; they guard 256-bit secrets rather than a
  six-digit code, so enumeration is not the threat there. The pairing budget is
  global, which means a sustained attacker can hold redemption at the rejection
  answer for as long as they keep spending it: that trades pairing availability
  for device secrecy, and it is the intended direction.
- **End-to-end tests.** `src/pairing.test.ts` drives the worker against a fake
  KV and a fake ledger whose storage API matches the Durable Object's; no
  browser or desktop socket round-trip is covered.
- **Ticket throttling.** `GET /v1/sessions/connect` accepts a ticket as a query
  parameter, which reaches access logs; the ticket is 256-bit and single-purpose
  with a 600 s life. The pairing code travels in a path segment for the same
  reason, and the budget above is what bounds it.
