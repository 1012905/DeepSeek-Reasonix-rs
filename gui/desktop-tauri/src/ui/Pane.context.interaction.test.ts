// @vitest-environment jsdom
import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import "./testkit";
import Pane from "./Pane.vue";
import { MockPort } from "../port/mock";
import type { RuntimeView } from "../port/hub";
import type { PaneReport } from "./panetypes";
import type { ContextBreakdown } from "../port/port";
import type { WireEvent } from "../port/wire";

const runtime: RuntimeView = {
  id: "ctx",
  base: "",
  root: "C:\\work\\demo",
  name: "demo",
  sessionPath: "/sessions/demo.jsonl",
};

const gauge = (used: number): ContextBreakdown => ({
  used, window: 131072, system: 9000, tools: 12000, user: 4000, reply: 9000, output: 8000,
  compact_at: 160000, boundary: "", capacity_at: 0,
});

afterEach(() => {
  vi.restoreAllMocks();
});

/** Mounts the pane with the test owning the event pipe: the captured handler
 *  is the stream `subscribe` would have been handed, so firing a frame through
 *  it is the kernel speaking, arriving through the same route as production. */
function mountPane(port: MockPort) {
  let onEvent: ((ev: WireEvent) => void) | undefined;
  vi.spyOn(port, "subscribe").mockImplementation(((handler: (ev: WireEvent) => void) => {
    onEvent = handler;
    return () => {};
  }) as unknown as typeof port.subscribe);
  const reports: PaneReport[] = [];
  const wrapper = mount(Pane, {
    props: {
      port,
      rt: runtime,
      title: "gauge demo",
      active: true,
      sideHost: null,
      side: false,
      onFocus: () => {},
      onReport: (_id: string, report: PaneReport) => { reports.push(report); },
      visible: true,
      onSessionChanged: () => {},
      pulse: 0,
      findPulse: 0,
      needsProject: false,
      onOpenProject: () => {},
      onKeepHere: () => {},
      onSettings: () => {},
      theme: "dark",
      dockW: 0,
      dockMax: 0,
      onDockW: () => {},
    },
  });
  return { wrapper, reports, fire: (ev: WireEvent) => onEvent?.(ev) };
}

describe("the context reading", () => {
  // The mount-time read was the only one, so the gauge kept the number the
  // session started with through every turn that came after it.
  it("re-reads the breakdown once the turn finishes", async () => {
    const port = new MockPort();
    let reading = gauge(42000);
    const context = vi.spyOn(port, "context").mockImplementation(async () => ({ ...reading }));
    const { wrapper, fire } = mountPane(port);
    await flushPromises();
    const shown = wrapper.get(".studio-meter-context b");
    expect(shown.text()).toBe("32%");
    expect(context).toHaveBeenCalledTimes(1);

    reading = gauge(104858);
    fire({ kind: "turn_done" });
    await flushPromises();

    expect(context.mock.calls.length).toBeGreaterThan(1);
    expect(shown.text()).toBe("80%");
    wrapper.unmount();
  });

  // The compact button in the context panel changes the window read with no
  // turn ending; compaction_done is the frame that says it landed.
  it("re-reads the breakdown when a compaction completes", async () => {
    const port = new MockPort();
    let reading = gauge(104858);
    const context = vi.spyOn(port, "context").mockImplementation(async () => ({ ...reading }));
    const { wrapper, fire } = mountPane(port);
    await flushPromises();
    expect(wrapper.get(".studio-meter-context b").text()).toBe("80%");

    reading = gauge(13107);
    fire({ kind: "compaction_done" });
    await flushPromises();

    expect(context.mock.calls.length).toBeGreaterThan(1);
    expect(wrapper.get(".studio-meter-context b").text()).toBe("10%");
    wrapper.unmount();
  });

  // A failed read used to null the section with no trace of why; the rail now
  // keeps the block and captions it, as the cost and cache panels do theirs.
  it("leaves the failed read visible where the section was", async () => {
    const port = new MockPort();
    vi.spyOn(port, "context").mockRejectedValue(new Error("transport down"));
    const { wrapper } = mountPane(port);
    await flushPromises();
    await wrapper.setProps({ viewRequest: { to: "analysis", n: 1 } });
    await flushPromises();

    expect(wrapper.find('[data-b="ctx"]').exists()).toBe(true);
    expect(wrapper.get('[data-panel="context"] [role="alert"]').text()).toContain("transport down");
    wrapper.unmount();
  });
});
