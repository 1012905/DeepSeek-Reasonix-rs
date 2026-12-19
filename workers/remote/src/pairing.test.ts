import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import worker, {
  DEVICE_PROVISIONAL_TTL_SECONDS,
  MAX_CAPABILITIES,
  MAX_PUBLIC_KEY_LENGTH,
  type Env,
} from "./worker";
import {
  GLOBAL_RETRY_AFTER_CAP_SECONDS,
  MISS_GLOBAL_BUDGET,
  PAIR_CODE_DRAW_LIMIT,
  PAIR_CODE_MAX_PROBES,
  PAIR_CODE_SPACE,
  PAIR_CODE_TTL_SECONDS,
  PairLedger,
  SOURCE_MISS_BUDGET,
  SOURCE_MISS_REFILL_PER_SECOND,
  SOURCE_SHARDS,
  SOURCE_SHARD_MAX,
  SWEEP_LIMIT,
  UNKNOWN_SOURCE,
  pairCodeFromDraw,
  randomPairCode,
  shardKey,
} from "./pairing";

const ORIGIN = "https://relay.example.test";
const START = 1_765_000_000_000;
const HOME = "198.51.100.9";

const tick = () => Promise.resolve();

/** Models the platform split the fix depends on: the synchronous KV API is only
 *  reachable inside transactionSync, while the asynchronous API interleaves
 *  between awaits exactly like the eventual-consistent KV it replaces. */
class FakeLedgerState {
  readonly rows = new Map<string, unknown>();
  /** Rows materialised by `list`, so a page that ignores its limit is visible. */
  listed = 0;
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
      list: <T>(options?: {
        prefix?: string;
        limit?: number;
        start?: string;
        startAfter?: string;
      }): Iterable<[string, T]> => {
        this.guard();
        const prefix = options?.prefix ?? "";
        let entries = [...this.rows.entries()]
          .filter(([key]) => key.startsWith(prefix))
          .sort(([left], [right]) => (left < right ? -1 : 1));
        if (typeof options?.start === "string") {
          entries = entries.filter(([key]) => key >= options.start!);
        }
        if (typeof options?.startAfter === "string") {
          entries = entries.filter(([key]) => key > options.startAfter!);
        }
        // No limit means the whole dataset, which is what the storage docs warn about.
        const taken = typeof options?.limit === "number" ? entries.slice(0, options.limit) : entries;
        this.listed += taken.length;
        return taken as Iterable<[string, T]>;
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

  /** Reads the committed bucket state the way an operator would: out of the row,
   *  not out of the answer, so a response cannot be made honest by itself. */
  row<T = unknown>(key: string): T | undefined {
    return this.states.get("ledger")?.rows.get(key) as T | undefined;
  }

  globalTokens(): number {
    return this.row<{ tokens: number }>("budget")?.tokens ?? MISS_GLOBAL_BUDGET;
  }

  /** Stands a long stored history in without paying a mint per row, so a test can
   *  ask what one mint costs the ledger rather than what it returns. */
  seed(rows: Record<string, unknown>): void {
    const state = this.states.get("ledger") ?? new FakeLedgerState();
    this.states.set("ledger", state);
    for (const [key, value] of Object.entries(rows)) {
      state.rows.set(key, value);
    }
  }

  listed(): number {
    return [...this.states.values()].reduce((sum, state) => sum + state.listed, 0);
  }

  /** Buckets are spread over 32 shard rows, so an assertion reads the table by
   *  merging them rather than by naming one key. */
  sourceRows(): Record<string, { tokens: number; updatedAt: number }> {
    const state = this.states.get("ledger");
    if (state === undefined) {
      return {};
    }
    const merged: Record<string, { tokens: number; updatedAt: number }> = {};
    for (const [key, row] of state.rows) {
      if (key.startsWith("sources:")) {
        Object.assign(merged, row as Record<string, { tokens: number; updatedAt: number }>);
      }
    }
    return merged;
  }

  sourceTokens(ip: string): number {
    return this.sourceRows()[ip]?.tokens ?? SOURCE_MISS_BUDGET;
  }

  sourceCount(): number {
    return Object.keys(this.sourceRows()).length;
  }

  keys(id = "ledger"): string[] {
    return [...(this.states.get(id)?.rows.keys() ?? [])].sort();
  }

  liveCodes(): string[] {
    return this.keys().filter((key) => key.startsWith("pair:"));
  }

  owners(): string[] {
    return this.keys().filter((key) => key.startsWith("owner:"));
  }

  /** The ledger's own rows, ids stripped, so an assertion reads as the pairing
   *  state rather than as key strings. */
  rows(): string[] {
    return this.keys()
      .filter((key) => !key.startsWith("budget") && !key.startsWith("sources") && !key.startsWith("sweep"))
      .map((key) => key.slice(key.indexOf(":") + 1))
      .sort();
  }
}

class FakeKvNamespace {
  private readonly rows = new Map<string, { value: string; expiresAt: number }>();

  /** Models a KV outage on the ticket write alone, which is the step that follows the
   *  consume and therefore the only one that can spend a code without delivering a ticket. */
  failTicketWrites = false;

  /** Models a KV outage on the device-row write alone, which is the step that follows the
   *  ticket: nothing can be undone there without taking a working ticket back. */
  failDeviceWrites = false;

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
    if (this.failTicketWrites && key.startsWith("ticket:")) {
      throw new Error("pairing namespace write failed");
    }
    if (this.failDeviceWrites && key.startsWith("device:")) {
      throw new Error("pairing namespace write failed");
    }
    const ttl = options?.expirationTtl ?? 0;
    this.rows.set(key, { value, expiresAt: ttl === 0 ? Number.MAX_SAFE_INTEGER : Date.now() + ttl * 1000 });
  }

