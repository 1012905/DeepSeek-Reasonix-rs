// @vitest-environment jsdom
//
// Measurement lane for long-transcript performance. This file produces real
// numbers (mounted groups, total DOM nodes, mount+flush median, streamed-append
// cost vs a full-list-copy baseline) rather than upper-bound assertions. The
// numbers are read from a local run and recorded in the PR Evidence section;
// the assertions below only guard the invariants those numbers depend on
// (bounded mounted slice, incremental path not slower than the copy baseline).
//
// Recorded 2026-12-13, Windows 11 / Node 24 / vitest 5.1.2 / jsdom, after the
// rail stopped mounting one unmeasured button per mark:
//   5000 messages  -> 45.4 ms median mount, 6 mounted groups, 116 DOM nodes
//   20000 messages -> 55.0 ms median mount, 6 mounted groups, 116 DOM nodes
// Before it the same case measured 10116 -> 40116 nodes and a 3.55x ratio: the
// transcript window held, but the rail's unmeasured fallback grew with history.
//   1000 streamed deltas over a 5000-message history: production ~0.7 ms vs
//   full-copy-per-token ~23 ms (~35x).
// These are jsdom JavaScript costs, not webview paint or process RSS.
import { afterEach, beforeEach, expect, it } from "vitest";
import { nextTick, ref } from "vue";
import { cleanup, render } from "@testing-library/vue";
import "./testkit";
import { boot } from "../i18n";
import type { Item } from "../state/session";
import Transcript from "./Transcript.vue";
import { maxMountedGroups } from "./virtual_window";
import { appendText } from "../state/say";

beforeEach(() => boot());
afterEach(cleanup);

const COUNTS = [5000, 20000] as const;
const RUNS = 5;

const user = (i: number): Item => ({ t: "user", id: `u${i}`, text: `message ${i}`, pending: false, at: 0 });

const base = (items: Item[]) => ({
  items,
  revision: 0,
  waiting: {},
  scroll: ref<HTMLDivElement | null>(null),
  hidden: false,
  focus: null,
  onApprove: async () => {},
  onFullAccess: async () => {},
  onPlan: async () => {},
  onAnswer: async () => {},
  onForget: () => {},
  onExtInvoke: () => {},
  onExtSubmit: () => {},
  needsProject: false,
  onOpenProject: () => {},
  onKeepHere: () => {},
  checkpoints: new Map(),
  onPrepareRewind: async () => {},
  onPrepareFileRevert: async () => {},
  onCommitFileRevert: async () => {},
  onCommitRewind: async () => {},
  entering: [],
  onEntered: () => {},
});

const median = (xs: number[]): number => {
  const s = [...xs].sort((a, b) => a - b);
  const mid = Math.floor(s.length / 2);
  return s.length % 2 ? s[mid] : (s[mid - 1] + s[mid]) / 2;
};

async function measureMount(count: number) {
  const items = Array.from({ length: count }, (_, i) => user(i));
  // One warm-up render so JIT/module transform cost is not charged to the median.
  {
    render(Transcript, { props: base(items) as never });
    await nextTick();
    cleanup();
  }
  const elapsed: number[] = [];
  let chunks = 0;
  let nodes = 0;
  for (let run = 0; run < RUNS; run++) {
    const t0 = performance.now();
    const { container } = render(Transcript, { props: base(items) as never });
    await nextTick();
    elapsed.push(performance.now() - t0);
    chunks = container.querySelectorAll(".chunk").length;
    nodes = container.querySelectorAll("*").length;
    cleanup();
  }
  return { count, medianMs: median(elapsed), runs: [...elapsed], chunks, nodes };
}

// Test-only reference hot path: the pre-incremental behaviour was to copy the
// whole transcript array and clone the open card on every token. It lives here,
// not in production code, purely as the comparison baseline for the stream
// cost number.
function baselineFullCopyAppend(items: Item[], token: string): Item[] {
  const at = items.length - 1;
  const open = items[at] as Extract<Item, { t: "say" }>;
  const next = items.slice();
  next[at] = { ...open, text: (open.text ?? "") + token };
  return next;
}

function measureStreamAppend(tokens = 1000, history = 5000) {
  // The claim is about a long transcript: the array that must not be copied per
  // token is the whole 5000-message list, not a one-element toy list.
  const seed = (): Item[] => {
    const list: Item[] = Array.from({ length: history - 1 }, (_, i) => user(i));
    list.push(...appendText([], "seed ", "text"));
    return list;
  };

  // Production incremental path: in-place text mutation, list reused.
  let prod = seed();
  for (let i = 0; i < 50; i++) prod = appendText(prod, "x", "text");
  const p0 = performance.now();
  for (let i = 0; i < tokens; i++) prod = appendText(prod, "x", "text");
  const prodMs = performance.now() - p0;

  // Baseline: full array copy + card clone per token, against the same history.
  let ref = seed();
  for (let i = 0; i < 50; i++) ref = baselineFullCopyAppend(ref, "x");
  const b0 = performance.now();
  for (let i = 0; i < tokens; i++) ref = baselineFullCopyAppend(ref, "x");
  const baseMs = performance.now() - b0;

  return { tokens, history, prodMs, baseMs, ratio: baseMs / Math.max(prodMs, 1e-9) };
}

it("records mount scale and first-screen render cost at 5000 and 20000 messages", async () => {
  const report: Array<{ count: number; medianMs: number; chunks: number; nodes: number }> = [];
  for (const count of COUNTS) {
    const m = await measureMount(count);
    report.push({ count: m.count, medianMs: m.medianMs, chunks: m.chunks, nodes: m.nodes });
    // Mounted groups stay within the window bound regardless of history depth.
    expect(m.chunks).toBeLessThanOrEqual(maxMountedGroups(m.count));
    expect(m.nodes).toBeGreaterThan(0);
    // First-screen cost must not scale linearly with history length under the
    // window: a 4x deeper history may not cost 3.5x the mount. The bound keeps
    // slack for median noise on a shared CI runner.
    const small = report.find((r) => r.count === 5000);
    if (small && m.count === 20000) {
      expect(m.medianMs).toBeLessThan(small.medianMs * 3.5);
      // The mounted DOM belongs to the window, not to the history: an element
      // per message anywhere on this path reads here as a linear node count.
      expect(m.nodes).toBeLessThanOrEqual(small.nodes * 1.2);
    }
  }
  // Printed for the PR Evidence capture; values are machine- and jsdom-specific.
  console.log("perf:mount", JSON.stringify(report));
});

it("records streamed-append incremental cost against a full-copy baseline", () => {
  const s = measureStreamAppend(1000);
  console.log("perf:stream", JSON.stringify(s));
  // The incremental path must not regress to per-token list copies.
  expect(s.prodMs).toBeLessThanOrEqual(s.baseMs * 1.5);
});
