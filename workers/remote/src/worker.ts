import { RELAY_CONNECTION_HEADER, RELAY_ROLE_HEADER, RelayRoom, REMOTE_PROTOCOL, type SocketRole } from "./relay";
import {
  MINT_ATTEMPTS,
  PAIR_CODE_TTL_SECONDS,
  PairLedger,
  UNKNOWN_SOURCE,
  finiteNumber,
  randomPairCode,
} from "./pairing";

export { PairLedger, RelayRoom };

export interface Env {
  PAIRING: KVNamespace;
  RELAY: DurableObjectNamespace;
  PAIRS: DurableObjectNamespace;
}

const LEDGER = "ledger";
const TICKET_TTL_SECONDS = 600;
/** A registration is unauthenticated and self-service, so until something proves the device
 *  is real its record is provisional and ages out. Longest plausible pairing delay, well past
 *  the 300 s the code itself lives; pairing and rotate are what make it durable. */
export const DEVICE_PROVISIONAL_TTL_SECONDS = 3600;
/** Exported so the shape the device read holds a row to is the same bound the writer admits at,
 *  rather than a number the suite repeats. */
export const MAX_PUBLIC_KEY_LENGTH = 4096;
export const MAX_CAPABILITIES = 64;
const MAX_CAPABILITY_LENGTH = 64;
const AUTH_PROTOCOL_PREFIX = "reasonix.auth.";

const DEVICE_ROUTE = /^\/v1\/devices\/([A-Za-z0-9_-]+)$/;
const DEVICE_PAIR_ROUTE = /^\/v1\/devices\/([A-Za-z0-9_-]+)\/pair$/;
const DEVICE_ROTATE_ROUTE = /^\/v1\/devices\/([A-Za-z0-9_-]+)\/rotate$/;
const DEVICE_CONNECT_ROUTE = /^\/v1\/devices\/([A-Za-z0-9_-]+)\/connect$/;
const CONTROLLER_CONNECT_ROUTE = /^\/v1\/sessions\/connect$/;
const PAIR_CODE_PREFIX = "/v1/pair/";
const PAIR_CODE_ROUTE = /^\/v1\/pair\/(\d{6})$/;
/** The only digest shape `sha256Hex` can emit, and therefore the only one a stored row may
 *  carry: 32 bytes rendered as lowercase hex. */
const DIGEST_PATTERN = /^[0-9a-f]{64}$/;

interface DeviceRecord {
  publicKey: string;
  capabilities: string[];
  credentialHash: string;
  createdAt: number;
}

type PairVerdict =
  | { kind: "issued"; deviceId: string }
  | { kind: "limited"; retryAfterSeconds: number }
  | { kind: "rejected" };

export default {
  async fetch(request: Request, env: Env): Promise<Response> {
    const { pathname } = new URL(request.url);

    if (request.method === "POST" && pathname === "/v1/devices") {
      return registerDevice(request, env);
    }

    const device = DEVICE_ROUTE.exec(pathname);
    if (request.method === "DELETE" && device !== null) {
      return revokeDevice(request, env, device[1]!);
    }

    const rotate = DEVICE_ROTATE_ROUTE.exec(pathname);
    if (request.method === "POST" && rotate !== null) {
      return rotateDevice(request, env, rotate[1]!);
    }

    const pair = DEVICE_PAIR_ROUTE.exec(pathname);
    if (request.method === "POST" && pair !== null) {
      return requestPairCode(request, env, pair[1]!);
    }

    const code = PAIR_CODE_ROUTE.exec(pathname);
    if (request.method === "GET" && code !== null) {
      return redeemPairCode(request, env, code[1]!);
    }

    // Everything else under the pairing path is a mistyped code, and it has to be answered
    // with the refusal a wrong code gets: a `not_found` here would tell a guesser that its
    // syntax was merely malformed, which is a fact about the code it did not already have.
    if (request.method === "GET" && pathname.startsWith(PAIR_CODE_PREFIX)) {
      return rejectPairCode();
    }

    const connect = DEVICE_CONNECT_ROUTE.exec(pathname);
    if (request.method === "GET" && connect !== null) {
      return forwardSocket(request, env, connect[1]!, "desktop");
    }

    // A browser cannot set an Authorization header on a WebSocket, so the
    // ticket rides in the subprotocol list the page already names.
    if (request.method === "GET" && CONTROLLER_CONNECT_ROUTE.test(pathname)) {
      return connectController(request, env);
    }

    return error(404, "not_found", "No route matches this request.");
  },
} satisfies ExportedHandler<Env>;

