import type { SessionStatus, SessionUsage } from "../port/session";
import type { CurrencyAmount } from "../state/session_types";
import type { TrajRow } from "../state/trajectory";
import { cacheRate } from "../state/overview";
import { ledgerBuckets } from "../state/usage";
import { speedOf } from "./speed";

/**
 * Derivations for the thin status line under the composer. Every figure here
 * reads a runtime event or the session's own ledger; nothing is invented to
 * fill a missing reading.
 */

/**
 * Cache hit percent, 0–100 rounded down; null until a request split its prompt
 * into cached and uncached. Prompt the endpoint never split is out of the
 * denominator (`cacheRate` owns that rule), so it cannot pull the rate down.
 */
export function cachePercent(status: SessionStatus | null): number | null {
  const u = status?.sessionUsage;
  const hit = u?.cacheHit ?? status?.cacheHit ?? 0;
  const miss = u?.cacheMiss ?? status?.cacheMiss ?? 0;
  const unknown = u?.cacheUnknown ?? 0;
  const rate = cacheRate(hit, miss, unknown);
  return rate === null ? null : Math.floor(rate * 100);
}

/**
 * Context fill percent, capped at 100; null when the kernel declared no
 * context window (`window <= 0`), so the figure is not drawn as 0%.
 */
export function contextPercent(status: SessionStatus | null): number | null {
  const window = status?.window ?? 0;
  if (!(window > 0)) return null;
  const used = status?.used ?? 0;
  return Math.min(100, Math.round((used / window) * 100));
}

/** Number of `turn_started` rows in the current session's trajectory. */
export function turnCount(rows: TrajRow[]): number {
  return rows.reduce((n, row) => (row.kind === "turn_started" ? n + 1 : n), 0);
}

export type SessionCost =
  // One bucket per currency; two currencies are never added together.
  | { kind: "buckets"; list: CurrencyAmount[] }
  // A billed session whose price fact never arrived: shown as unknown, not 0.
  | { kind: "unknown" }
  // Nothing has been billed yet.
  | { kind: "none" };

/** Per-source quotes aggregated into currency buckets, the same fallback the
 *  cost panel uses when the pricing-ledger totals are absent. */
function bucketsFromSources(u: SessionUsage): CurrencyAmount[] {
  return u.sources.reduce<CurrencyAmount[]>((all, s) => {
    const raw = s.cost?.selected?.amount ?? s.cost?.original.amount ?? "";
    const amount = Number(raw);
    const currency = s.cost?.selected?.currency || s.cost?.original.currency || "";
    if (raw.trim() === "" || !Number.isFinite(amount) || !currency) return all;
    const at = all.findIndex((c) => c.currency === currency);
    return at < 0
      ? [...all, { currency, amount }]
      : all.map((c, i) => (i === at ? { ...c, amount: c.amount + amount } : c));
  }, []);
}

/**
 * Session cost for the line. The pricing ledger's per-currency totals stand in
 * when present; otherwise the per-source quotes are aggregated. A session that
 * billed but carried no usable price fact is `unknown` — it must not read as a
 * session that cost nothing.
 */
export function sessionCost(status: SessionStatus | null): SessionCost {
  const u = status?.sessionUsage;
  if (!u) return { kind: "none" };
  const ledger = ledgerBuckets(u);
  if (ledger) return { kind: "buckets", list: ledger };
  const fromSources = bucketsFromSources(u);
  if (fromSources.length > 0) return { kind: "buckets", list: fromSources };
  return u.requests > 0 ? { kind: "unknown" } : { kind: "none" };
}

/**
 * Fallback throughput: the latest turn's average model throughput from the
 * trajectory (`speedOf`). This is the value the line falls back to when no
 * short-window live rate is current — see the component for how the live value
 * is sampled and wall-clock expired.
 */
export function fallbackSpeed(rows: TrajRow[]): number {
  return speedOf(rows).average;
}