  async delete(key: string): Promise<void> {
    await tick();
    this.rows.delete(key);
  }

  /** Keys KV still holds under a prefix, expiry applied, so a test counts stored rows
   *  rather than writes. */
  liveKeys(prefix: string): string[] {
    const now = Date.now();
    return [...this.rows.entries()]
      .filter(([key, row]) => key.startsWith(prefix) && row.expiresAt > now)
      .map(([key]) => key);
  }
}

async function storedKeys(env: Env, prefix: string): Promise<string[]> {
  await tick();
  return (env.PAIRING as unknown as FakeKvNamespace).liveKeys(prefix);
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

/** Sets the field the platform owns. `cf-connecting-ip` is a header a client writes,
 *  so the worker's source must come from `request.cf`, and `null` models its absence. */
function withCf(request: Request, ip: string | null): Request {
  if (ip !== null) {
    (request as unknown as { cf: { connectingIp: string } }).cf = { connectingIp: ip };
  }
  return request;
}

function call(env: Env, path: string, init?: RequestInit, ip = HOME): Promise<Response> {
  return handler(withCf(new Request(`${ORIGIN}${path}`, init), ip), env, { waitUntil: () => {} });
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

function redeem(env: Env, code: string, ip = HOME): Promise<Response> {
  return call(env, `/v1/pair/${code}`, undefined, ip);
}

/** A redemption whose transport is spelled out: `ip` null means the platform named no
 *  address at all, and `init` lets a test forge the header the worker must ignore. */
function redeemWith(env: Env, code: string, init: RequestInit, ip: string | null): Promise<Response> {
  return handler(withCf(new Request(`${ORIGIN}/v1/pair/${code}`, init), ip), env, { waitUntil: () => {} });
}

/** Guesses that name no live code, from one address, without touching the clock. */
async function exhaustSource(env: Env, first: number, count = SOURCE_MISS_BUDGET, ip = HOME): Promise<void> {
  for (let index = 0; index < count; index += 1) {
    const answer = await redeem(env, String(first + index).padStart(6, "0"), ip);
    expect(answer.status).toBe(404);
  }
}

/** Drains the shared budget through distinct addresses, so no per-address bucket
 *  is what stops the flood. */
async function exhaustGlobal(env: Env, ledger: FakeLedgerNamespace): Promise<void> {
  let sprayed = 0;
  outer: for (let address = 0; address < 40; address += 1) {
    for (let index = 0; index < SOURCE_MISS_BUDGET; index += 1) {
      sprayed += 1;
      const answer = await redeem(env, String(600000 + sprayed).padStart(6, "0"), `203.0.113.${address}`);
      if (answer.status === 429) {
        break outer;
      }
    }
  }
  expect(sprayed).toBeLessThanOrEqual(MISS_GLOBAL_BUDGET + 1);
  expect(ledger.globalTokens()).toBeLessThan(1);
}

function shape(answer: Response): Promise<string> {
  return Promise.all([
    Promise.resolve(String(answer.status)),
    Promise.resolve(answer.headers.get("cache-control")),
    answer.text(),
  ]).then(([status, cache, body]) => `${status}\n${cache}\n${body}`);
}

beforeEach(() => {
  vi.useFakeTimers({ now: START });
});

afterEach(() => {
  vi.useRealTimers();
});

describe("pairing code redemption throttle", () => {
  it("answers a drained address with a retryable delay, not a refusal of the code", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    await exhaustSource(env, 100);

    const held = await mint(env, deviceId, deviceCredential);
    const throttled = await redeem(env, held);
    expect(throttled.status).toBe(429);
    expect(throttled.headers.get("retry-after")).toBe("10");
    expect(ledger.sourceTokens(HOME)).toBeCloseTo(0);

    vi.advanceTimersByTime(10_000);
    expect((await redeem(env, held)).status).toBe(200);
  });

  it("leaves an untouched address pairing normally while another is spent", async () => {
    const { env } = makeEnv();
    const neighbour = await register(env);
    await exhaustSource(env, 100, SOURCE_MISS_BUDGET, "203.0.113.7");

    const code = await mint(env, neighbour.deviceId, neighbour.deviceCredential);
    expect((await redeem(env, code)).status).toBe(200);
    expect((await redeem(env, "000001", "203.0.113.7")).status).toBe(429);
  });

  it("cannot be reset by minting a fresh pairing", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    await exhaustSource(env, 100);

    const code = await mint(env, deviceId, deviceCredential);
    expect(ledger.sourceTokens(HOME)).toBeCloseTo(0);
    expect((await redeem(env, code)).status).toBe(429);
  });

  it("refills at a fixed rate rather than on the code's lifetime", async () => {
    const { env, ledger } = makeEnv();
    await exhaustSource(env, 100);
    const quietSeconds = 100;
    vi.advanceTimersByTime(quietSeconds * 1000);

    let charged = 0;
    for (let index = 0; index < SOURCE_MISS_BUDGET; index += 1) {
      const answer = await redeem(env, String(400000 + index).padStart(6, "0"));
      if (answer.status === 404) {
        charged += 1;
      } else {
        expect(answer.status).toBe(429);
      }
    }
    expect(charged).toBe(quietSeconds * SOURCE_MISS_REFILL_PER_SECOND);
    expect(ledger.sourceTokens(HOME)).toBeCloseTo(0);
  });

  it("clears a spent backstop within its own advertised wait once the flood stops", async () => {
    const { env, ledger } = makeEnv();
    const holder = await register(env);
    await exhaustGlobal(env, ledger);

    const code = await mint(env, holder.deviceId, holder.deviceCredential);
    const throttled = await redeem(env, code, "192.0.2.200");
    expect(throttled.status).toBe(429);
    const retryAfter = Number(throttled.headers.get("retry-after"));
    expect(retryAfter).toBeGreaterThanOrEqual(1);

    // What this leg shows is recovery from a flood that has already *stopped*: a bucket
    // drained to its floor with nothing banking debt behind it costs one token's refill.
    // That is not the attacker's cost, and calling it that is what the old name claimed —
    // the continuing flood, whose wait grows, is the next test.
    vi.advanceTimersByTime(retryAfter * 1000);
    expect((await redeem(env, code, "192.0.2.201")).status).toBe(200);
  });

  it("makes a flood that keeps going bank a wait it has to outlast", async () => {
    const { env, ledger } = makeEnv();
    const holder = await register(env);

    // Forty requests a second, every one from an address the ledger has never seen, so no
    // per-source bucket is what refuses: the backstop alone, and only its debt. The rate is what
    // makes the run short rather than the property weak — at 40/s against a 4/s refill the bucket
    // loses 0.9 tokens per request, so it crosses from capacity to the floor in about 265 of them,
    // and the surplus past that is what the debt floor is there to clamp.
    const FLOOD_PER_SECOND = 40;
    const FLOOD_SECONDS = 8;
    let widest = 0;
    for (let index = 0; index < FLOOD_PER_SECOND * FLOOD_SECONDS; index += 1) {
      const answer = await redeem(
        env,
        String(500_000 + index).padStart(6, "0"),
        `203.0.${Math.floor(index / 256)}.${index % 256}`,
      );
      expect([404, 429]).toContain(answer.status);
      if (answer.status === 429) {
        const wait = Number(answer.headers.get("retry-after"));
        expect(wait).toBeLessThanOrEqual(GLOBAL_RETRY_AFTER_CAP_SECONDS);
        widest = Math.max(widest, wait);
      }
      vi.advanceTimersByTime(1000 / FLOOD_PER_SECOND);
    }

    // (a) the wait leaves the one-second floor a floor-bound bucket can never pass, and
    // (b) it is capped rather than growing with the length of the flood.
    expect(widest).toBeGreaterThan(1);
    expect(widest).toBe(GLOBAL_RETRY_AFTER_CAP_SECONDS);
    expect(ledger.globalTokens()).toBeLessThan(1);
    expect(ledger.globalTokens()).toBeGreaterThanOrEqual(-MISS_GLOBAL_BUDGET);

    // (c) because the debt is floored, the honest wait after a flood that ran long enough to
    // bury the floor is the cap plus the tick it under-promises by — not a function of how long
    // the flood ran.
    const code = await mint(env, holder.deviceId, holder.deviceCredential);
    expect((await redeem(env, code, "198.51.100.4")).status).toBe(429);
    vi.advanceTimersByTime((GLOBAL_RETRY_AFTER_CAP_SECONDS + 1) * 1000);
    expect((await redeem(env, code, "198.51.100.5")).status).toBe(200);
  });

  it("gives a caller whose address the platform did not name one shared bucket", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);

    let admitted = 0;
    // Thirty-one attempts is all the bound needs; the window runs to forty, which stays inside
    // the backstop's own 120 so that what refuses here is provably the shared address bucket.
    for (let index = 0; index < SOURCE_MISS_BUDGET + 10; index += 1) {
      const answer = await redeemWith(env, String(200 + index).padStart(6, "0"), {}, null);
      expect([404, 429]).toContain(answer.status);
      if (answer.status === 404) {
        admitted += 1;
      }
    }

    // Unattributable is not unlimited: 30 misses, the per-address budget, spent by
    // everyone who arrives that way together rather than by each of them separately.
    expect(admitted).toBe(SOURCE_MISS_BUDGET);
    expect(ledger.sourceTokens(UNKNOWN_SOURCE)).toBeCloseTo(0);

    const held = await mint(env, deviceId, deviceCredential);
    const throttled = await redeemWith(env, held, {}, null);
    expect(throttled.status).toBe(429);
    expect(throttled.headers.get("retry-after")).toBe("10");
  });

  it("charges the platform's address, not the one a client puts in a header", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    await exhaustSource(env, 100);

    const held = await mint(env, deviceId, deviceCredential);
    const forged = await redeemWith(env, held, { headers: { "cf-connecting-ip": "203.0.113.77" } }, HOME);
    expect(forged.status).toBe(429);
    expect(ledger.sourceTokens("203.0.113.77")).toBeCloseTo(SOURCE_MISS_BUDGET);
    expect(ledger.sourceCount()).toBe(1);
  });

  it("lets a rotating source refill its bucket, which is what the backstop is for", async () => {
    const { env, ledger } = makeEnv();
    let admitted = 0;
    // One attempt past the capacity is what proves the cap, and thirty past it show it holding;
    // the surplus over that is requests the ledger refuses without learning anything new.
    for (let round = 0; round < MISS_GLOBAL_BUDGET + 30; round += 1) {
      const answer = await redeem(env, String(round).padStart(6, "0"), `203.0.113.${round}`);
      expect([404, 429]).toContain(answer.status);
      if (answer.status === 404) {
        admitted += 1;
      }
    }

    // A fresh address starts with a full bucket, so rotation buys guesses — but only
    // up to the ledger-wide refill, never one budget per address on top of it.
    expect(admitted).toBe(MISS_GLOBAL_BUDGET);
    expect(ledger.sourceCount()).toBe(MISS_GLOBAL_BUDGET);
    expect(ledger.sourceTokens("203.0.113.179")).toBeCloseTo(SOURCE_MISS_BUDGET);
  });

  it("leaves both buckets exactly where it found them when a redemption issues", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    expect((await redeem(env, "000001")).status).toBe(404);

    const held = ledger.globalTokens();
    const source = ledger.sourceTokens(HOME);
    expect((await redeem(env, code)).status).toBe(200);
    expect(ledger.globalTokens()).toBeCloseTo(held);
    expect(ledger.sourceTokens(HOME)).toBeCloseTo(source);
  });

  it("charges the ledger-wide budget as well as the address for a guess that misses", async () => {
    const { env, ledger } = makeEnv();
    expect((await redeem(env, "000001")).status).toBe(404);
    expect(ledger.globalTokens()).toBeCloseTo(MISS_GLOBAL_BUDGET - 1);
    expect(ledger.sourceTokens(HOME)).toBeCloseTo(SOURCE_MISS_BUDGET - 1);
  });

  it.each([
    ["a non-numeric token", { tokens: "12", updatedAt: START }],
    ["a missing token", { updatedAt: START }],
    ["a missing timestamp", { tokens: 0 }],
    ["a non-finite token", { tokens: NaN, updatedAt: START }],
    ["no row shape at all", "budget"],
  ])("repairs the backstop from %s instead of losing the cap to it", async (_label, poison) => {
    const { env, ledger } = makeEnv();
    ledger.seed({ budget: poison });

    // The first request lands on the unusable row. Read through, it yields NaN, which clears
    // both the `>= 1` and the `> 0` test, so the gate is skipped and NaN is written back.
    expect((await redeem(env, "000001", "203.0.20.0")).status).toBe(404);
    const repaired = ledger.row<{ tokens: unknown }>("budget");
    expect(typeof repaired?.tokens).toBe("number");
    expect(Number.isFinite(repaired!.tokens as number)).toBe(true);

    // And the cap is real again from that row onward, not permanently gone. The window runs
    // thirty attempts past the capacity it is checking, which is enough to show the bound holding
    // without the extra hundred and twenty that only re-measured it.
    let admitted = 1;
    for (let index = 1; index < MISS_GLOBAL_BUDGET + 30; index += 1) {
      const answer = await redeem(
        env,
        String(index).padStart(6, "0"),
        `203.0.${Math.floor(index / 256)}.${index % 256}`,
      );
      expect([404, 429]).toContain(answer.status);
      if (answer.status === 404) {
        admitted += 1;
      }
    }
    expect(admitted).toBe(MISS_GLOBAL_BUDGET);
  });

  it("repairs an unusable per-address bucket rather than latching NaN into the shard", async () => {
    const { env, ledger } = makeEnv();
    ledger.seed({
      [shardKey(HOME)]: {
        [HOME]: { tokens: NaN, updatedAt: START },
        neighbour: { tokens: NaN, updatedAt: START },
      },
    });

    expect((await redeem(env, "000001")).status).toBe(404);
    const held = ledger.sourceTokens(HOME);
    expect(Number.isFinite(held)).toBe(true);
    expect(held).toBeCloseTo(SOURCE_MISS_BUDGET - 1);

    // A poisoned sibling is not carried forward by the spread in `charge` either.
    expect(ledger.sourceRows().neighbour).toBeUndefined();
  });

  it.each([
    ["is not an object at all", null],
    ["has no fields", {}],
    ["has no expiry", { deviceId: "holder" }],
    ["has no device", { expiresAt: START + PAIR_CODE_TTL_SECONDS * 1000 }],
    ["has a string expiry", { deviceId: "holder", expiresAt: "253402300799000" }],
    ["has a non-finite probe count", { deviceId: "holder", expiresAt: START + PAIR_CODE_TTL_SECONDS * 1000, probes: NaN }],
    ["has a string probe count", { deviceId: "holder", expiresAt: START + PAIR_CODE_TTL_SECONDS * 1000, probes: "2" }],
    ["names a device no mint could reserve", { deviceId: "ho lder", expiresAt: START + PAIR_CODE_TTL_SECONDS * 1000, probes: 0 }],
  ])("reads a pairing row whose shape %s as the unknown code it is", async (_label, poison) => {
    const { env, ledger } = makeEnv();
    const unknown = await shape(await redeem(env, "000001"));
    const source = ledger.sourceTokens(HOME);
    const global = ledger.globalTokens();
    const code = "654321";
    ledger.seed({ [`pair:${code}`]: poison });

    // Byte for byte the unknown code's answer. A row this class could not have written must not
    // describe itself, and a throw inside the transaction must not reach the caller either.
    expect(await shape(await redeem(env, code)), _label).toBe(unknown);

    // Charged exactly like the miss it was. Read straight through, the `null` row threw and the
    // rollback took the charge with it, and a live row that named no device was destroyed on the
    // issuing path, which never charges.
    expect(ledger.sourceTokens(HOME), _label).toBeCloseTo(source - 1);
    expect(ledger.globalTokens(), _label).toBeCloseTo(global - 1);

    // Left as found: no non-finite probe count is persisted, and no `drop` spends the code on an
    // identity the row does not carry. The next mint's sweep reaps it on expiry instead.
    expect(ledger.row(`pair:${code}`), _label).toEqual(poison);
    expect(ledger.liveCodes(), _label).toContain(`pair:${code}`);

    // And meeting a corrupt row does not stop the ledger serving an honest pairing.
    const holder = await register(env);
    const held = await mint(env, holder.deviceId, holder.deviceCredential);
    expect((await redeem(env, held)).status).toBe(200);
  });

  it("charges a probe that hits a stale code, not only one that misses it", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    vi.advanceTimersByTime(PAIR_CODE_TTL_SECONDS * 1000);

    for (let probe = 0; probe < PAIR_CODE_MAX_PROBES; probe += 1) {
      expect((await redeem(env, code)).status).toBe(404);
    }
    expect(ledger.sourceTokens(HOME)).toBeCloseTo(SOURCE_MISS_BUDGET - PAIR_CODE_MAX_PROBES);
    expect(ledger.globalTokens()).toBeCloseTo(MISS_GLOBAL_BUDGET - PAIR_CODE_MAX_PROBES);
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

  it("answers unknown, expired, and revoked-device redemption identically", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);

    const unknown = await shape(await redeem(env, "000001"));

    const expiring = await mint(env, deviceId, deviceCredential);
    vi.advanceTimersByTime(PAIR_CODE_TTL_SECONDS * 1000);
    const expired = await shape(await redeem(env, expiring));

    const revoked = await register(env);
    const orphan = await mint(env, revoked.deviceId, revoked.deviceCredential);
    await env.PAIRING.delete(`device:${revoked.deviceId}`);
    const orphaned = await shape(await redeem(env, orphan));

    expect(expired).toBe(unknown);
    expect(orphaned).toBe(unknown);
    expect(unknown).toContain("invalid_pair_code");
  });

  it("answers a malformed code with the exact bytes of a code that is simply unknown", async () => {
    const { env } = makeEnv();
    await register(env);
    const unknown = await shape(await redeem(env, "000001"));

    for (const raw of ["12345", "1234567", "abcdef", "12-45", "12.45", "000001 ", "123456/extra"]) {
      const answer = await handler(
        withCf(new Request(`${ORIGIN}/v1/pair/${encodeURIComponent(raw)}`), HOME),
        env,
        { waitUntil: () => {} },
      );
      expect(await shape(answer), raw).toBe(unknown);
    }
  });

  it("does not tell a throttled code from another throttled code", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    await exhaustSource(env, 100);

    const live = await mint(env, deviceId, deviceCredential);
    expect(await shape(await redeem(env, live))).toBe(await shape(await redeem(env, "000002")));
  });

  it("consumes the code and the device index exactly once", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    expect(ledger.liveCodes()).toEqual([`pair:${code}`]);
    expect(ledger.owners()).toEqual([`owner:${deviceId}`]);

    expect((await redeem(env, code)).status).toBe(200);
    expect(ledger.liveCodes()).toEqual([]);
    expect(ledger.owners()).toEqual([]);
    expect((await redeem(env, code)).status).toBe(404);
  });

  it("sweeps abandoned rows once their lifetime ends", async () => {
    const { env, ledger } = makeEnv();
    const abandoned = await register(env);
    const code = await mint(env, abandoned.deviceId, abandoned.deviceCredential);
    expect(ledger.keys()).toEqual([`owner:${abandoned.deviceId}`, `pair:${code}`]);

    vi.advanceTimersByTime(200_000);
    const holder = await register(env);
    const held = await mint(env, holder.deviceId, holder.deviceCredential);
    expect(ledger.rows()).toEqual([abandoned.deviceId, code, holder.deviceId, held].sort());

    // The abandoned pair and its device index both age out; the live pair does not.
    vi.advanceTimersByTime(100_001);
    const third = await register(env);
    const now = await mint(env, third.deviceId, third.deviceCredential);
    expect(ledger.rows()).toEqual([held, holder.deviceId, now, third.deviceId].sort());
  });

  it("does not let a long stored history set the price of a mint", async () => {
    const { env, ledger } = makeEnv();
    const holder = await register(env);
    const history: Record<string, unknown> = {};
    for (let row = 0; row < 2000; row += 1) {
      // Seven digits, so a minted code can never collide with it, and `pair:`
      // prefixed, so the sweep still has to page over all 4,000 rows.
      const stale = String(1_000_000 + row);
      history[`pair:${stale}`] = { deviceId: `old${row}`, expiresAt: START - 1000 };
      history[`owner:old${row}`] = { code: stale, expiresAt: START - 1000 };
    }
    ledger.seed(history);
    const listed = ledger.listed();

    await mint(env, holder.deviceId, holder.deviceCredential);
    expect(ledger.listed() - listed).toBeLessThanOrEqual(2 * SWEEP_LIMIT);
    expect(ledger.row<string>("sweep:pair")).toBeTypeOf("string");
    const rowsAfterOne = ledger.rows().length;

    // The cursor resumes the reaping rather than abandoning it, at the same bounded price.
    await mint(env, holder.deviceId, holder.deviceCredential);
    expect(ledger.listed() - listed).toBeLessThanOrEqual(4 * SWEEP_LIMIT);
    expect(rowsAfterOne - ledger.rows().length).toBe(2 * SWEEP_LIMIT);
  });

  it("fails closed when the ledger binding is not there at all", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const broken = { ...env, PAIRS: undefined } as unknown as Env;

    expect((await redeem(broken, "123456")).status).toBe(404);
    const mint = await call(broken, `/v1/devices/${deviceId}/pair`, {
      method: "POST",
      headers: { authorization: `Bearer ${deviceCredential}` },
    });
    expect(mint.status).toBe(503);
  });

  it("bounds the ledger's source table however many addresses arrive", async () => {
    const { env, ledger } = makeEnv();

    // The ceiling is one row per shard entry, so a test that names it has to fill a row. Volume
    // alone does not: the loop this replaces sprayed 1,200 addresses, the backstop drained after
    // 120 of them and refused the rest before any of them reached the table, and the widest shard
    // held 6 entries against a cap of 16 — `pruneShard` never ran, and 120 <= 512 passed without
    // it. Which address arrives is the attacker's choice and `shardKey` is a public function of
    // it, so concentrating arrivals in one shard is the worst case the layout has to hold, and
    // twenty colliding requests bound it as well as twenty thousand would.
    const shard = shardKey("203.0.100.0");
    const crowd: string[] = [];
    for (let index = 0; crowd.length < SOURCE_SHARD_MAX + 4 && index < 100_000; index += 1) {
      const address = `203.1.${index >> 8}.${index & 0xff}`;
      if (shardKey(address) === shard) {
        crowd.push(address);
      }
    }
    expect(crowd).toHaveLength(SOURCE_SHARD_MAX + 4);

    // A second apart, so which entries are the idlest is a fact about the row rather than about
    // the stability of a sort over equal timestamps.
    for (const address of crowd) {
      expect((await redeem(env, "000001", address)).status).toBe(404);
      vi.advanceTimersByTime(1000);
    }

    const held = ledger.row<Record<string, unknown>>(shard);
    expect(Object.keys(held ?? {})).toHaveLength(SOURCE_SHARD_MAX);
    for (const address of crowd.slice(0, 4)) {
      expect(held?.[address], `${address} was the idlest, so it should have been reaped`).toBeUndefined();
    }
    for (const address of crowd.slice(4)) {
      expect(held?.[address], `${address} should have survived the prune`).toBeDefined();
    }
    expect(ledger.sourceCount()).toBeLessThanOrEqual(SOURCE_SHARDS * SOURCE_SHARD_MAX);
  });
});

