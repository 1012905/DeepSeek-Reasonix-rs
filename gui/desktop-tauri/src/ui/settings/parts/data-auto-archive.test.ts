// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t } from "../../../i18n";
import type { AgentPort } from "../../../port/port";
import type { AutoArchiveSettings } from "../../../port/boundary";
import AutoArchive from "./data-auto-archive.vue";

const settings = (over: Partial<AutoArchiveSettings> = {}): AutoArchiveSettings => ({
  enabled: false,
  days: 30,
  defaultDays: 30,
  path: "/Users/you/.reasonix/config.toml",
  ...over,
});

function fakePort(over: {
  autoArchive?: () => Promise<AutoArchiveSettings>;
  saveAutoArchive?: (s: Pick<AutoArchiveSettings, "enabled" | "days">) => Promise<AutoArchiveSettings>;
} = {}) {
  return {
    autoArchive: vi.fn(over.autoArchive ?? (async () => settings())),
    saveAutoArchive: vi.fn(over.saveAutoArchive ?? (async (s) => settings({ ...s }))),
  } as unknown as AgentPort;
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

function card(port: AgentPort) {
  const wrapper = mount(AutoArchive, { props: { port } });
  opened.push(wrapper);
  return wrapper;
}

describe("the auto-archive row", () => {
  it("stays usable after a failed read, surfaces the reason, and adopts the retry", async () => {
    const autoArchive = vi.fn()
      .mockRejectedValueOnce(new Error("boom"))
      .mockResolvedValueOnce(settings({ days: 12 }));
    const saveAutoArchive = vi.fn(async (s) => settings({ ...s }));
    const wrapper = card(fakePort({ autoArchive, saveAutoArchive }));
    await flushPromises();

    const input = wrapper.get("input");
    const toggle = wrapper.get('[data-action="auto-archive.enabled"]');
    expect(input.attributes("disabled")).toBeUndefined();
    expect(toggle.attributes("disabled")).toBeUndefined();
    expect(wrapper.text()).toContain("boom");

    await wrapper.get('[data-action="auto-archive.retry"]').trigger("click");
    await flushPromises();

    expect(autoArchive).toHaveBeenCalledTimes(2);
    expect((input.element as HTMLInputElement).value).toBe("12");
  });

  it("refuses a blank field when the switch is flipped instead of saving the stale number", async () => {
    const autoArchive = vi.fn(async () => settings({ enabled: false, days: 30 }));
    const saveAutoArchive = vi.fn(async (s) => settings({ ...s }));
    const wrapper = card(fakePort({ autoArchive, saveAutoArchive }));
    await flushPromises();

    const input = wrapper.get("input");
    await input.setValue("");
    await wrapper.get('[data-action="auto-archive.enabled"]').trigger("click");
    await flushPromises();

    expect(saveAutoArchive).not.toHaveBeenCalled();
    expect(wrapper.text()).toContain(t("common.enter_a_whole_number_from_2", { n: 3650 }));
    expect((input.element as HTMLInputElement).value).toBe("");
  });

  it("saves the number typed in the field when the switch is flipped", async () => {
    const autoArchive = vi.fn(async () => settings({ enabled: false, days: 30 }));
    const saveAutoArchive = vi.fn(async (s) => settings({ ...s }));
    const wrapper = card(fakePort({ autoArchive, saveAutoArchive }));
    await flushPromises();

    const input = wrapper.get("input");
    await input.setValue("7");
    await wrapper.get('[data-action="auto-archive.enabled"]').trigger("click");
    await flushPromises();

    expect(saveAutoArchive).toHaveBeenCalledWith({ enabled: true, days: 7 });
  });
});
