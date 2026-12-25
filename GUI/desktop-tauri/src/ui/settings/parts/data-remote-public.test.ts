// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t } from "../../../i18n";
import type { HubPort } from "../../../port/hub";
import { MockHub } from "../../../port/mock_hub";
import type { ShareStatus } from "../../../port/share";
import RemotePublic from "./data-remote-public.vue";

// The eight names `device_share.rs` `ShareStatus` serialises. A fixture built
// from them is the only honest input: a panel that passes on a shape no hub
// answers with guards nothing against a real kernel.
const SERDE_NAMES = ["addresses", "cloudDevices", "cloudRemote", "devices", "offerExpires", "open", "origin", "port"];

const base = (over: Partial<ShareStatus> = {}): ShareStatus => ({
  open: false,
  addresses: [
    { interface: "Wi-Fi", ip: "192.168.1.20", kind: "lan" },
    { interface: "Tailscale", ip: "100.101.7.3", kind: "tailnet" },
  ],
  devices: [],
  cloudDevices: [],
  cloudRemote: { online: false },
  ...over,
});

function fakeHub(initial: ShareStatus) {
  let status = initial;
  return {
    shareStatus: vi.fn(async () => ({ ...status })),
    openShare: vi.fn(async (ip: string) => {
      status = base({ open: true, origin: `http://${ip}:41234` });
      return status;
    }),
    closeShare: vi.fn(async () => {
      status = base();
      return status;
    }),
  };
}

const opened: ReturnType<typeof mount>[] = [];
function card(hub: ReturnType<typeof fakeHub>) {
  const wrapper = mount(RemotePublic, { props: { hub: hub as unknown as HubPort, onError: () => {} } });
  opened.push(wrapper);
  return wrapper;
}

afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

describe("the reach-beyond block", () => {
  it("lists the address the kernel marks reachable past this network", async () => {
    const hub = fakeHub(base());
    const wrapper = card(hub);
    await flushPromises();
    expect(wrapper.text()).toContain(t("remote.reach_beyond"));
    expect(wrapper.get('[data-action="share.beyond"]').text()).toContain("100.101.7.3");
    expect(wrapper.get('[data-action="share.beyond"]').text()).not.toContain("192.168.1.20");
  });

  it("says the relay carries nothing while cloudRemote.online is false", async () => {
    const hub = fakeHub(base());
    const wrapper = card(hub);
    await flushPromises();
    expect(wrapper.get('[data-action="share.remote"]').text()).toContain(t("remote.relay_not_carrying"));
  });

  it("reads the relay and its devices from cloudRemote and cloudDevices", async () => {
    const hub = fakeHub(base({
      cloudRemote: { online: true, deviceId: "abc123def456" },
      cloudDevices: [{ id: "d1", name: "Pixel", connectedAt: "2026-12-25T09:00:00Z", lastSeen: "2026-12-25T09:05:00Z", ordinal: 1 }],
    }));
    const wrapper = card(hub);
    await flushPromises();
    expect(wrapper.get('[data-action="share.remote"]').text()).toContain(t("remote.relay_carries_this"));
    expect(wrapper.text()).toContain(t("remote.cloud_devices_now", { n: 1 }));
  });

  it("asks the kernel for no door it cannot answer", async () => {
    const hub = fakeHub(base({ open: true, origin: "http://192.168.1.20:41234" }));
    const wrapper = card(hub);
    await flushPromises();
    expect(hub.openShare).not.toHaveBeenCalled();
    expect(hub.closeShare).not.toHaveBeenCalled();
    expect(wrapper.find('[data-action="share.public-toggle"]').exists()).toBe(false);
    expect(wrapper.find('[data-action="share.public-fingerprint"]').exists()).toBe(false);
    expect(wrapper.find('[data-action="share.public-address"]').exists()).toBe(false);
  });
});

describe("the share mirror", () => {
  it("answers with the names the kernel sends and no others", async () => {
    const st = await new MockHub().shareStatus();
    expect(Object.keys(st as ShareStatus).sort()).toEqual(["addresses", "cloudDevices", "cloudRemote", "devices", "open"]);
    expect(Object.keys(st as ShareStatus).filter((k) => !SERDE_NAMES.includes(k))).toEqual([]);
  });

  it("keeps every open door inside those names", async () => {
    const hub = new MockHub();
    const st = await hub.openShare("192.168.1.20");
    expect(Object.keys(st).filter((k) => !SERDE_NAMES.includes(k))).toEqual([]);
    expect(st.open).toBe(true);
  });
});