describe("redemption delivery", () => {
  it("gives the code back rather than burning it when the ticket write fails", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    const kv = env.PAIRING as unknown as FakeKvNamespace;

    kv.failTicketWrites = true;
    const failed = await redeem(env, code);
    expect(failed.status).toBe(503);

    // Undone rather than half-consumed: the rows the consume destroyed are back, no ticket
    // is readable, and the answer carries no ticket the caller cannot use.
    expect(ledger.liveCodes()).toEqual([`pair:${code}`]);
    expect(ledger.owners()).toEqual([`owner:${deviceId}`]);
    expect((await storedKeys(env, "ticket:")).length).toBe(0);
    expect(Object.keys(await failed.json())).not.toContain("controlTicket");

    kv.failTicketWrites = false;
    expect((await redeem(env, code)).status).toBe(200);
  });

  it("hands over the ticket it minted when the durability write fails", async () => {
    const { env, ledger } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const code = await mint(env, deviceId, deviceCredential);
    const kv = env.PAIRING as unknown as FakeKvNamespace;

    // 426 means this ticket resolved and stopped at the upgrade check it cannot pass here;
    // 401 would mean the redemption had not made the ticket usable, so pin that first.
    expect((await call(env, "/v1/sessions/connect?ticket=not-a-ticket")).status).toBe(401);

    kv.failDeviceWrites = true;
    const answer = await redeem(env, code);
    expect(answer.status).toBe(200);
    const body = (await answer.json()) as { deviceId: string; controlTicket: string };
    expect(body.deviceId).toBe(deviceId);
    expect(body.controlTicket).toMatch(/^[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+\.[A-Za-z0-9_-]+$/);
    expect((await call(env, `/v1/sessions/connect?ticket=${encodeURIComponent(body.controlTicket)}`)).status).toBe(
      426,
    );

    // Not undone: the caller holds a working ticket, so the code stays spent and cannot be
    // handed to a second redemption.
    expect(ledger.liveCodes()).toEqual([]);
    expect(ledger.owners()).toEqual([]);

    // What the failure costs is the proof alone. The row is still readable, and still on the
    // expiry registration set, so it ages out instead of persisting on a pairing that never
    // recorded — which is the trade the guarded write makes, stated where it can be checked.
    expect(await env.PAIRING.get(`device:${deviceId}`)).not.toBeNull();
    vi.advanceTimersByTime(DEVICE_PROVISIONAL_TTL_SECONDS * 1000);
    expect(await env.PAIRING.get(`device:${deviceId}`)).toBeNull();
  });
});

