export const PAIR_CODE_SPACE = 1_000_000;
/** Draws at or above this would complete a partial turn of the modulus, which is
 *  where `% 1_000_000` took its bias. 4_294_000_000 is 4294 whole turns, so every
 *  code ends up with exactly 4294 preimages. */
export const PAIR_CODE_DRAW_LIMIT = 4_294_000_000;
export const PAIR_CODE_TTL_SECONDS = 300;
export const MINT_ATTEMPTS = 5;

/** A wrong guess names no live code, so there is no code to charge it to: the
 *  enumeration bound has to sit on the ledger, and a source address is both
 *  spoofable and shared by a whole NAT. */
export const REDEEM_MISS_BUDGET = 120;
export const REDEEM_MISS_REFILL_PER_SECOND = 2;
export const PAIR_CODE_MAX_PROBES = 3;

const CODE_PATTERN = /^\d{6}$/;
const DEVICE_PATTERN = /^[A-Za-z0-9_-]{1,64}$/;

interface PairRow {
  deviceId: string;
  expiresAt: number;
  probes: number;
}

interface BudgetRow {
  tokens: number;
  updatedAt: number;
}

type Redemption = { status: "issued"; deviceId: string } | { status: "rejected" };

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
      const outcome = this.redeem(code);
      return respond(200, outcome);
    }

    return respond(404, { status: "rejected" });
  }

  private reserve(code: string, deviceId: string): boolean {
    return this.ctx.storage.transactionSync(() => {
      const kv = this.ctx.storage.kv;
      const now = Date.now();
      this.sweep(kv, now);
      const previous = kv.get<string>(ownerKey(deviceId));
      if (previous !== undefined) {
        kv.delete(pairKey(previous));
      }
      if (kv.get(pairKey(code)) !== undefined) {
        return false;
      }
      const row: PairRow = {
        deviceId,
        expiresAt: now + PAIR_CODE_TTL_SECONDS * 1000,
        probes: 0,
      };
      kv.put(pairKey(code), row);
      kv.put(ownerKey(deviceId), code);
      return true;
    });
  }

  private redeem(code: string): Redemption {
    return this.ctx.storage.transactionSync(() => {
      const kv = this.ctx.storage.kv;
      const now = Date.now();
      const budget = this.refill(kv, now);
      // Over budget is answered before the row is read, so a throttled guess
      // carries no more information than a wrong one.
      if (budget.tokens < 1) {
        return { status: "rejected" };
      }

      const row = kv.get<PairRow>(pairKey(code));
      if (row === undefined) {
        this.spend(kv, budget, now);
        return { status: "rejected" };
      }

      this.spend(kv, budget, now);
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

  private drop(kv: SyncKvStorage, deviceId: string, code: string): void {
    kv.delete(pairKey(code));
    const owner = kv.get<string>(ownerKey(deviceId));
    if (owner === code) {
      kv.delete(ownerKey(deviceId));
    }
  }

  private refill(kv: SyncKvStorage, now: number): BudgetRow {
    const stored = kv.get<BudgetRow>(BUDGET_KEY);
    if (stored === undefined) {
      return { tokens: REDEEM_MISS_BUDGET, updatedAt: now };
    }
    const elapsed = Math.max(0, now - stored.updatedAt) / 1000;
    return {
      tokens: Math.min(REDEEM_MISS_BUDGET, stored.tokens + elapsed * REDEEM_MISS_REFILL_PER_SECOND),
      updatedAt: stored.updatedAt,
    };
  }

  private spend(kv: SyncKvStorage, budget: BudgetRow, now: number): void {
    kv.put<BudgetRow>(BUDGET_KEY, { tokens: budget.tokens - 1, updatedAt: now });
  }

  private sweep(kv: SyncKvStorage, now: number): void {
    for (const [key, row] of kv.list<PairRow>({ prefix: "pair:" })) {
      if (row === null || typeof row !== "object" || row.expiresAt <= now) {
        kv.delete(key);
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
