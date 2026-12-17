// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import "../../testkit";
import type { AgentPort } from "../../../port/port";
import type { HookCatalog, HookDryRun, HookEntry } from "../../../port/hook";
import type { SettingsProps } from "../../SettingsProps";
import Hooks from "./hooks.vue";

const RULE: HookEntry = { event: "PostToolUse", match: "edit_file", command: "gofmt -w .", scope: "global" };

function fakePort() {
  const catalog: HookCatalog = {
    hooks: [{ ...RULE }],
    sources: [],
    events: [
      { name: "PreToolUse", blocking: true, usesMatch: true },
      { name: "PostToolUse", blocking: false, usesMatch: true },
      { name: "Stop", blocking: false, usesMatch: false },
    ],
    // No project: only the user scope is offered, so the saved scope is known.
    projectPath: "",
    globalPath: "~/.reasonix/settings.json",
  };
  const dryRun: HookDryRun = { decision: "pass", exitCode: 0, timedOut: false, durationMs: 4, blocks: false };
  return {
    hooks: vi.fn(async () => ({ ...catalog, hooks: catalog.hooks.map((h) => ({ ...h })) })),
    saveHooks: vi.fn(async () => {}),
    dryRunHook: vi.fn(async () => dryRun),
  } as unknown as AgentPort & { saveHooks: ReturnType<typeof vi.fn> };
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

const props = (port: AgentPort): SettingsProps => ({
  hub: {} as never, onError: () => {}, port, status: null, theme: "auto",
  reloadThemes: () => {}, onTheme: () => {}, contrast: "", weight: "", onWeight: () => {},
  look: {} as never, onLook: () => {}, onContrast: () => {}, onClose: () => {},
  onChanged: () => {},
});

// The three rule fields are the expert editor's whole write path, and none of
// them carries the draft to the kernel until Save is pressed — so a control whose
// @input never reached the draft shows up as a saved rule still holding the text
// it was seeded with.
async function editor(port: AgentPort) {
  const wrapper = mount(Hooks, { props: { settingsProps: props(port) } });
  opened.push(wrapper);
  await flushPromises();
  await wrapper.get('[data-action="hooks.expert"]').trigger("click");
  return wrapper;
}

const savedRule = (port: ReturnType<typeof fakePort>) => {
  expect(port.saveHooks).toHaveBeenCalledTimes(1);
  return vi.mocked(port.saveHooks).mock.calls[0][1][0];
};

describe("the hook rule editor's three fields", () => {
  it("keeps the command that was typed and saves it", async () => {
    const port = fakePort();
    const wrapper = await editor(port);

    await wrapper.get('[data-action="hooks.command"]').setValue("cargo fmt --all");
    await wrapper.get('[data-action="hooks.save"]').trigger("click");
    await flushPromises();

    expect(savedRule(port).command).toBe("cargo fmt --all");
  });

  it("keeps the matcher that was typed and saves it", async () => {
    const port = fakePort();
    const wrapper = await editor(port);

    await wrapper.get('[data-action="hooks.match"]').setValue("edit_file|write_file|multi_edit");
    await wrapper.get('[data-action="hooks.save"]').trigger("click");
    await flushPromises();

    expect(savedRule(port).match).toBe("edit_file|write_file|multi_edit");
  });

  it("keeps the event that was picked and saves it", async () => {
    const port = fakePort();
    const wrapper = await editor(port);

    await wrapper.get('[data-action="hooks.event"]').setValue("PreToolUse");
    await wrapper.get('[data-action="hooks.save"]').trigger("click");
    await flushPromises();

    expect(savedRule(port).event).toBe("PreToolUse");
  });
});
