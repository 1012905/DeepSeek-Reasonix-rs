// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentPort } from "../../../port/port";
import type { NetworkSettings } from "../../../port/network";
import Proxy from "./data-network-proxy.vue";

const plain: NetworkSettings = {
  mode: "custom",
  url: "http://proxy.corp:8080",
  effective: "http://proxy.corp:8080",
  hasPassword: false,
};

function fakePort() {
  return {
    network: vi.fn(async () => plain),
    saveNetwork: vi.fn(async (s: NetworkSettings) => s),
    diagnoseNetwork: vi.fn(async () => []),
  } as unknown as AgentPort;
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

describe("the proxy panel's three text boxes", () => {
  it("keeps what is typed into them and sends it on save", async () => {
    const port = fakePort();
    const wrapper = mount(Proxy, { props: { port } });
    opened.push(wrapper);
    await flushPromises();

    await wrapper.get('[data-action="network.server"]').setValue("proxy2.corp");
    await wrapper.get('[data-action="network.username"]').setValue("ops");
    await wrapper.get('[data-action="network.no-proxy"]').setValue("localhost, 127.0.0.1");

    // The save button is the tell: a box whose input never reached the draft
    // leaves the row reading unchanged, so the typed value vanishes on the next
    // paint without ever being sent.
    const save = wrapper.get('[data-action="network.save"]');
    expect(save.attributes("disabled"), "typing must register as a change").toBeUndefined();
    await save.trigger("click");
    await flushPromises();

    expect(port.saveNetwork).toHaveBeenCalledTimes(1);
    const sent = vi.mocked(port.saveNetwork).mock.calls[0][0];
    expect(sent.server).toBe("proxy2.corp");
    expect(sent.username).toBe("ops");
    expect(sent.noProxy).toBe("localhost, 127.0.0.1");
  });
});
