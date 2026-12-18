// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { AgentPort } from "../../../port/port";
import type { ScheduleBoard, ScheduleDraft, SchedulePreview } from "../../../port/schedule";
import Scheduled from "./agent-scheduled-runs.vue";

const FOLDER = "/srv/nightly";

function fakePort() {
  const board: ScheduleBoard = {
    pausedAll: false,
    schedules: [],
    runs: [],
    policy: { minIntervalMinutes: 1, maxSchedules: 8, globalTokensDay: 100_000, expiryDays: 30 },
    folders: [{ path: FOLDER, name: "nightly" }],
  };
  const preview: SchedulePreview = {
    firstRunUnix: 1_700_000_000, workspace: FOLDER, model: "deepseek-chat", prompt: "",
    perRunTokens: 2_000, perRunSteps: 6, perRunWallSec: 120, perDayMax: 40_000,
    lifetimeTokens: 200_000, expiresAtUnix: 1_702_592_000, confirm: "ok",
  };
  return {
    schedules: vi.fn(async () => board),
    previewSchedule: vi.fn(async (d: ScheduleDraft) => ({ ...preview, ...d, workspace: d.workspace })),
    createSchedule: vi.fn(async () => { throw new Error("not part of this case"); }),
    scheduleResult: vi.fn(async () => { throw new Error("not part of this case"); }),
  } as unknown as AgentPort & { previewSchedule: ReturnType<typeof vi.fn> };
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

// Preview is drawn from the draft — `!form.workspace.trim() || !form.prompt.trim()`
// keeps it disabled — so it is the tell for all four fields at once: a box whose
// @input never wrote the draft leaves both the button disabled and the draft at
// the values startNew seeded.
describe("the new scheduled run form", () => {
  it("keeps what is typed and picked in it, and sends it to the preview", async () => {
    const port = fakePort();
    const wrapper = mount(Scheduled, { props: { port } });
    opened.push(wrapper);
    await flushPromises();

    await wrapper.get('[data-action="schedule.new"]').trigger("click");

    await wrapper.get('#sched-folder').setValue(FOLDER);
    await wrapper.get('#sched-prompt').setValue("summarise yesterday's commits");
    await wrapper.get('#sched-label').setValue("nightly digest");
    await wrapper.get('#sched-every').setValue("21600");

    const preview = wrapper.get('[data-action="schedule.preview"]');
    expect(preview.attributes("disabled"), "typing must register as a draft change").toBeUndefined();
    await preview.trigger("click");
    await flushPromises();

    expect(port.previewSchedule).toHaveBeenCalledTimes(1);
    const sent = vi.mocked(port.previewSchedule).mock.calls[0][0];
    expect(sent.workspace).toBe(FOLDER);
    expect(sent.prompt).toBe("summarise yesterday's commits");
    expect(sent.label).toBe("nightly digest");
    expect(sent.everySec).toBe(21600);
  });
});
