// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { nextTick } from "vue";
import { mount, type VueWrapper } from "@vue/test-utils";
import "./testkit";
import { boot, STORAGE } from "../i18n";
import type { SessionStatus, SessionUsage } from "../port/session";
import type { Sample } from "../port/tokens";
import type { TrajRow } from "../state/trajectory";
import {
  cachePercent,
  contextPercent,
  sessionCost,
  turnCount,
} from "./statusbar";
import StatusBar from "./StatusBar.vue";

const usage = (over: Partial<SessionUsage> = {}): SessionUsage => ({
  requests: 1,
  promptTokens: 1000,
  completionTokens: 200,
  cacheHit: 90,
  cacheMiss: 10,
  workMs: 2000,
  sources: [],
  ...over,
});

const status = (over: Partial<SessionStatus> = {}): SessionStatus => ({
  label: "m",
  running: false,
  plan: false,
  preset: "balanced",
  toolApprovalMode: "ask",
  autoApproveTools: false,
  bypass: false,
  goal: "",
  goalStatus: "",
  cwd: "",
  used: 0,
  window: 0,
  cacheHit: 0,
  cacheMiss: 0,
  ...over,
});

const row = (kind: string, over: Partial<TrajRow> = {}): TrajRow => ({
  seq: 1,
  at: 0,
  kind,
  payload: [],
  subs: [],
  ...over,
});

const mounted: VueWrapper[] = [];
afterEach(() => {
  while (mounted.length > 0) mounted.pop()?.unmount();
  vi.restoreAllMocks();
});

beforeEach(() => {
  localStorage.clear();
  localStorage.setItem(STORAGE, "zh");
  boot();
});

describe("cache percent", () => {
  it("takes hit over hit plus miss, rounded down", () => {
    expect(cachePercent(status({ sessionUsage: usage({ cacheHit: 90, cacheMiss: 10 }) }))).toBe(90);
    expect(cachePercent(status({ cacheHit: 60, cacheMiss: 40 }))).toBe(60);
  });

  it("leaves unsplit prompt out of the denominator", () => {
    const u = usage({ cacheHit: 90, cacheMiss: 10, cacheUnknown: 90 });
    expect(cachePercent(status({ sessionUsage: u }))).toBe(100);
  });

  it("says nothing until a request split its prompt", () => {
    expect(cachePercent(status())).toBeNull();
    expect(cachePercent(status({ cacheHit: 0, cacheMiss: 0 }))).toBeNull();
  });
});

describe("context percent", () => {
  it("is used over the window, rounded", () => {
    expect(contextPercent(status({ used: 24160, window: 128000 }))).toBe(19);
  });

  it("caps at 100 even past the window", () => {
    expect(contextPercent(status({ used: 200000, window: 100000 }))).toBe(100);
  });

  it("is absent when no window was declared", () => {
    expect(contextPercent(status({ used: 42000, window: 0 }))).toBeNull();
    expect(contextPercent(status())).toBeNull();
  });
});

describe("turn count", () => {
  it("counts turn_started rows in the current session", () => {
    const rows = [
      row("turn_started"),
      row("model_round", { out: 80, dur: 2 }),
      row("turn_started"),
      row("tool", { tool: "bash" }),
    ];
    expect(turnCount(rows)).toBe(2);
    expect(turnCount([])).toBe(0);
  });
});

describe("session cost", () => {
  it("keeps one bucket per currency and never sums two currencies", () => {
    const u = usage({
      originalTotals: [
        { amount: "0.12", currency: "CNY" },
        { amount: "0.03", currency: "USD" },
      ],
    });
    const cost = sessionCost(status({ sessionUsage: u }));
    expect(cost.kind).toBe("buckets");
    if (cost.kind === "buckets") {
      expect(cost.list).toEqual([
        { currency: "CNY", amount: 0.12 },
        { currency: "USD", amount: 0.03 },
      ]);
    }
  });

  it("marks an unpriced billed session unknown rather than zero", () => {
    const u = usage({ requests: 3, sources: [] });
    expect(sessionCost(status({ sessionUsage: u })).kind).toBe("unknown");
  });

  it("draws nothing before anything is billed", () => {
    expect(sessionCost(status()).kind).toBe("none");
    expect(sessionCost(status({ sessionUsage: usage({ requests: 0 }) })).kind).toBe("none");
  });
});