describe("device record lifetime", () => {
  it("reaps a registration that was never paired and keeps one that was", async () => {
    const { env } = makeEnv();
    const abandoned = await register(env);
    const paired = await register(env);
    const code = await mint(env, paired.deviceId, paired.deviceCredential);
    expect((await redeem(env, code)).status).toBe(200);

    expect(await env.PAIRING.get(`device:${abandoned.deviceId}`)).not.toBeNull();
    vi.advanceTimersByTime(DEVICE_PROVISIONAL_TTL_SECONDS * 1000);
    expect(await env.PAIRING.get(`device:${abandoned.deviceId}`)).toBeNull();
    expect(await env.PAIRING.get(`device:${paired.deviceId}`)).not.toBeNull();
  });

  it("bounds the rows a bulk registration leaves behind", async () => {
    const { env } = makeEnv();
    for (let index = 0; index < 40; index += 1) {
      await register(env);
    }
    const keys = await storedKeys(env, "device:");
    expect(keys.length).toBe(40);

    vi.advanceTimersByTime(DEVICE_PROVISIONAL_TTL_SECONDS * 1000);
    expect((await storedKeys(env, "device:")).length).toBe(0);
  });

  it("keeps a rotated credential past the provisional window", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const rotated = await call(env, `/v1/devices/${deviceId}/rotate`, {
      method: "POST",
      headers: { authorization: `Bearer ${deviceCredential}` },
    });
    expect(rotated.status).toBe(200);
    const { deviceCredential: next } = (await rotated.json()) as { deviceCredential: string };

    vi.advanceTimersByTime(DEVICE_PROVISIONAL_TTL_SECONDS * 1000);
    const mint = await call(env, `/v1/devices/${deviceId}/pair`, {
      method: "POST",
      headers: { authorization: `Bearer ${next}` },
    });
    expect(mint.status).toBe(200);
  });
});

