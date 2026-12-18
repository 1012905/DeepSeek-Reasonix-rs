// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t } from "../../../i18n";
import type { AgentPort } from "../../../port/port";
import type { ObservabilitySettings } from "../../../port/boundary";
import Trace from "./data-trace-export.vue";

const blank: ObservabilitySettings = {
  enabled: true,
  endpoint: "",
  headerName: "",
  headerEnv: "",
  serviceName: "",
  headerEnvSet: false,
  path: "/config.toml",
  applies: "next session",
};

// The kernel's own shape: a patch lands on the stored record and the whole
// record comes back, so a field the form never wrote shows as a save that was
// never asked for.
function fakePort() {
  let held: ObservabilitySettings = { ...blank };
  return {
    observabilitySettings: vi.fn(async () => ({ ...held })),
    saveObservabilitySettings: vi.fn(async (patch: Partial<ObservabilitySettings>) => {
      held = { ...held, ...patch };
      return { ...held };
    }),
  } as unknown as AgentPort;
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

// Each box commits when it is left, so the save call is the only place the typed
// text can be seen: an @input that never wrote the draft reaches blur with the
// value the record already held, and no write is sent at all.
const BOXES: [string, keyof ObservabilitySettings, string][] = [
  ["trace-endpoint", "endpoint", "http://collector:4318"],
  ["trace-headerName", "headerName", "X-Reasonix-Token"],
  ["trace-headerEnv", "headerEnv", "OTEL_EXPORTER_AUTH"],
  ["trace-serviceName", "serviceName", "reasonix-studio"],
];

describe("the trace-export panel's four text boxes", () => {
  it.each(BOXES)("sends what was typed into %s", async (id, key, text) => {
    const port = fakePort();
    const wrapper = mount(Trace, { props: { port } });
    opened.push(wrapper);
    await flushPromises();

    const box = wrapper.get(`#${id}`);
    await box.setValue(text);
    await box.trigger("blur");
    await flushPromises();

    expect(port.saveObservabilitySettings).toHaveBeenCalledTimes(1);
    expect(vi.mocked(port.saveObservabilitySettings).mock.calls[0][0]).toEqual({ [key]: text });
  });
});

// The read is the one thing standing between this block and an empty form, so it
// says which of the two it is waiting on: an answer still in flight, or one that
// will not come.
describe("the trace-export panel's first read", () => {
  it("says it is loading while the answer is outstanding", () => {
    const port = { observabilitySettings: () => new Promise(() => {}) } as unknown as AgentPort;
    const wrapper = mount(Trace, { props: { port } });
    opened.push(wrapper);
    expect(wrapper.get(".empty").text()).toBe(t("common.loading"));
  });

  it("reports the failed read instead of claiming it is still loading", async () => {
    const port = { observabilitySettings: vi.fn(async () => { throw new Error("socket closed"); }) } as unknown as AgentPort;
    const wrapper = mount(Trace, { props: { port } });
    opened.push(wrapper);
    await flushPromises();
    expect(wrapper.get(".empty").text()).toBe(t("data.could_not_read_the_traces"));
  });
});
