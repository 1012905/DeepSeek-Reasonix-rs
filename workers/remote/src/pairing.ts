export const PAIR_CODE_SPACE = 1_000_000;
/** Draws at or above this would complete a partial turn of the modulus, which is
 *  where `% 1_000_000` took its bias. 4_294_000_000 is 4294 whole turns, so every
 *  code ends up with exactly 4294 preimages. */
export const PAIR_CODE_DRAW_LIMIT = 4_294_000_000;
export const PAIR_CODE_TTL_SECONDS = 300;
export const MINT_ATTEMPTS = 5;
export const PAIR_CODE_MAX_PROBES = 3;

/** Adversary model: a redeemer is anonymous by design, so a guess carries nothing
 *  but its code string and the address it came from. Misses are charged to that
 *  address and to the ledger's own write budget, and exhaustion answers 429 with
 *  the honest wait rather than 404. Rented or rotating addresses and a shared NAT
 *  are knowingly not defended: the first buys more per-address budget, the second
 *  borrows a neighbour's delay. See the throttle section of README.md. */
export const SOURCE_MISS_BUDGET = 30;
export const SOURCE_MISS_REFILL_PER_SECOND = 0.1;
export const MISS_GLOBAL_BUDGET = 120;
export const MISS_GLOBAL_REFILL_PER_SECOND = 4;

const SOURCE_TABLE_MAX = 512;
const SOURCE_IDLE_MILLISECONDS = 600_000;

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
const SOURCES_KEY = "sources";

function tokensAt(row: BudgetRow | undefined, capacity: number, perSecond: number, now: number): number {
  const base = row ?? { tokens: capacity, updatedAt: now };
  const elapsed = Math.max(0, now - base.updatedAt) / 1000;
  return Math.min(capacity, base.tokens + elapsed * perSecond);
}

function secondsUntil(tokens: number, perSecond: number): number {
  return tokens >= 1 ? 0 : Math.ceil((1 - tokens) / perSecond);
}

/** One row holding every source's bucket, rather than one key per source: the
 *  ledger's write and `list` cost stays flat however many addresses arrive, and an
 *  attacker cannot grow the keyspace by sprouting addresses. */
function pruneSources(sources: SourceTable, now: number): SourceTable {
  const kept = Object.entries(sources)
    .filter(([, row]) => now - row.updatedAt < SOURCE_IDLE_MILLISECONDS)
    .sort(([, left], [, right]) => left.updatedAt - right.updatedAt)
    .slice(-SOURCE_TABLE_MAX);
  return Object.fromEntries(kept);
}

/**
 * The pending pairing codes, held where a redemption can be decided atomically.
 *
 * Workers KV cannot do this: its binding API has no compare-and-swap, its reads
 * may be up to 60 s stale, and a key takes one write per second, so a miss
 * counter kept in KV is both racy and slow enough to skip under load. A
 * Durable Object is single-threaded with strongly consistent storage, so one
 * `transactionSync` over the synchronous KV API is a real compare-and-delete.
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
      const sources = this.sources(kv);

      // Decided before the row is read, and identical for every code, so a
      // throttle describes the requester and can never name a live code.
      const wait = Math.max(
        secondsUntil(
          tokensAt(kv.get<BudgetRow>(BUDGET_KEY), MISS_GLOBAL_BUDGET, MISS_GLOBAL_REFILL_PER_SECOND, now),
          MISS_GLOBAL_REFILL_PER_SECOND,
        ),
        source === ""
          ? 0
          : secondsUntil(
              tokensAt(sources[source], SOURCE_MISS_BUDGET, SOURCE_MISS_REFILL_PER_SECOND, now),
              SOURCE_MISS_REFILL_PER_SECOND,
            ),
      );
      if (wait > 0) {
        return { status: "limited", retryAfterSeconds: wait };
      }

      this.charge(kv, sources, source, now);
      const row = kv.get<PairRow>(pairKey(code));
      if (row === undefined) {
        return { status: "rejected" };
      }

      if (row.expiresAt <= now) {
        if (row.probes + 1 >= PAIR_CODE_MAX_PROBES) {
          this.drop(kv, row.deviceId, code);
        } else {
          kv.put<PairRow>(pairKey(code), { ...row, probes: row.probes + 1 });
        }
        return { status: "rejected" };
      }

      this.drop(kv, row.deviceId, code);
      return { status: "issued", deviceId: row.deviceId };
    });
  }

  private sources(kv: SyncKvStorage): SourceTable {
    const stored = kv.get<SourceTable>(SOURCES_KEY);
    return stored !== undefined && typeof stored === "object" ? stored : {};
  }

  /** A guess is charged whether or not it named a row; a redemption that issues
   *  is not a guess, so a real user never spends the budget they are gated on. */
  private charge(kv: SyncKvStorage, sources: SourceTable, source: string, now: number): void {
    const global = tokensAt(kv.get<BudgetRow>(BUDGET_KEY), MISS_GLOBAL_BUDGET, MISS_GLOBAL_REFILL_PER_SECOND, now);
    kv.put<BudgetRow>(BUDGET_KEY, { tokens: global - 1, updatedAt: now });
    if (source === "") {
      return;
    }
    const held = tokensAt(sources[source], SOURCE_MISS_BUDGET, SOURCE_MISS_REFILL_PER_SECOND, now) - 1;
    kv.put<SourceTable>(SOURCES_KEY, pruneSources({ ...sources, [source]: { tokens: held, updatedAt: now } }, now));
  }

  private drop(kv: SyncKvStorage, deviceId: string, code: string): void {
    kv.delete(pairKey(code));
    const owner = kv.get<OwnerRow>(ownerKey(deviceId));
    if (owner !== undefined && typeof owner === "object" && owner.code === code) {
      kv.delete(ownerKey(deviceId));
    }
  }

  /** Runs where rows are made, and only there: sweeping on a redemption would
   *  delete the stale row before its own probe counter could see it. */
  private sweep(kv: SyncKvStorage, now: number): void {
    for (const prefix of ["pair:", "owner:"]) {
      for (const [key, row] of kv.list<{ expiresAt?: number }>({ prefix })) {
        if (row === null || typeof row !== "object" || typeof row.expiresAt !== "number" || row.expiresAt <= now) {
          kv.delete(key);
        }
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