/** Every shape below is one bend of a row this worker actually wrote, with the digest that real
 *  credential produces left in place, so the only thing an answer can be reacting to is the shape.
 *  A bare string or array stands for a row whose JSON parsed to something that is not a record. */
const devicePoisons: Array<[string, (row: Record<string, unknown>) => unknown]> = [
  ["has no credential hash", (row) => { delete row.credentialHash; return row; }],
  ["has no public key", (row) => { delete row.publicKey; return row; }],
  ["has no capabilities", (row) => { delete row.capabilities; return row; }],
  ["has no created timestamp", (row) => { delete row.createdAt; return row; }],
  ["has a created timestamp that is not a number", (row) => ({ ...row, createdAt: String(START) })],
  ["has an empty public key", (row) => ({ ...row, publicKey: "" })],
  ["has a public key past the bound registration admits", (row) => ({ ...row, publicKey: "k".repeat(MAX_PUBLIC_KEY_LENGTH + 1) })],
  ["carries more capabilities than registration admits", (row) => ({ ...row, capabilities: new Array(MAX_CAPABILITIES + 1).fill("desktop") })],
  ["is a bare string rather than a record", () => "device"],
  ["is an array rather than a record", (row) => [row]],
];

/** Reads back the row `registerDevice` wrote, so a case bends a real one instead of inventing one. */
async function honestDeviceRow(env: Env, deviceId: string): Promise<Record<string, unknown>> {
  return JSON.parse((await env.PAIRING.get(`device:${deviceId}`)) ?? "{}") as Record<string, unknown>;
}

