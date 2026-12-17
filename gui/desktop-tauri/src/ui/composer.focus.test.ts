// @vitest-environment jsdom
import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import "./testkit";
import Composer from "./Composer.vue";
import { MockPort } from "../port/mock";

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

function card() {
  // Attached to the document: a detached tree cannot take focus in jsdom, and
  // the ask under test is exactly where the caret lands.
  const wrapper = mount(Composer, {
    attachTo: document.body,
    props: {
      port: new MockPort(),
      status: null,
      running: false,
      onSubmit: vi.fn(),
      onChanged: vi.fn(),
      onError: vi.fn(),
    },
  });
  opened.push(wrapper);
  return wrapper;
}

describe("the composer focus surface", () => {
  // Every ask that takes the caret — quote, restore, injected snippet — arrives
  // as a counter the component owns, so the caret path is tested where it is
  // actually driven rather than through the `focus` prop the port's parity
  // oracle freezes.
  it("takes the caret itself when the pane injects text", async () => {
    const wrapper = card();
    await flushPromises();
    const box = wrapper.get("textarea").element as HTMLTextAreaElement;
    expect(document.activeElement).not.toBe(box);

    await wrapper.setProps({ inject: { n: 1, text: "a held snippet" } });
    await flushPromises();

    expect(box.value).toContain("a held snippet");
    expect(document.activeElement).toBe(box);
  });
});
