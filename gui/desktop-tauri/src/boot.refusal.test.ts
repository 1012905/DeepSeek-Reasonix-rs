// @vitest-environment jsdom
//
// What the shipped entry leaves on screen when the kernel answered and refused.
// A refusal the page can act on has to hand over the thing that acts on it.
import { afterEach, describe, expect, it, vi } from "vitest";

class Room {
  observe(): void {}
  unobserve(): void {}
  disconnect(): void {}
}

function refusal(status: number, code: string) {
  return {
    ok: false,
    status,
    headers: { get: () => "application/json; charset=utf-8" },
    json: async () => ({ code, error: "this device is not paired" }),
  };
}

interface Board {
  root: HTMLElement;
  say: (key: string) => string;
}

/** Boots the real entry against a kernel that refuses /runtimes with `code`.
 *  The wording is read from the module that entry booted, not from a copy this
 *  file imported before the reset. */
async function shown(status: number, code: string): Promise<Board> {
  document.body.innerHTML = '<div id="root"></div>';
  vi.stubGlobal("ResizeObserver", Room);
  vi.stubGlobal("fetch", vi.fn(async () => refusal(status, code)));
  vi.useFakeTimers();
  vi.resetModules();
  const { t } = await import("./i18n");
  await import("./main");
  for (let i = 0; i < 20; i++) await Promise.resolve();
  return { root: document.getElementById("root")!, say: (key: string) => t(key) };
}

const CODE_FIELD = '[data-action="relay.connect"]';

// The entry pulls the whole app's stylesheets, and jsdom reports on syntax it
// predates; nothing in this file is about paint.
vi.mock("./styles/legacy.css", () => ({}));
vi.mock("./design/design.css", () => ({}));

afterEach(() => {
  vi.useRealTimers();
  vi.unstubAllGlobals();
  document.body.innerHTML = "";
});

describe("the entry's refusal screen", () => {
  it("hands a device the kernel no longer lets in back to the pairing form", async () => {
    const { root, say } = await shown(401, "device.unauthorized");
    expect(root.querySelector(CODE_FIELD), "a dead bar leaves nothing to type a new code into").toBeTruthy();
    expect(root.textContent).toContain(say("relay.pair_title"));
    // The refusal stays on screen: the form alone does not say why it appeared.
    expect(root.textContent).toContain(say("kernel.this_device_is_not_paired"));
  });

  it("names the address instead of the pairing form when the origin was refused", async () => {
    const { root, say } = await shown(403, "device.origin_rejected");
    expect(root.querySelector(CODE_FIELD), "pairing cannot succeed from a refused origin").toBeNull();
    expect(root.textContent).toContain(say("kernel.the_request_came_from_another"));
  });

  it("says the host is wrong rather than offering a code for a host that is not it", async () => {
    const { root, say } = await shown(403, "device.host_rejected");
    expect(root.querySelector(CODE_FIELD)).toBeNull();
    expect(root.textContent).toContain(say("kernel.this_address_is_not_the"));
  });
});
