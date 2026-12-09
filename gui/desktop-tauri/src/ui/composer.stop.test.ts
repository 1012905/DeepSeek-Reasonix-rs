// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import "./testkit";
import Composer from "./Composer.vue";
import { MockPort } from "../port/mock";

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

function card(over: { onStopped?: () => void; onChanged?: () => void } = {}) {
  const port = new MockPort();
  const wrapper = mount(Composer, {
    props: {
      port,
      status: null,
      running: true,
      onSubmit: vi.fn(),
      onChanged: over.onChanged ?? vi.fn(),
      onError: vi.fn(),
      onStopped: over.onStopped ?? vi.fn(),
    },
  });
  opened.push(wrapper);
  return { port, wrapper };
}

describe("the composer stop path", () => {
  it("seals locally once cancel resolves, before refreshing status, and clears stopping", async () => {
    const order: string[] = [];
    const onStopped = vi.fn(() => order.push("stopped"));
    const onChanged = vi.fn(() => order.push("changed"));
    const { wrapper } = card({ onStopped, onChanged });
    await flushPromises();

    const stopButton = wrapper.get('[data-action="session.stop"]');
    await stopButton.trigger("click");
    await flushPromises();

    // The pane's seal callback runs as soon as cancel resolves, ahead of the
    // status refresh that would re-adopt whatever the kernel last reported.
    expect(onStopped).toHaveBeenCalledTimes(1);
    expect(order).toEqual(["stopped", "changed"]);
    // The stop affordance is back to idle: no pending flag, not disabled.
    expect(stopButton.attributes("data-pending")).toBeUndefined();
    expect(stopButton.attributes("disabled")).toBeUndefined();
  });
});