async function registerDevice(request: Request, env: Env): Promise<Response> {
  const body = await readJsonObject(request);
  if (body === null) {
    return error(400, "invalid_body", "Body must be a JSON object.");
  }

  const publicKey = body["publicKey"];
  const capabilities = body["capabilities"];
  if (
    typeof publicKey !== "string" ||
    publicKey.length === 0 ||
    publicKey.length > MAX_PUBLIC_KEY_LENGTH
  ) {
    return error(400, "invalid_public_key", "publicKey must be a non-empty string.");
  }
  if (!isCapabilityList(capabilities)) {
    return error(400, "invalid_capabilities", "capabilities must be an array of strings.");
  }

  const deviceId = randomToken(16);
  const deviceCredential = randomToken(32);
  const record: DeviceRecord = {
    publicKey,
    capabilities,
    credentialHash: await sha256Hex(deviceCredential),
    createdAt: Date.now(),
  };
  await env.PAIRING.put(deviceKey(deviceId), JSON.stringify(record), {
    expirationTtl: DEVICE_PROVISIONAL_TTL_SECONDS,
  });
  return json({ deviceId, deviceCredential }, 201);
}

async function requestPairCode(request: Request, env: Env, deviceId: string): Promise<Response> {
  if ((await authenticateDevice(request, env, deviceId)) === null) {
    return error(401, "unauthorized", "A valid device credential is required.");
  }

  for (let attempt = 0; attempt < MINT_ATTEMPTS; attempt += 1) {
    const code = randomPairCode();
    if (code === null) {
      break;
    }
    if (await reservePairCode(request, env, deviceId, code)) {
      return json({ code, expiresIn: PAIR_CODE_TTL_SECONDS });
    }
  }
  return error(503, "pairing_unavailable", "Could not allocate a pairing code.");
}

async function redeemPairCode(request: Request, env: Env, code: string): Promise<Response> {
  const verdict = await consumePairCode(request, env, code);
  if (verdict.kind === "limited") {
    return throttled(verdict.retryAfterSeconds);
  }
  if (verdict.kind === "rejected") {
    return rejectPairCode();
  }

  const record = await loadDevice(env, verdict.deviceId);
  if (record === null) {
    // The code is already gone, so this cannot be told apart from a wrong one.
    return rejectPairCode();
  }

  const controlTicket = mintControlTicket(verdict.deviceId);
  if (!(await storeTicket(env, ticketKey(await sha256Hex(controlTicket)), verdict.deviceId))) {
    // Nothing that makes the ticket usable ever left this worker, so the consume can be
    // undone instead of silently spending the caller's code.
    await restorePairCode(request, env, code, verdict.deviceId);
    return error(503, "pairing_unavailable", "Could not issue a pairing ticket. Try again.");
  }
  // Consuming a code is what proves the registration was for a device somebody meant to
  // pair, so the record stops being provisional here. `rotate` is the other such path.
  //
  // This one write is best-effort, and that is the whole of its design: by now the ticket is
  // durable and the code is spent, so letting a KV failure escape here reaches the caller as a
  // thrown redemption that has destroyed their code while holding a ticket that works — the
  // answer is lost and there is nothing for them to retry with. Guarding the `put` instead
  // costs the *proof*, never the pairing: what remains is the row registration wrote, which is
  // readable for `DEVICE_PROVISIONAL_TTL_SECONDS` against a 600 s ticket, so the browser
  // connects, the desktop authenticates, and the next `rotate` or pairing records the proof
  // this write failed to leave. The cost of losing it is one provisional window.
  //
  // Doing the write before the ticket instead — so that no failure could follow a durable
  // ticket — was the alternative, and it is worse: an undo on the ticket path would leave the
  // record durable for a pairing that never completed, which is exactly the permanent row the
  // provisional TTL exists to prevent.
  try {
    await env.PAIRING.put(deviceKey(verdict.deviceId), JSON.stringify(record));
  } catch {
    // The record keeps its provisional expiry; the ticket above still stands.
  }
  return json({
    deviceId: verdict.deviceId,
    publicKey: record.publicKey,
    relay: relayOrigin(request),
    controlTicket,
  });
}

/** True only when the ticket is readable. A KV failure on this write must not surface as a
 *  thrown redemption that has already destroyed the code. */
async function storeTicket(env: Env, key: string, deviceId: string): Promise<boolean> {
  try {
    await env.PAIRING.put(key, deviceId, { expirationTtl: TICKET_TTL_SECONDS });
    return true;
  } catch {
    return false;
  }
}

