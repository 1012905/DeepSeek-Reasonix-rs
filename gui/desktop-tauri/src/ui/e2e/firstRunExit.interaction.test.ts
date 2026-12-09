// @vitest-environment jsdom
//
// Regression for the blocked first-run guide: a fresh install lands on the
// onboarding guide, and both ways out must reach the application. Putting the
// guide off ("Not now") takes the deferred channel; completing it after saving
// a provider re-reads the setup verdict and lands on the shell. Before the
// owning-layer fix the guide never unmounted: refresh() never re-reads
// providerSetup(), so setupRequired stayed true and the stage held the window.
import { afterEach, describe, expect, it } from "vitest";
import { mount, type VueWrapper } from "@vue/test-utils";
import { nextTick } from "vue";
import "../testkit";
import App from "../App.vue";
import { MockHub } from "../../port/mock_hub";
import type { HubPort } from "../../port/hub";
import { boot, STORAGE } from "../../i18n";

const opened: VueWrapper[] = [];
afterEach(() => {
  while (opened.length > 0) opened.pop()?.unmount();
  localStorage.removeItem(STORAGE);
  sessionStorage.removeItem("rx-active-pane");
  boot();
});

const settle = async (times = 10) => {
  for (let i = 0; i < times; i++) await nextTick();
};

function mountApp(hub: HubPort) {
  const wrapper = mount(App, { props: { hub }, attachTo: document.body });
  opened.push(wrapper);
  return wrapper;
}

// jsdom performs no layout, so a measured box height stays zero; the layout
// observable here is the application shell being mounted beside the nav and
// rail rather than hidden behind the guide stage.
const shellMounted = (wrapper: VueWrapper) =>
  wrapper.find(".main").exists() && wrapper.find(".nav").exists();

describe("the first-run guide can be left", () => {
  it("skipping_the_guide_lands_on_the_application", async () => {
    localStorage.removeItem("rx-mock-configured");
    const hub = new MockHub(0) as unknown as HubPort;
    const wrapper = mountApp(hub);
    await settle();

    expect(wrapper.find(".onb-stage").exists()).toBe(true);

    await wrapper.get('[data-action="onboarding.skip"]').trigger("click");
    await new Promise((done) => setTimeout(done, 300));
    await settle();

    expect(wrapper.find(".onb-stage").exists()).toBe(false);
    expect(shellMounted(wrapper)).toBe(true);
  });

  it("finishing_the_guide_with_a_key_lands_on_the_application", async () => {
    localStorage.removeItem("rx-mock-configured");
    const hub = new MockHub(0) as unknown as HubPort;
    const wrapper = mountApp(hub);
    await settle();

    expect(wrapper.find(".onb-stage").exists()).toBe(true);

    await wrapper.get('[data-action="onboarding.begin"]').trigger("click");
    await settle();
    await wrapper.get("#onb-key").setValue("sk-test");
    await wrapper.get('[data-action="onboarding.connect"]').trigger("click");
    await new Promise((done) => setTimeout(done, 900));
    await settle();

    await wrapper.get('[data-action="onboarding.start"]').trigger("click");
    await new Promise((done) => setTimeout(done, 200));
    await settle();
    expect(wrapper.find(".onb-card").attributes("data-step")).toBe("project");

    await wrapper.get('[data-action="onboarding.skip"]').trigger("click");
    await new Promise((done) => setTimeout(done, 300));
    await settle();

    expect(wrapper.find(".onb-stage").exists()).toBe(false);
    expect(shellMounted(wrapper)).toBe(true);
  });
});
