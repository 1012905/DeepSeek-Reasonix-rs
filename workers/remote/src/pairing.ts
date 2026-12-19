export const PAIR_CODE_SPACE = 1_000_000;
/** Draws at or above this would complete a partial turn of the modulus, which is where
 *  `% 1_000_000` took its bias; 4_294_000_000 is 4294 whole turns, so every code gets exactly
 *  4294 preimages. Kept for uniform code generation, which is not what the throttle fixes. */
export const PAIR_CODE_DRAW_LIMIT = 4_294_000_000;
export const PAIR_CODE_TTL_SECONDS = 300;
export const MINT_ATTEMPTS = 5;
export const PAIR_CODE_MAX_PROBES = 3;

/** A guess carries nothing but its code and its address, so misses are charged to the
 *  address and to the ledger's own write budget, and exhaustion answers 429 with the honest
 *  wait. Rented addresses and a shared NAT are knowingly not defended; see README. */
export const SOURCE_MISS_BUDGET = 30;
export const SOURCE_MISS_REFILL_PER_SECOND = 0.1;
export const MISS_GLOBAL_BUDGET = 120;
export const MISS_GLOBAL_REFILL_PER_SECOND = 4;
/** The backstop banks debt down to `-MISS_GLOBAL_BUDGET`, worth `ceil(121 / 4)` = 31 s at its
 *  refill. The wait is published capped here so a page is never told to sleep longer than the
 *  debt can actually cost, and the debt floor is what keeps recovery after a flood finite. */
export const GLOBAL_RETRY_AFTER_CAP_SECONDS = 30;

/** Buckets are sharded into 32 rows of 16 (the 512 a single row used to hold) because
 *  the synchronous DO KV API has no partial-row read: one row for every address made
 *  each redemption fetch and re-write the whole ~25 KB table. Shard cost is flat.
 *  Exported so the bound the suite asserts is this layout's, not a number it repeats. */
export const SOURCE_SHARDS = 32;
export const SOURCE_SHARD_MAX = 16;
const SOURCE_IDLE_MILLISECONDS = 600_000;
/** Rows a single mint may list per prefix; past it a cursor resumes on the next mint. */
export const SWEEP_LIMIT = 256;

/** The bucket every caller whose address the platform did not name shares, so an
 *  unattributable request is throttled as one address rather than not at all. */
export const UNKNOWN_SOURCE = "unknown";

const CODE_PATTERN = /^\d{6}$/;
const DEVICE_PATTERN = /^[A-Za-z0-9_-]{1,64}$/;

interface PairRow {
  deviceId: string;
  expiresAt: number;
  probes: number;
}

interface OwnerRow {
  code: string;
  expiresAt: number;
}

interface BudgetRow {
  tokens: number;
  updatedAt: number;
}

type SourceTable = Record<string, BudgetRow>;

type Redemption =
  | { status: "issued"; deviceId: string }
  | { status: "limited"; retryAfterSeconds: number }
  | { status: "rejected" };

export function pairCodeFromDraw(draw: number): string | null {
  if (!Number.isInteger(draw) || draw < 0 || draw >= PAIR_CODE_DRAW_LIMIT) {
    return null;
  }
  return String(draw % PAIR_CODE_SPACE).padStart(6, "0");
}

export function randomPairCode(): string | null {
  const draw = new Uint32Array(1);
  for (let attempt = 0; attempt < MINT_ATTEMPTS; attempt += 1) {
    crypto.getRandomValues(draw);
    const code = pairCodeFromDraw(draw[0] ?? 0);
    if (code !== null) {
      return code;
    }
  }
  return null;
}

function pairKey(code: string): string {
  return `pair:${code}`;
}

function ownerKey(deviceId: string): string {
  return `owner:${deviceId}`;
}

const BUDGET_KEY = "budget";

/** Shared by every reader that decides whether a stored number is usable: a row whose counter
 *  is not finite either throws or writes that non-finite value back, which is how a throttle
 *  limit quietly disappears. Exported so the device read and the pairing read cannot drift on
 *  what "a number" means. */
export function finiteNumber(value: unknown): value is number {
  return typeof value === "number" && Number.isFinite(value);
}

