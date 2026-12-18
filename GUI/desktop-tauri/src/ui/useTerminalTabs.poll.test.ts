// @vitest-environment jsdom
import { cleanup, render } from "@testing-library/vue";
import { defineComponent, h, onUpdated } from "vue";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { MockPort } from "../port/mock";
import { HttpError } from "../port/port";
import type { TerminalInfo } from "../port/terminal";
import { useTerminalTabs } from "./useTerminalTabs";
import "./testkit";

beforeEach(() => vi.useFakeTimers({ toFake: ["setInterval", "clearInterval"] }));
afterEach(() => { cleanup(); vi.useRealTimers(); });

const info = (id: string): TerminalInfo => ({ id, name: "Git Bash", shell: "/usr/bin/bash", dir: "~", cols: 80, rows: 24, running: true, busy: false, created: "2026-11-07T00:00:00Z" });
const settle = () => new Promise((r) => setTimeout(r, 0));

// A poll that finds nothing new must not write the list at all: the component
// consuming these tabs is drawn again only when a value it reads really moved.
it("does not render again when a poll finds the same terminals", async () => {
  const port = new MockPort();
  const listing = vi.spyOn(port, "terminals");
  listing.mockResolvedValueOnce([]).mockResolvedValue([info("t1")]);
  let renders = 0;
  let hook!: ReturnType<typeof useTerminalTabs>;
  render(defineComponent({
    setup() {
      hook = useTerminalTabs({ port, shown: true, pick: () => {}, setDismissed: () => {}, onExternal: () => {}, onError: () => {}, request: 0 });
      onUpdated(() => { renders += 1; });
      return () => h("div", JSON.stringify(hook.tabs.value));
    },
  }));
  await settle();
  await vi.advanceTimersByTimeAsync(2000);
  await settle();
  const afterChange = renders;
  expect(listing).toHaveBeenCalledTimes(2);
  await vi.advanceTimersByTimeAsync(2000);
  await settle();
  await vi.advanceTimersByTimeAsync(2000);
  await settle();
  expect(listing).toHaveBeenCalledTimes(4);
  expect(renders).toBe(afterChange);
});

const mount = (port: MockPort) => {
  let hook!: ReturnType<typeof useTerminalTabs>;
  render(defineComponent({
    setup() {
      hook = useTerminalTabs({ port, shown: true, pick: () => {}, setDismissed: () => {}, onExternal: () => {}, onError: () => {}, request: 0 });
      return () => h("div", String(hook.absent.value));
    },
  }));
  return () => hook;
};

// A kernel that never mounted /terminals answers a plain 404 with no refusal
// code. It will not grow the route while the window is open, so the pane settles
// on "no terminals here" and stops asking instead of looping forever.
it("stops polling and says so when this kernel has no terminals route", async () => {
  const port = new MockPort();
  const listing = vi.spyOn(port, "terminals").mockRejectedValue(new HttpError(404, "/terminals: 404", undefined, false));
  const hook = mount(port);
  await settle();
  expect(hook().absent.value).toBe(true);
  expect(hook().terminals.value).toEqual([]);
  expect(listing).toHaveBeenCalledTimes(1);
  await vi.advanceTimersByTimeAsync(6000);
  await settle();
  expect(listing).toHaveBeenCalledTimes(1);
});

// The same status from a route the kernel does have is a refusal, and a refusal
// is a fault: it must never settle the pane into the not-available state.
it("keeps polling when a kernel with the route refuses with a code", async () => {
  const port = new MockPort();
  const listing = vi.spyOn(port, "terminals").mockRejectedValue(new HttpError(404, "no terminal", { code: "request.not_found" }, true));
  const hook = mount(port);
  await settle();
  await vi.advanceTimersByTimeAsync(2000);
  await settle();
  await vi.advanceTimersByTimeAsync(2000);
  await settle();
  expect(hook().absent.value).toBe(false);
  expect(listing).toHaveBeenCalledTimes(3);
});