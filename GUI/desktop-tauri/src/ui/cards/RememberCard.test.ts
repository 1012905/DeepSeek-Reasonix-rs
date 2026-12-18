// @vitest-environment jsdom
//
// The card that offers to take a remembered fact back. A refusal has to give the
// button its "Forget" label back: the wait the card shows is the call's own wait,
// and a call that came back with "no" has come back.
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";
import "../testkit";
import { boot, t } from "../../i18n";
import type { RememberedFact } from "../../state/session";
import RememberCard from "./RememberCard.vue";

beforeEach(() => boot());

const opened: VueWrapper[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

const fact = {
  name: "prefers-pnpm",
  title: "Prefers pnpm",
  description: "This workspace installs with pnpm.",
  scope: "project",
  activation: "relevant",
  body: "",
} as RememberedFact;

// A pane may report the refusal itself (that is what gates.ts does) and let the
// card's own wait end; keeping Vue's handler quiet stops the test runner reading
// the rejected click handler as a leak.
function draw(props: Record<string, unknown>) {
  const wrapper = mount(RememberCard, {
    props: { m: fact, ...props },
    attachTo: document.body,
    global: { config: { errorHandler: () => {} } },
  });
  opened.push(wrapper);
  return wrapper;
}

const button = (wrapper: VueWrapper) => wrapper.get('button[data-action="memory.forget"]');

describe("the memory card's forget button", () => {
  it("waits on the call it asked for", async () => {
    let settle = () => {};
    const onForget = vi.fn(() => new Promise<void>((r) => { settle = r; }));
    const wrapper = draw({ onForget });
    button(wrapper).trigger("click");
    await wrapper.vm.$nextTick();
    expect(button(wrapper).text()).toBe(t("chat.forgetting"));
    expect(button(wrapper).attributes("disabled")).toBeDefined();
    settle();
    await wrapper.vm.$nextTick();
    await wrapper.vm.$nextTick();
    expect(button(wrapper).text()).toBe(t("chat.forget"));
    expect(button(wrapper).attributes("disabled")).toBeUndefined();
    expect(onForget).toHaveBeenCalledWith(fact.name);
  });

  it("gives the label back when the refusal comes", async () => {
    const onForget = vi.fn(async () => { throw new Error("memory.read_only"); });
    const wrapper = draw({ onForget });
    button(wrapper).trigger("click");
    await wrapper.vm.$nextTick();
    expect(button(wrapper).text()).toBe(t("chat.forgetting"));
    // The promise settles on a refusal too, so the busy wait ends with it rather
    // than latching a state no answer can clear.
    await new Promise((r) => setTimeout(r, 0));
    expect(button(wrapper).text()).toBe(t("chat.forget"));
    expect(button(wrapper).attributes("disabled")).toBeUndefined();
  });

  it("offers nothing where no forget is wired up", () => {
    const wrapper = draw({});
    expect(wrapper.find('button[data-action="memory.forget"]').exists()).toBe(false);
  });

  it("stays marked once the fact is gone, with no second chance to take it back", () => {
    const onForget = vi.fn(async () => {});
    const wrapper = draw({ onForget, forgotten: true });
    expect(wrapper.find('button[data-action="memory.forget"]').exists()).toBe(false);
    expect(wrapper.get(".note").attributes("data-gone")).toBe("");
    expect(wrapper.text()).toContain(t("chat.forgotten"));
  });
});