/** Reads a stored bucket, or `null` when it cannot be trusted. An unusable row is read as
 *  absent rather than as spent: read straight through, a non-numeric `tokens` hands `NaN` to
 *  `tokensAt`, and `NaN >= 1` and `NaN > 0` are both false, so the gate is skipped, the same
 *  `NaN` is written back, and the cap is gone permanently and without signal. Treating it as
 *  full capacity costs one window of refill instead of the whole limit, and no non-finite
 *  value can reach storage from here because nothing non-finite leaves it. */
function readBudget(value: unknown): BudgetRow | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const row = value as Partial<BudgetRow>;
  return finiteNumber(row.tokens) && finiteNumber(row.updatedAt)
    ? { tokens: row.tokens, updatedAt: row.updatedAt }
    : null;
}

/** Reads a stored pairing row, or `null` when it cannot be trusted — the same standard
 *  `readBudget` holds a bucket to, and for the reasons the throttle is stated in terms of.
 *  Read straight through, a row that is not one `reserve` could have written does three things
 *  none of them is safe to rest on a write-path argument for: with no `expiresAt` it is treated
 *  as spent and the probe counter becomes `NaN`, which the increment then *persists*; with a live
 *  `expiresAt` and no `deviceId` it is destroyed under `drop(undefined)`, which spends a code
 *  while charging neither bucket; and a `null` row throws inside `transactionSync`, so the
 *  charge is rolled back and the guess is free. Each still answers a plain 404, so this is not a
 *  disclosure: it is the charge-every-miss rule and the nothing-non-finite rule holding on the
 *  strength of the row alone rather than on who wrote it. An untrusted row is read as absent, so
 *  the guess is charged as the ordinary miss it is, the row is left as found, and the next mint's
 *  sweep reaps it — `sweep` already deletes any row whose `expiresAt` is not a number. */
function readPairRow(value: unknown): PairRow | null {
  if (value === null || typeof value !== "object" || Array.isArray(value)) {
    return null;
  }
  const row = value as Partial<PairRow>;
  return typeof row.deviceId === "string" &&
    DEVICE_PATTERN.test(row.deviceId) &&
    finiteNumber(row.expiresAt) &&
    typeof row.probes === "number" &&
    Number.isInteger(row.probes)
    ? { deviceId: row.deviceId, expiresAt: row.expiresAt, probes: row.probes }
    : null;
}

function tokensAt(value: unknown, capacity: number, perSecond: number, now: number): number {
  const row = readBudget(value);
  if (row === null) {
    return capacity;
  }
  const elapsed = Math.max(0, now - row.updatedAt) / 1000;
  return Math.min(capacity, row.tokens + elapsed * perSecond);
}

function secondsUntil(tokens: number, perSecond: number): number {
  return tokens >= 1 ? 0 : Math.ceil((1 - tokens) / perSecond);
}

/** The wait a spent backstop advertises. Negative token counts are the point of the debt,
 *  so this is the only bucket whose published delay is capped. */
function globalRetryAfter(tokens: number): number {
  return Math.min(GLOBAL_RETRY_AFTER_CAP_SECONDS, secondsUntil(tokens, MISS_GLOBAL_REFILL_PER_SECOND));
}

/** One row per shard rather than one key per source: an attacker cannot grow the
 *  ledger's keyspace by sprouting addresses, and the read stays a fixed ~16 entries. */
export function shardKey(source: string): string {
  let hash = 0x811c9dc5;
  for (let index = 0; index < source.length; index += 1) {
    hash = Math.imul(hash ^ source.charCodeAt(index), 0x01000193) >>> 0;
  }
  return `sources:${hash % SOURCE_SHARDS}`;
}

/** Prunes only when the shard actually overflows, so admitting a charge is not a
 *  re-sort and re-write of every address the ledger has ever seen. Every entry is rebuilt
 *  through `readBudget` on the way, so a poisoned sibling cannot be carried forward by the
 *  spread in `charge` and a repaired bucket is the only thing that lands back in storage. */