/** `reserve` rebuilds exactly the row the consume destroyed, and refuses only if another device
 *  took the code meanwhile, which leaves the caller on the ordinary retry path. Safe to undo
 *  because no ticket was handed out, so at-most-once cannot become twice: the ticket this
 *  redemption generated never reached a client, and its key is a 256-bit draw the row now
 *  outlives by a KV expiry. */
async function restorePairCode(request: Request, env: Env, code: string, deviceId: string): Promise<void> {
  await reservePairCode(request, env, deviceId, code);
}

async function reservePairCode(
  request: Request,
  env: Env,
  deviceId: string,
  code: string,
): Promise<boolean> {
  const answer = await ledgerFetch(request, env, "/reserve", { deviceId, code });
  return answer !== null && answer.status === 200 && answer.body["reserved"] === true;
}

/** Resolves to the paired device only when the ledger committed the consume;
 *  a ledger that cannot answer fails the redemption closed. */
async function consumePairCode(request: Request, env: Env, code: string): Promise<PairVerdict> {
  const answer = await ledgerFetch(request, env, "/redeem", {
    code,
    source: pairingSource(request),
  });
  if (answer === null || answer.status !== 200) {
    return { kind: "rejected" };
  }
  if (answer.body["status"] === "limited") {
    const wait = answer.body["retryAfterSeconds"];
    const seconds = typeof wait === "number" && wait > 0 ? Math.ceil(wait) : 1;
    return { kind: "limited", retryAfterSeconds: seconds };
  }
  if (answer.body["status"] !== "issued") {
    return { kind: "rejected" };
  }
  const deviceId = answer.body["deviceId"];
  return typeof deviceId === "string" ? { kind: "issued", deviceId } : { kind: "rejected" };
}

async function ledgerFetch(
  request: Request,
  env: Env,
  path: string,
  body: Record<string, string>,
): Promise<{ status: number; body: Record<string, unknown> } | null> {
  try {
    const stub = env.PAIRS.get(env.PAIRS.idFromName(LEDGER));
    const answer = await stub.fetch(
      new Request(new URL(path, request.url), { method: "POST", body: JSON.stringify(body) }),
    );
    const parsed: unknown = await answer.json();
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return null;
    }
    return { status: answer.status, body: parsed as Record<string, unknown> };
  } catch {
    return null;
  }
}

/** `@cloudflare/workers-types@5.20260724.1` has no `connectingIp` on the `cf` object,
 *  so the platform's own field is read through this narrow shape. The `cf-connecting-ip`
 *  header is never read: a client-set value would let a guesser pick its own bucket. */
interface SourcedRequest {
  cf?: { connectingIp?: unknown };
}

function pairingSource(request: Request): string {
  const ip = (request as unknown as SourcedRequest).cf?.connectingIp;
  return typeof ip === "string" && ip !== "" ? ip : UNKNOWN_SOURCE;
}

function rejectPairCode(): Response {
  return error(404, "invalid_pair_code", "Pairing code is unknown or expired.");
}

function throttled(seconds: number): Response {
  return error(429, "pairing_throttled", "Too many pairing attempts. Try again shortly.", {
    "retry-after": String(seconds),
  });
}

async function rotateDevice(request: Request, env: Env, deviceId: string): Promise<Response> {
  const record = await authenticateDevice(request, env, deviceId);
  if (record === null) {
    return error(401, "unauthorized", "A valid device credential is required.");
  }
  const deviceCredential = randomToken(32);
  await env.PAIRING.put(
    deviceKey(deviceId),
    JSON.stringify({ ...record, credentialHash: await sha256Hex(deviceCredential) }),
  );
  return json({ deviceId, deviceCredential });
}

async function revokeDevice(request: Request, env: Env, deviceId: string): Promise<Response> {
  if ((await authenticateDevice(request, env, deviceId)) === null) {
    return error(401, "unauthorized", "A valid device credential is required.");
  }
  await env.PAIRING.delete(deviceKey(deviceId));
  const stub = env.RELAY.get(env.RELAY.idFromName(deviceId));
  await stub.fetch(new Request(new URL("/revoke", request.url), { method: "POST" }));
  return new Response(null, { status: 204 });
}

/** The hosted page's door: the ticket it redeemed names the device, and the
 *  session joins that device's room as a controller. */
