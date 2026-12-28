// @vitest-environment jsdom
import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t } from "../../../i18n";
import { HttpError } from "../../../port/port";
import type { AgentPort } from "../../../port/port";
import type { ShellOption, ShellSettings } from "../../../port/shell";
import ShellPane from "./tools-shell.vue";

const bash: ShellOption = { name: "bash", path: "C:/Program Files/Git/bin/bash.exe", supportsAndAnd: true, prefer: "bash" };

const settings = (): ShellSettings => ({
  prefer: "auto",
  effective: bash,
  auto: bash,
  options: [bash],
  platform: "windows",
});

function fakePort(saveShell: (prefer: string, path: string) => Promise<ShellSettings>) {
  return {
    shell: vi.fn(async () => settings()),
    saveShell: vi.fn(saveShell),
  } as unknown as AgentPort;
}

const refused = (code: string) =>
  vi.fn(async () => {
    throw new HttpError(code === "shell.rebuild_unavailable" ? 409 : 500, "fixture fallback", { code, error: "fixture fallback" });
  });

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

async function paneThatFailedToSave(saveShell: (prefer: string, path: string) => Promise<ShellSettings>) {
  const wrapper = mount(ShellPane, { props: { port: fakePort(saveShell), onChanged: vi.fn() } });
  opened.push(wrapper);
  await flushPromises();
  await wrapper.get('[data-action="shell.executor"][data-value="bash"]').trigger("click");
  await flushPromises();
  return wrapper.get(".find");
}

// The kernel answers a landed /shell save with 409 shell.rebuild_unavailable, so
// the affordance has to say "saved, not applied yet" rather than an error.
describe("the shell pane's refused save", () => {
  it("warns that the interpreter was saved and is not applied yet", async () => {
    const note = await paneThatFailedToSave(refused("shell.rebuild_unavailable"));
    expect(note.attributes("data-lvl")).toBe("warn");
    expect(note.attributes("role")).toBe("status");
    expect(note.text()).toContain(t("common.saved_not_applied_yet"));
  });

  it("keeps a save that never landed an error", async () => {
    const note = await paneThatFailedToSave(refused("shell.save_failed"));
    expect(note.attributes("data-lvl")).toBe("err");
    expect(note.attributes("role")).toBe("alert");
    expect(note.text()).toContain(t("common.that_did_not_go_through"));
  });
});
