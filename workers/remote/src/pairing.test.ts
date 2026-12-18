import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import worker, { type Env } from "./worker";
import {
  PAIR_CODE_DRAW_LIMIT,
  PAIR_CODE_MAX_PROBES,
  PAIR_CODE_SPACE,
  PAIR_CODE_TTL_SECONDS,
  PairLedger,
  REDEEM_MISS_BUDGET,
  REDEEM_MISS_REFILL_PER_SECOND,
  pairCodeFromDraw,
  randomPairCode,
} from "./pairing";

const ORIGIN = "https://relay.example.test";
const START = 1_765_000_000_000;

const tick = () => Promise.resolve();

/** Models the platform split the fix depends on: the synchronous KV API is only
 *  reachable inside transactionSync, while the asynchronous API interleaves
 *  between awaits exactly like the eventual-consistent KV it replaces. */
class FakeLedgerState {
  readonly rows = new Map<string, unknown>();
  private open = false;

  readonly storage = {
    kv: {
      get: <T>(key: string): T | undefined => {
        this.guard();
        return this.rows.get(key) as T | undefined;
      },
      put: <T>(key: string, value: T): void => {
        this.guard();
        this.rows.set(key, structuredClone(value) as T);
      },
      delete: (key: string): boolean => {
        this.guard();
        return this.rows.delete(key);
      },
      list: <T>(options?: { prefix?: string }): Iterable<[string, T]> => {
        this.guard();
        const prefix = options?.prefix ?? "";
        return [...this.rows.entries()]
          .filter(([key]) => key.startsWith(prefix))
          .sort(([left], [right]) => (left < right ? -1 : 1)) as Iterable<[string, T]>;
      },
    },
    transactionSync: <T>(closure: () => T): T => {
      if (this.open) {
        throw new Error("nested transaction");
      }
      this.open = true;
      try {
        return closure();
      } finally {
        this.open = false;
      }
    },
    get: async (key: string): Promise<unknown> => {
      await tick();
      return this.rows.get(key);
    },
    put: async (key: string, value: unknown): Promise<void> => {
      await tick();
      this.rows.set(key, structuredClone(value));
    },
    delete: async (key: string): Promise<boolean> => {
      await tick();
      return this.rows.delete(key);
    },
  };

  private guard(): void {
    if (!this.open) {
      throw new Error("synchronous storage access outside transactionSync");
    }
  }
}

class FakeLedgerNamespace {
  readonly states = new Map<string, FakeLedgerState>();

  idFromName(name: string): string {
    return name;
  }

  get(id: string): { fetch: (request: Request) => Promise<Response> } {
    const state = this.states.get(id) ?? new FakeLedgerState();
    this.states.set(id, state);
    const ledger = new PairLedger(state as unknown as DurableObjectState);
    return { fetch: (request: Request) => ledger.fetch(request) };
  }

  budget(id = "ledger"): { tokens: number; updatedAt: number } {
    return (this.states.get(id)?.rows.get("budget") ?? { tokens: REDEEM_MISS_BUDGET, updatedAt: START }) as {
      tokens: number;
      updatedAt: number;
    };
  }

  liveCodes(): string[] {
    const state = this.states.get("ledger");
    if (state === undefined) {
      return [];
    }
    return [...state.rows.keys()].filter((key) => key.startsWith("pair:")).sort();
  }
}

class FakeKvNamespace {
  private readonly rows = new Map<string, { value: string; expiresAt: number }>();

  async get(key: string): Promise<string | null> {
    await tick();
    const row = this.rows.get(key);
    if (row === undefined || row.expiresAt <= Date.now()) {
      return null;
    }
    return row.value;
  }

  async put(key: string, value: string, options?: { expirationTtl?: number }): Promise<void> {
    await tick();
    const ttl = options?.expirationTtl ?? 0;
    this.rows.set(key, { value, expiresAt: ttl === 0 ? Number.MAX_SAFE_INTEGER : Date.now() + ttl * 1000 });
  }

  async delete(key: string): Promise<void> {
    await tick();
    this.rows.delete(key);
  }
}

function makeEnv(): { env: Env; ledger: FakeLedgerNamespace } {
  const ledger = new FakeLedgerNamespace();
  const env = {
    PAIRING: new FakeKvNamespace(),
    RELAY: ledger,
    PAIRS: ledger,
  } as unknown as Env;
  return { env, ledger };
}