function pruneShard(shard: SourceTable, now: number): SourceTable {
  const entries: Array<[string, BudgetRow]> = [];
  for (const [source, stored] of Object.entries(shard)) {
    const row = readBudget(stored);
    if (row !== null) {
      entries.push([source, row]);
    }
  }
  if (entries.length <= SOURCE_SHARD_MAX) {
    return Object.fromEntries(entries);
  }
  const kept = entries
    .filter(([, row]) => now - row.updatedAt < SOURCE_IDLE_MILLISECONDS)
    .sort(([, left], [, right]) => left.updatedAt - right.updatedAt)
    .slice(-SOURCE_SHARD_MAX);
  return Object.fromEntries(kept);
}

/**
 * The pending pairing codes, held where a redemption can be decided atomically: KV has no
 * compare-and-swap, its reads may be 60 s stale and a key takes one write per second, so a
 * miss counter there is both racy and skippable. A DO is single-threaded and consistent.
 */
export class PairLedger {
  constructor(private readonly ctx: DurableObjectState) {}

  async fetch(request: Request): Promise<Response> {
    const path = new URL(request.url).pathname;
    if (request.method !== "POST") {
      return respond(405, { status: "rejected" });
    }
    const body = await readBody(request);
    if (body === null) {
      return respond(400, { status: "rejected" });
    }

    const code = body["code"];
    if (typeof code !== "string" || !CODE_PATTERN.test(code)) {
      return respond(400, { status: "rejected" });
    }

    if (path === "/reserve") {
      const deviceId = body["deviceId"];
      if (typeof deviceId !== "string" || !DEVICE_PATTERN.test(deviceId)) {
        return respond(400, { reserved: false });
      }
      return respond(200, { reserved: this.reserve(code, deviceId) });
    }

    if (path === "/redeem") {
      const source = body["source"];
      if (typeof source !== "string") {
        return respond(400, { status: "rejected" });
      }
      return respond(200, this.redeem(code, source));
    }

    return respond(404, { status: "rejected" });
  }

  private reserve(code: string, deviceId: string): boolean {
    return this.ctx.storage.transactionSync(() => {
      const kv = this.ctx.storage.kv;
      const now = Date.now();
      this.sweep(kv, now);
      const previous = kv.get<OwnerRow>(ownerKey(deviceId));
      // The owner row is the one read here that is not validated, deliberately. Its value drives
      // a single key delete rather than a charge or an issue decision, so the worst a corrupt row
      // can do is delete `pair:undefined` — a key no mint can create, since `code` arrives through
      // `CODE_PATTERN` and a row is only ever written as `pair:<six digits>`. A stale index is
      // repaired by the next sweep, which reaps owner rows by expiry like any other.
      if (previous !== undefined && typeof previous === "object") {
        kv.delete(pairKey(previous.code));
      }
      if (kv.get(pairKey(code)) !== undefined) {
        return false;
      }
      const expiresAt = now + PAIR_CODE_TTL_SECONDS * 1000;
      const row: PairRow = { deviceId, expiresAt, probes: 0 };
      kv.put(pairKey(code), row);
      kv.put(ownerKey(deviceId), { code, expiresAt } satisfies OwnerRow);
      return true;
    });
  }