async function connectController(request: Request, env: Env): Promise<Response> {
  const protocols = (request.headers.get("Sec-WebSocket-Protocol") ?? "")
    .split(",")
    .map((entry) => entry.trim());
  const named = protocols.find((entry) => entry.startsWith(AUTH_PROTOCOL_PREFIX));
  const ticket = named?.slice(AUTH_PROTOCOL_PREFIX.length) ?? new URL(request.url).searchParams.get("ticket");
  if (ticket === null || ticket === "") {
    return error(401, "unauthorized", "A pairing ticket is required.");
  }
  const deviceId = await ticketDevice(env, ticket);
  if (deviceId === null) {
    return error(401, "unauthorized", "The pairing ticket is unknown or expired.");
  }
  if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
    return error(426, "upgrade_required", "This endpoint requires a WebSocket upgrade.");
  }
  if (!protocols.includes(REMOTE_PROTOCOL) && new URL(request.url).searchParams.get("ticket") === null) {
    return error(400, "unsupported_protocol", `This endpoint speaks ${REMOTE_PROTOCOL}.`);
  }

  const headers = new Headers(request.headers);
  headers.delete("Authorization");
  headers.set(RELAY_ROLE_HEADER, "controller");
  headers.set(RELAY_CONNECTION_HEADER, crypto.randomUUID());
  const stub = env.RELAY.get(env.RELAY.idFromName(deviceId));
  return stub.fetch(new Request(request.url, { method: "GET", headers }));
}

async function forwardSocket(
  request: Request,
  env: Env,
  deviceId: string,
  role: SocketRole,
): Promise<Response> {
  const authorized = (await authenticateDevice(request, env, deviceId)) !== null;
  if (!authorized) {
    return error(401, "unauthorized", `A valid ${role} credential is required.`);
  }
  if (request.headers.get("Upgrade")?.toLowerCase() !== "websocket") {
    return error(426, "upgrade_required", "This endpoint requires a WebSocket upgrade.");
  }

  const headers = new Headers(request.headers);
  headers.delete("Authorization");
  headers.set(RELAY_ROLE_HEADER, role);
  const stub = env.RELAY.get(env.RELAY.idFromName(deviceId));
  return stub.fetch(new Request(request.url, { method: "GET", headers }));
}

async function authenticateDevice(
  request: Request,
  env: Env,
  deviceId: string,
): Promise<DeviceRecord | null> {
  const credential = bearerToken(request);
  if (credential === null) {
    return null;
  }
  const record = await loadDevice(env, deviceId);
  if (record === null) {
    return null;
  }
  return digestEquals(record.credentialHash, await sha256Hex(credential)) ? record : null;
}

/** Kept rather than `===` because a V8 string compare stops at the first differing character.
 *  Out of scope for the pairing throttle: this compares a credential digest the caller already
 *  proved possession of, so it is timing hygiene on an existing path, not part of that fix. */
function digestEquals(left: string, right: string): boolean {
  const length = Math.max(left.length, right.length);
  let difference = left.length - right.length;
  for (let index = 0; index < length; index += 1) {
    difference |= (left.charCodeAt(index) | 0) ^ (right.charCodeAt(index) | 0);
  }
  return difference === 0;
}

async function ticketDevice(env: Env, ticket: string): Promise<string | null> {
  return env.PAIRING.get(ticketKey(await sha256Hex(ticket)));
}

/**
 * Reads a stored device row, or `null` when it cannot be trusted — the standard `readPairRow`
 * and `readBudget` hold their rows to, now applied at the last KV read boundary that was still
 * casting. `JSON.parse(raw) as DeviceRecord` asserted a shape it had never checked, and both
 * consumers of that assertion answer wrongly: `authenticateDevice` passes `record.credentialHash`
 * straight to `digestEquals`, which reads `.length` off it, so a row with no hash *throws* on an
 * authenticated path and reaches the caller as a Cloudflare 500 — the one answer in this protocol
 * that tells a caller to ride out a condition no retry can change, since the client maps
 * `status >= 500` to `unreachable` (`GUI/desktop-tauri/src/port/relay_cloud.ts`); and
 * `redeemPairCode` never reads the hash at all, so a row missing `publicKey` completes the pairing
 * and returns a 200 whose body the client then refuses as a protocol failure, with the user's code
 * already spent. A row missing `capabilities` or `createdAt` authenticates today too, and `rotate`
 * writes those holes forward along with any key registration could not have written.
 *
 * So the row is held to the shape the writers in this file can actually produce: `publicKey` and
 * `capabilities` through the very bounds `registerDevice` admits them at, `credentialHash` to the
 * 64 lowercase hex digits `sha256Hex` emits — which keeps an unusable digest out of
 * `digestEquals` instead of merely comparing it — and `createdAt` finite. Fields outside that
 * record are dropped rather than spread, so a row cannot smuggle a value past `rotate`.
 *
 * No path in this worker can persist such a row, which is why this is stated as defence in depth
 * rather than as a live fault: the point is that admission no longer rests on a proof about who
 * wrote the row. `null` is the answer this file already gives for a device it cannot serve, so
 * nothing new is invented at the boundary — `authenticateDevice` turns it into the ordinary
 * `401 unauthorized` and `redeemPairCode` into the ordinary `404 invalid_pair_code` it already
 * documents for a revoked device. The row is left as found (this read writes nothing, and a
 * device that fails to authenticate never reaches `rotate`'s write), and no pairing bucket is
 * charged: a row this read cannot describe is not a guess about a six-digit code.
 */