const handler = worker.fetch as unknown as (
  request: Request,
  env: Env,
  ctx: { waitUntil(promise: Promise<unknown>): void },
) => Promise<Response>;

function call(env: Env, path: string, init?: RequestInit): Promise<Response> {
  return handler(new Request(`${ORIGIN}${path}`, init), env, { waitUntil: () => {} });
}

async function register(env: Env): Promise<{ deviceId: string; deviceCredential: string }> {
  const answer = await call(env, "/v1/devices", {
    method: "POST",
    body: JSON.stringify({ publicKey: "curve25519-public-key", capabilities: ["desktop"] }),
  });
  expect(answer.status).toBe(201);
  return (await answer.json()) as { deviceId: string; deviceCredential: string };
}

async function mint(env: Env, deviceId: string, credential: string): Promise<string> {
  const answer = await call(env, `/v1/devices/${deviceId}/pair`, {
    method: "POST",
    headers: { authorization: `Bearer ${credential}` },
  });
  expect(answer.status).toBe(200);
  return ((await answer.json()) as { code: string }).code;
}

function redeem(env: Env, code: string): Promise<Response> {
  return call(env, `/v1/pair/${code}`);
}

async function drain(env: Env, ledger: FakeLedgerNamespace): Promise<void> {
  for (let index = 0; index < REDEEM_MISS_BUDGET + 8; index += 1) {
    await redeem(env, String(300000 + index).padStart(6, "0"));
  }
  expect(ledger.budget().tokens).toBeLessThan(1);
}

async function shape(answer: Response): Promise<string> {
  return [answer.status, answer.headers.get("content-type"), answer.headers.get("cache-control"), await answer.text()].join("\n");
}

beforeEach(() => {
  vi.useFakeTimers({ now: START });
});

afterEach(() => {
  vi.useRealTimers();
});

describe("pairing code redemption throttle", () => {
  it("refuses a valid code once the failed-attempt budget is spent", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const live = await mint(env, deviceId, deviceCredential);

    expect((await redeem(env, live)).status).toBe(200);

    const second = await register(env);
    await drain(env, ledger);
    const held = await mint(env, second.deviceId, second.deviceCredential);
    expect((await redeem(env, held)).status).toBe(404);
  });

  it("destroys a code that is probed past its own budget", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    vi.advanceTimersByTime(PAIR_CODE_TTL_SECONDS * 1000);

    for (let probe = 0; probe < PAIR_CODE_MAX_PROBES - 1; probe += 1) {
      expect((await redeem(env, code)).status).toBe(404);
      expect(ledger.liveCodes()).toContain(`pair:${code}`);
    }
    expect((await redeem(env, code)).status).toBe(404);
    expect(ledger.liveCodes()).not.toContain(`pair:${code}`);
  });

  it("cannot be reset by minting a fresh pairing", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    await drain(env, ledger);

    const code = await mint(env, deviceId, deviceCredential);
    expect(ledger.budget().tokens).toBeLessThan(1);
    expect((await redeem(env, code)).status).toBe(404);
  });

  it("refills at a fixed rate rather than on the code's lifetime", async () => {
    const { env, ledger } = makeEnv();
    await drain(env, ledger);

    const seconds = REDEEM_MISS_BUDGET / REDEEM_MISS_REFILL_PER_SECOND / 2;
    vi.advanceTimersByTime(seconds * 1000);
    let charged = 0;
    let previous = ledger.budget().tokens;
    for (let index = 0; index < REDEEM_MISS_BUDGET; index += 1) {
      await redeem(env, String(400000 + index).padStart(6, "0"));
      const tokens = ledger.budget().tokens;
      if (tokens !== previous) {
        charged += 1;
        previous = tokens;
      }
    }
    expect(charged).toBe(seconds * REDEEM_MISS_REFILL_PER_SECOND);

    // Waiting out the whole TTL buys at most the budget's capacity, never more.
    vi.advanceTimersByTime(PAIR_CODE_TTL_SECONDS * 1000);
    const holder = await register(env);
    const code = await mint(env, holder.deviceId, holder.deviceCredential);
    expect((await redeem(env, code)).status).toBe(200);
    await drain(env, ledger);
    expect(ledger.budget().tokens).toBeLessThan(1);
  });

  it("mints at most one ticket when a code is redeemed concurrently", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);

    const answers = await Promise.all(Array.from({ length: 16 }, () => redeem(env, code)));
    const issued = answers.filter((answer) => answer.status === 200);
    expect(issued).toHaveLength(1);

    const tickets = new Set(
      await Promise.all(
        issued.map(async (answer) => ((await answer.json()) as { controlTicket: string }).controlTicket),
      ),
    );
    expect(tickets.size).toBe(1);
  });

  it("answers unknown, expired, and throttled redemption identically", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);

    const unknown = await shape(await redeem(env, "000001"));

    const expiring = await mint(env, deviceId, deviceCredential);
    vi.advanceTimersByTime(PAIR_CODE_TTL_SECONDS * 1000);
    const expired = await shape(await redeem(env, expiring));

    const revoked = await register(env);
    const orphan = await mint(env, revoked.deviceId, revoked.deviceCredential);
    await env.PAIRING.delete(`device:${revoked.deviceId}`);
    const orphaned = await shape(await redeem(env, orphan));

    await drain(env, ledger);
    const held = await mint(env, deviceId, deviceCredential);
    const throttled = await shape(await redeem(env, held));

    expect(expired).toBe(unknown);
    expect(orphaned).toBe(unknown);
    expect(throttled).toBe(unknown);
    expect(unknown).toContain("invalid_pair_code");
  });

  it("consumes the code and the device index exactly once", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    expect(ledger.liveCodes()).toEqual([`pair:${code}`]);

    expect((await redeem(env, code)).status).toBe(200);
    expect(ledger.liveCodes()).toEqual([]);
    expect((await redeem(env, code)).status).toBe(404);
  });
});