  private redeem(code: string, source: string): Redemption {
    return this.ctx.storage.transactionSync(() => {
      const kv = this.ctx.storage.kv;
      const now = Date.now();
      const bucket = source === "" ? UNKNOWN_SOURCE : source;
      const key = shardKey(bucket);

      // Decided before the row is read, and identical for every code, so a throttle
      // describes the requester and can never name a live code.
      const global = tokensAt(
        kv.get<BudgetRow>(BUDGET_KEY),
        MISS_GLOBAL_BUDGET,
        MISS_GLOBAL_REFILL_PER_SECOND,
        now,
      );
      if (global < 1) {
        // A refusal spends the backstop as well as the guess it turns away. Charged only
        // against the floor above, a bucket emptied by a flood spread over fresh addresses
        // refills a token per tick, so the wait never leaves one second and the flood is
        // free to sustain; letting the count go negative is what makes it expensive to hold.
        // The cost is one small row write per refused request, and that trade is the fix.
        this.chargeGlobal(kv, global, now);
        return { status: "limited", retryAfterSeconds: globalRetryAfter(global) };
      }

      const shard = this.sourceTable(kv, key);
      const held = tokensAt(shard[bucket], SOURCE_MISS_BUDGET, SOURCE_MISS_REFILL_PER_SECOND, now);
      if (held < 1) {
        // Deliberately read-only, unlike the backstop: an address already under its limit
        // refills on the clock, so asking again cannot raise its cost, and leaving the
        // per-attacker work bounded by a read is the point.
        return { status: "limited", retryAfterSeconds: secondsUntil(held, SOURCE_MISS_REFILL_PER_SECOND) };
      }

      const row = readPairRow(kv.get<unknown>(pairKey(code)));
      if (row !== null && row.expiresAt > now) {
        this.drop(kv, row.deviceId, code);
        return { status: "issued", deviceId: row.deviceId };
      }

      this.charge(kv, key, shard, bucket, global, held, now);
      if (row === null) {
        // Absent, spent, or a row this class could not have written: all three answer alike, and
        // all three are charged, so naming a malformed row buys nothing a miss does not already
        // cost — and no value this read cannot describe reaches storage from here.
        return { status: "rejected" };
      }

      if (row.probes + 1 >= PAIR_CODE_MAX_PROBES) {
        this.drop(kv, row.deviceId, code);
      } else {
        kv.put<PairRow>(pairKey(code), { ...row, probes: row.probes + 1 });
      }
      return { status: "rejected" };
    });
  }

  private sourceTable(kv: SyncKvStorage, key: string): SourceTable {
    const stored = kv.get<SourceTable>(key);
    return stored !== undefined && stored !== null && typeof stored === "object" && !Array.isArray(stored)
      ? stored
      : {};
  }

  /** Runs only on the paths that did not issue, so a guess is charged whether or not it
   *  named a row, while an honest redemption spends neither bucket it is gated on. */
  private charge(
    kv: SyncKvStorage,
    key: string,
    shard: SourceTable,
    bucket: string,
    global: number,
    held: number,
    now: number,
  ): void {
    this.chargeGlobal(kv, global, now);
    kv.put<SourceTable>(
      key,
      pruneShard({ ...shard, [bucket]: { tokens: held - 1, updatedAt: now } }, now),
    );
  }

  /** The only write a refused request makes, and the only place the backstop's floor is
   *  applied: the debt a flood banks is real, so its wait grows, and bounded, so it ends. */
  private chargeGlobal(kv: SyncKvStorage, tokens: number, now: number): void {
    kv.put<BudgetRow>(BUDGET_KEY, {
      tokens: Math.max(-MISS_GLOBAL_BUDGET, tokens - 1),
      updatedAt: now,
    });
  }

  private drop(kv: SyncKvStorage, deviceId: string, code: string): void {
    kv.delete(pairKey(code));
    const owner = kv.get<OwnerRow>(ownerKey(deviceId));
    if (owner !== undefined && typeof owner === "object" && owner.code === code) {
      kv.delete(ownerKey(deviceId));
    }
  }

  /** Bounded: one page of `SWEEP_LIMIT` rows per prefix, plus a cursor resuming where the
   *  last mint stopped, so a stored row count cannot become the price of making one. Only
   *  mints sweep: sweeping at redemption would reap a stale row before its probes count. */
  private sweep(kv: SyncKvStorage, now: number): void {
    for (const prefix of ["pair:", "owner:"]) {
      const cursor = `sweep:${prefix.slice(0, -1)}`;
      const after = kv.get<string>(cursor);
      const page =
        typeof after === "string" && after !== ""
          ? kv.list<{ expiresAt?: number }>({ prefix, limit: SWEEP_LIMIT, startAfter: after })
          : kv.list<{ expiresAt?: number }>({ prefix, limit: SWEEP_LIMIT });
      let last = "";
      let rows = 0;
      for (const [key, row] of page) {
        rows += 1;
        last = key;
        if (row === null || typeof row !== "object" || typeof row.expiresAt !== "number" || row.expiresAt <= now) {
          kv.delete(key);
        }
      }
      if (rows >= SWEEP_LIMIT) {
        kv.put(cursor, last);
      } else {
        kv.delete(cursor);
      }
    }
  }
}

async function readBody(request: Request): Promise<Record<string, unknown> | null> {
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

function respond(status: number, body: unknown): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json; charset=utf-8" },
  });
}