/** Writes `value` over a live device's row and returns the exact bytes planted, so the assertion
 *  that the row was left alone is a byte comparison rather than a deep-equal of a new object. */
async function poisonDevice(env: Env, deviceId: string, value: unknown): Promise<string> {
  const raw = JSON.stringify(value);
  await env.PAIRING.put(`device:${deviceId}`, raw);
  return raw;
}

function credentialFor(secret: string, method = "POST"): RequestInit {
  return { method, headers: { authorization: `Bearer ${secret}` } };
}

describe("device record shape", () => {
  it.each(devicePoisons)(
    "reads a device row whose shape %s as the device that is not paired",
    async (_label, plant) => {
      const { env, ledger } = makeEnv();
      const { deviceId, deviceCredential } = await register(env);
      const honest = await honestDeviceRow(env, deviceId);

      // Byte for byte what the worker already answers for a device it cannot find. No new status
      // code is invented here: an unusable row is refused as the absent device it must read as.
      const unpaired = await shape(
        await call(env, "/v1/devices/nobody/pair", credentialFor("not-a-credential")),
      );
      const planted = await poisonDevice(env, deviceId, plant(structuredClone(honest)));

      expect(
        await shape(await call(env, `/v1/devices/${deviceId}/pair`, credentialFor(deviceCredential))),
        _label,
      ).toBe(unpaired);

      // Charged nothing. The pairing buckets meter guesses at a six-digit code, and a row this
      // read cannot describe is not such a guess: the device never reaches the ledger at all.
      expect(ledger.sourceTokens(HOME), _label).toBe(SOURCE_MISS_BUDGET);
      expect(ledger.globalTokens(), _label).toBe(MISS_GLOBAL_BUDGET);

      // Left as found. Read straight through, a row that authenticates on a hole has that hole
      // written forward by `rotate`, and a row that throws leaves itself standing behind the 500.
      expect(await env.PAIRING.get(`device:${deviceId}`), _label).toBe(planted);

      // And the refusal is about the shape alone: put the honest row back and the same credential
      // pairs, so the hardened read cannot lock a real device out of its own record.
      await poisonDevice(env, deviceId, honest);
      expect(
        (await call(env, `/v1/devices/${deviceId}/pair`, credentialFor(deviceCredential))).status,
        _label,
      ).toBe(200);
      expect(ledger.liveCodes(), _label).toHaveLength(1);
    },
  );

  it("refuses the same row on every route that authenticates a device, not only on the mint", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const honest = await honestDeviceRow(env, deviceId);
    const row = structuredClone(honest);
    delete row.publicKey;
    const planted = await poisonDevice(env, deviceId, row);

    // The hole is a missing field, so the row keeps the digest a real credential matches and
    // authenticates under a read that does not look. Every route below takes the same cast, so
    // each one has to answer a row it cannot describe the way it answers no row at all.
    for (const [name, method, suffix] of [
      ["pair", "POST", "/pair"],
      ["rotate", "POST", "/rotate"],
      ["revoke", "DELETE", ""],
      ["connect", "GET", "/connect"],
    ] as const) {
      const path = (device: string) => `/v1/devices/${device}${suffix}`;
      const unpaired = await shape(await call(env, path("nobody"), credentialFor("not-a-credential", method)));
      const answer = await shape(await call(env, path(deviceId), credentialFor(deviceCredential, method)));
      expect(answer, name).toBe(unpaired);
    }

    // Nothing was destroyed on the way there: `revoke` deletes the row only once the credential
    // has been accepted, and the relay room is only opened behind that same gate.
    expect(await env.PAIRING.get(`device:${deviceId}`)).toBe(planted);
  });

  it("keeps a field registration cannot write out of the record the read hands on", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const honest = await honestDeviceRow(env, deviceId);
    await poisonDevice(env, deviceId, { ...structuredClone(honest), provenance: "ledger" });

    // An unrecognised key is not a reason to refuse a device: the four fields this worker reads
    // are all present and correct, so the row authenticates. What the read has to do is decline to
    // describe a field it cannot, because `rotate` writes the record it was handed.
    expect((await call(env, `/v1/devices/${deviceId}/pair`, credentialFor(deviceCredential))).status).toBe(200);

    const rotated = await call(env, `/v1/devices/${deviceId}/rotate`, credentialFor(deviceCredential));
    expect(rotated.status).toBe(200);
    expect(Object.keys(await honestDeviceRow(env, deviceId)).sort()).toEqual([
      "capabilities",
      "createdAt",
      "credentialHash",
      "publicKey",
    ]);
  });

  it.each(devicePoisons.slice(0, 5))(
    "answers a spent code whose device row has shape %s as the unknown code it became",
    async (_label, plant) => {
      const { env, ledger } = makeEnv();
      const { deviceId, deviceCredential } = await register(env);
      const honest = await honestDeviceRow(env, deviceId);
      const code = await mint(env, deviceId, deviceCredential);

      // The unknown code's answer, taken first so the counters below read from after the probe.
      // Chosen against the minted code so the probe cannot be the live pairing itself.
      const probe = code === "999999" ? "899999" : "999999";
      const unknown = await shape(await redeem(env, probe));
      const source = ledger.sourceTokens(HOME);
      const global = ledger.globalTokens();
      const planted = await poisonDevice(env, deviceId, plant(structuredClone(honest)));

      expect(await shape(await redeem(env, code)), _label).toBe(unknown);

      // The ledger committed the consume before this read ever ran, so the code stays spent —
      // which is exactly why the answer has to be the ordinary one and not a 500.
      expect(ledger.liveCodes(), _label).toEqual([]);
      expect(ledger.owners(), _label).toEqual([]);

      // No ticket is left readable for a device this worker cannot describe: the refusal happens
      // before the ticket write, so there is nothing for a page to connect with.
      expect(await storedKeys(env, "ticket:"), _label).toEqual([]);

      // Neither bucket moved, because the pairing row was honest and the ledger issued. What
      // failed is the read after it, which is not a guess about anyone's code.
      expect(ledger.sourceTokens(HOME), _label).toBeCloseTo(source);
      expect(ledger.globalTokens(), _label).toBeCloseTo(global);
      expect(await env.PAIRING.get(`device:${deviceId}`), _label).toBe(planted);

      // Repair the row and a fresh pairing still hands the page the key it needs, which is the
      // hole the cast used to ship: a 200 that carried no `publicKey`.
      await poisonDevice(env, deviceId, honest);
      const answer = await redeem(env, await mint(env, deviceId, deviceCredential));
      expect(answer.status, _label).toBe(200);
      const body = (await answer.json()) as Record<string, unknown>;
      expect(body.publicKey, _label).toBe(honest.publicKey);
    },
  );

  it("keeps the row registration wrote readable, and rotated, past the shape check", async () => {
    const { env } = makeEnv();
    const { deviceId, deviceCredential } = await register(env);
    const honest = await honestDeviceRow(env, deviceId);

    // The control for the ten cases above: a real row is not refused by the check that refuses
    // them, so the hardening costs an honest device nothing.
    const rotated = await call(env, `/v1/devices/${deviceId}/rotate`, credentialFor(deviceCredential));
    expect(rotated.status).toBe(200);
    const { deviceCredential: next } = (await rotated.json()) as { deviceCredential: string };

    // Rebuilding the record at the read is what lets `rotate` be trusted to write it: the row that
    // comes back carries exactly the four fields, the timestamp registration chose survives, and
    // the digest is still the shape the read demands.
    const after = await honestDeviceRow(env, deviceId);
    expect(Object.keys(after).sort()).toEqual(["capabilities", "createdAt", "credentialHash", "publicKey"]);
    expect(after.publicKey).toBe(honest.publicKey);
    expect(after.capabilities).toEqual(honest.capabilities);
    expect(after.createdAt).toBe(honest.createdAt);
    expect(after.credentialHash).toMatch(/^[0-9a-f]{64}$/);
    expect(after.credentialHash).not.toBe(honest.credentialHash);

    expect((await call(env, `/v1/devices/${deviceId}/pair`, credentialFor(deviceCredential))).status).toBe(401);
    expect((await call(env, `/v1/devices/${deviceId}/pair`, credentialFor(next))).status).toBe(200);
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

  // What bites on the biased `% 1_000_000` version is the rejection count: nothing would be
  // rejected. The chi-square itself cannot fail there — over 10 deciles the bias shifts each
  // bucket by ~0.3 counts against a 27.88 threshold, on a fixed seed; it is a mapping smoke test.
  it("fills the code space evenly over a seeded draw stream", () => {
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

    // Twenty thousand draws through the call the desktop makes, and one decision over them. The
    // shape check itself is unchanged; what changed is that it used to be made by twenty thousand
    // `expect` calls, which cost several times what the code under test costs and put this test
    // within a factor of five of the runner's wall-clock budget on an idle machine. That budget
    // is real time and ignores the virtual clock, so on a busy one the test's verdict was a fact
    // about the machine rather than about the code — a timeout, never a failed shape.
    const drawn: Array<string | null> = [];
    for (let index = 0; index < 20_000; index += 1) {
      drawn.push(randomPairCode());
    }
    const malformed = drawn.filter((code) => code === null || !/^\d{6}$/.test(code));
    expect(malformed.slice(0, 3)).toEqual([]);
    expect(new Set(drawn).size).toBeGreaterThan(19_500);
  });
});