describe("pairing code sampling", () => {
  // A 32-bit xorshift keeps the distribution tests reproducible; the boundary
  // and rejection-count assertions below are what the biased draw fails on.
  function draws(count: number): Uint32Array {
    const out = new Uint32Array(count);
    let state = 0x9e3779b9;
    for (let index = 0; index < count; index += 1) {
      state ^= state << 13;
      state ^= state >>> 17;
      state ^= state << 5;
      out[index] = state >>> 0;
    }
    return out;
  }

  function rejectionCutoff(): number | null {
    let low = 0;
    let high = 2 ** 32;
    if (pairCodeFromDraw(high - 1) !== null) {
      return null;
    }
    while (low < high) {
      const middle = Math.floor((low + high) / 2);
      if (pairCodeFromDraw(middle) === null) {
        high = middle;
      } else {
        low = middle + 1;
      }
    }
    return low;
  }

  it("discards the partial tail of the draw space", () => {
    const cutoff = rejectionCutoff();
    expect(cutoff).not.toBeNull();
    expect(cutoff! % PAIR_CODE_SPACE).toBe(0);
    expect(cutoff).toBe(PAIR_CODE_DRAW_LIMIT);
    expect(pairCodeFromDraw(2 ** 32 - 1)).toBeNull();
  });

  it("rejects the expected share of draws and spreads the rest evenly", () => {
    const samples = draws(400_000);
    const buckets = new Array<number>(10).fill(0);
    let rejected = 0;
    for (const draw of samples) {
      const code = pairCodeFromDraw(draw);
      if (code === null) {
        rejected += 1;
        continue;
      }
      const bucket = Math.floor(Number(code) / (PAIR_CODE_SPACE / 10));
      buckets[bucket] = (buckets[bucket] ?? 0) + 1;
    }

    // (2^32 - 4_294_000_000) / 2^32 = 2.2521e-4, so 90 of 400k, within five sigma.
    expect(rejected).toBeGreaterThanOrEqual(42);
    expect(rejected).toBeLessThanOrEqual(138);

    const kept = samples.length - rejected;
    const expected = kept / buckets.length;
    const chiSquare = buckets.reduce((sum, count) => sum + (count - expected) ** 2 / expected, 0);
    expect(chiSquare).toBeLessThan(27.88);
  });

  it("keeps the six digit display, leading zeros included", () => {
    expect(pairCodeFromDraw(0)).toBe("000000");
    expect(pairCodeFromDraw(PAIR_CODE_DRAW_LIMIT - 1)).toBe("999999");
    const seen = new Set<string>();
    for (let index = 0; index < 20_000; index += 1) {
      const code = randomPairCode();
      expect(code).toMatch(/^\d{6}$/);
      seen.add(code!);
    }
    expect(seen.size).toBeGreaterThan(19_500);
  });
});