function readDeviceRecord(value: unknown): DeviceRecord | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const row = value as Partial<DeviceRecord>;
  return typeof row.publicKey === "string" &&
    row.publicKey.length > 0 &&
    row.publicKey.length <= MAX_PUBLIC_KEY_LENGTH &&
    isCapabilityList(row.capabilities) &&
    typeof row.credentialHash === "string" &&
    DIGEST_PATTERN.test(row.credentialHash) &&
    finiteNumber(row.createdAt)
    ? {
        publicKey: row.publicKey,
        capabilities: row.capabilities,
        credentialHash: row.credentialHash,
        createdAt: row.createdAt,
      }
    : null;
}

async function loadDevice(env: Env, deviceId: string): Promise<DeviceRecord | null> {
  const raw = await env.PAIRING.get(deviceKey(deviceId));
  if (raw === null) {
    return null;
  }
  let stored: unknown;
  try {
    stored = JSON.parse(raw);
  } catch {
    // Unparseable is unreadable: the same refusal as a row that is not there.
    return null;
  }
  return readDeviceRecord(stored);
}

function isCapabilityList(value: unknown): value is string[] {
  return (
    Array.isArray(value) &&
    value.length <= MAX_CAPABILITIES &&
    value.every(
      (entry) => typeof entry === "string" && entry.length > 0 && entry.length <= MAX_CAPABILITY_LENGTH,
    )
  );
}

async function readJsonObject(request: Request): Promise<Record<string, unknown> | null> {
  try {
    const parsed: unknown = await request.json();
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return null;
    }
    return parsed as Record<string, unknown>;
  } catch {
    return null;
  }
}

function bearerToken(request: Request): string | null {
  const header = request.headers.get("Authorization");
  if (header === null) {
    return null;
  }
  return /^Bearer\s+(.+)$/i.exec(header)?.[1] ?? null;
}

function deviceKey(deviceId: string): string {
  return `device:${deviceId}`;
}

function ticketKey(ticketHash: string): string {
  return `ticket:${ticketHash}`;
}

function relayOrigin(request: Request): string {
  const url = new URL(request.url);
  return `${url.protocol === "https:" ? "wss:" : "ws:"}//${url.host}`;
}

function randomToken(byteLength: number): string {
  const bytes = new Uint8Array(byteLength);
  crypto.getRandomValues(bytes);
  return base64Url(bytes);
}

function mintControlTicket(deviceId: string): string {
  const header = base64Url(
    new TextEncoder().encode(JSON.stringify({ alg: "none", typ: "JWT" })),
  );
  const payload = base64Url(
    new TextEncoder().encode(
      JSON.stringify({
        sub: deviceId,
        exp: Math.floor(Date.now() / 1000) + TICKET_TTL_SECONDS,
      }),
    ),
  );
  return `${header}.${payload}.${randomToken(32)}`;
}

function base64Url(bytes: Uint8Array): string {
  let binary = "";
  for (const byte of bytes) {
    binary += String.fromCharCode(byte);
  }
  return btoa(binary).replace(/\+/g, "-").replace(/\//g, "_").replace(/=+$/, "");
}

async function sha256Hex(value: string): Promise<string> {
  const digest = await crypto.subtle.digest("SHA-256", new TextEncoder().encode(value));
  return [...new Uint8Array(digest)].map((byte) => byte.toString(16).padStart(2, "0")).join("");
}

function json(body: unknown, status = 200, headers?: Record<string, string>): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: {
      "content-type": "application/json; charset=utf-8",
      "cache-control": "no-store",
      ...headers,
    },
  });
}

function error(status: number, code: string, message: string, headers?: Record<string, string>): Response {
  return json({ error: { code, message } }, status, headers);
}