describe("the status bar component", () => {
  const barStatus = () =>
    status({
      used: 24160,
      window: 128000,
      cacheHit: 90,
      cacheMiss: 10,
      sessionUsage: usage({
        originalTotals: [{ amount: "0.12", currency: "CNY" }],
      }),
    });

  const mountBar = (traj: TrajRow[], samples: Sample[]) => {
    const wrapper = mount(StatusBar, {
      props: { status: barStatus(), running: false, traj, samples },
    });
    mounted.push(wrapper);
    return wrapper;
  };

  it("draws all five figures from real status and trajectory data", () => {
    const traj = [row("turn_started"), row("turn_started")];
    const wrapper = mountBar(traj, []);
    expect(wrapper.text()).toContain("90%");
    expect(wrapper.text()).toContain("19%");
    expect(wrapper.text()).toContain("2");
    expect(wrapper.text()).toContain("¥0.12");
  });

  it("persists the eye toggle and reflects it on the button", async () => {
    const wrapper = mountBar([], []);
    const eye = wrapper.get("button.sb-eye");
    expect(eye.attributes("aria-pressed")).toBe("true");
    await eye.trigger("click");
    await nextTick();
    expect(localStorage.getItem("rx-status-bar")).toBe("off");
    expect(eye.attributes("aria-pressed")).toBe("false");
    // The figures hide; the eye stays reachable to show the bar again.
    expect(wrapper.find(".sb-cost").exists()).toBe(false);
    expect(wrapper.find("button.sb-eye").exists()).toBe(true);
  });

  it("hides the figures once the preference is turned off, keeping the eye", async () => {
    localStorage.setItem("rx-status-bar", "off");
    const wrapper = mountBar([], []);
    await nextTick();
    expect(wrapper.find(".sb-cost").exists()).toBe(false);
    expect(wrapper.find("button.sb-eye").exists()).toBe(true);
  });
});

// The photographed row was read as "clipped" because it touched the card's
// border. The layout guard for that lives in e2e/shots/statusbar-layout.shot.ts
// (jsdom has no layout to measure); what this layer guards is that the widest
// figures the row can be handed still render whole, and that "degrade by
// truncation" never means dropping a currency bucket or turning an unknown
// reading into a 0.
describe("the status bar row with deliberately long figures", () => {
  const longStatus = (over: Partial<SessionStatus> = {}) =>
    status({
      used: 24160,
      window: 128000,
      cacheHit: 90,
      cacheMiss: 10,
      ...over,
    });

  const mountWith = (props: {
    status: SessionStatus;
    running?: boolean;
    traj?: TrajRow[];
    samples?: Sample[];
  }) => {
    const wrapper = mount(StatusBar, {
      props: {
        status: props.status,
        running: props.running ?? false,
        traj: props.traj ?? [],
        samples: props.samples ?? [],
      },
    });
    mounted.push(wrapper);
    return wrapper;
  };

  it("renders a five-digit live rate whole", () => {
    const now = Date.now();
    const spy = vi.spyOn(Date, "now").mockReturnValue(now);
    // A 4000 ms window holding two samples a second apart: 12345.6 tok/s.
    const samples = [
      { t: now - 1000, n: 6172.8 },
      { t: now - 500, n: 6172.8 },
    ];
    const wrapper = mountWith({ status: longStatus(), running: true, samples });
    expect(wrapper.get(".sb-speed b").text()).toBe("12345.6");
    spy.mockRestore();
  });

  it("keeps both currency buckets side by side and never prints their sum", () => {
    const u = usage({
      originalTotals: [
        { amount: "1234.56", currency: "CNY" },
        { amount: "9876.54", currency: "USD" },
      ],
    });
    const wrapper = mountWith({ status: longStatus({ sessionUsage: u }) });
    const cost = wrapper.get(".sb-cost b").text();
    expect(cost).toContain("1,234.56");
    expect(cost).toContain("9,876.54");
    expect(cost).not.toContain("11,111.10");
    expect(cost).not.toContain("11111.10");
  });

  it("renders the unknown cost as an em dash, never a zero", () => {
    const wrapper = mountWith({ status: longStatus({ sessionUsage: usage({ requests: 3 }) }) });
    expect(wrapper.get(".sb-cost b").text()).toBe("—");
    expect(wrapper.text()).not.toMatch(/本会话\s*0/);
  });

  it("renders a five-digit turn count whole", () => {
    const traj = Array.from({ length: 12345 }, () => row("turn_started"));
    const wrapper = mountWith({ status: longStatus(), traj });
    expect(wrapper.get(".sb-turns b").text()).toBe("12345");
  });
});
