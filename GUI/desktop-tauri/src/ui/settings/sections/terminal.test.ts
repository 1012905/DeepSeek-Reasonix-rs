// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/vue";
import { markRaw } from "vue";
import "../../testkit";
import { boot, t } from "../../../i18n";
import { MockHub } from "../../../port/mock_hub";
import { MockPort } from "../../../port/mock";
import type { AgentPort } from "../../../port/port";
import type { HubPort } from "../../../port/hub";
import type { TuiPathInfo } from "../../../port/host";
import type { SettingsProps } from "../../SettingsProps";
import Terminal from "./terminal.vue";

const DIR = "C:\\Program Files\\Reasonix Studio\\bin\\rikkatui";
const api = { shell: "tauri", platform: "win32", tuiPath: vi.fn(), setTuiPath: vi.fn() };

const props = (): SettingsProps => {
  const port = markRaw(new MockPort()) as unknown as AgentPort;
  return {
    hub: markRaw(new MockHub()) as unknown as HubPort, onError: () => {}, port, networkPort: port,
    status: null, theme: "auto", reloadThemes: () => {}, onTheme: () => {}, contrast: "", weight: "",
    onWeight: () => {}, look: {} as never, onLook: () => {}, onContrast: () => {}, onClose: () => {},
    onChanged: () => {},
  };
};

const info = (patch: Partial<TuiPathInfo> = {}): TuiPathInfo => ({ dir: DIR, on: false, scope: "", supported: true, ...patch });
const toggleOf = (c: Element) => c.querySelector<HTMLButtonElement>('button[role="switch"]');
const stateText = (c: Element) => c.querySelector(".tui-state")?.textContent ?? "";

beforeEach(() => {
  boot();
  api.tuiPath.mockReset();
  api.setTuiPath.mockReset();
  vi.stubGlobal("reasonixHost", api);
});
afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
});

describe("the terminal page", () => {
  it("places the RikkaTUI introduction before the PATH switch", async () => {
    api.tuiPath.mockResolvedValue(info());
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(toggleOf(container)).not.toBeNull());
    expect([...container.querySelectorAll<HTMLElement>("[data-setting]")].map((el) => el.dataset.setting))
      .toEqual(["rikkatui", "rikkatui-path"]);
    const cmd = container.querySelector(".tui-cmd")!;
    expect(cmd.querySelector("kbd")?.textContent).toBe("rstui");
    expect(cmd.textContent).toContain(t("terminal.cmd_prefix"));
    expect(cmd.textContent).toContain(t("terminal.cmd_suffix"));
    expect(container.querySelectorAll(".tui-feat").length).toBe(3);
    const shot = container.querySelector<HTMLImageElement>(".tui-shot img");
    expect(shot?.getAttribute("alt")).toBe(t("terminal.shot_alt"));
    expect(shot?.getAttribute("src")).not.toBe("");
  });

  it("reads PATH from the shell and flips the switch back through it", async () => {
    api.tuiPath.mockResolvedValue(info());
    api.setTuiPath.mockResolvedValue(info({ on: true, scope: "user" }));
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(toggleOf(container)).not.toBeNull());
    const toggle = toggleOf(container)!;
    expect(toggle.getAttribute("aria-checked")).toBe("false");
    expect(toggle.dataset.value).toBe("off");
    expect(container.querySelector(".tui-dirline code")?.textContent).toBe(DIR);
    expect(stateText(container)).toContain(t("terminal.path_off"));
    expect(container.querySelector(".tui-dot")?.hasAttribute("data-on")).toBe(false);
    await fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("true"));
    expect(api.setTuiPath).toHaveBeenCalledWith(true);
    expect(toggle.dataset.value).toBe("on");
    expect(stateText(container)).toContain(t("terminal.path_on_user"));
    expect(container.querySelector(".tui-dot")?.hasAttribute("data-on")).toBe(true);
  });

  it("names the system PATH when that is the one carrying the folder, and turns it off through the shell", async () => {
    api.tuiPath.mockResolvedValue(info({ on: true, scope: "system" }));
    api.setTuiPath.mockResolvedValue(info({ on: true, scope: "user" }));
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(toggleOf(container)).not.toBeNull());
    expect(stateText(container)).toContain(t("terminal.path_on_system"));
    await fireEvent.click(toggleOf(container)!);
    await waitFor(() => expect(api.setTuiPath).toHaveBeenCalledWith(false));
    await waitFor(() => expect(stateText(container)).toContain(t("terminal.path_on_user")));
  });

  it("says why when the shell refuses the change, and keeps the switch where the machine is", async () => {
    api.tuiPath.mockResolvedValue(info());
    api.setTuiPath.mockRejectedValue(new Error("access denied"));
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(toggleOf(container)).not.toBeNull());
    await fireEvent.click(toggleOf(container)!);
    await waitFor(() => expect(container.querySelector('[role="alert"]')?.textContent).toContain(t("terminal.path_failed", { why: "access denied" })));
    expect(toggleOf(container)!.getAttribute("aria-checked")).toBe("false");
  });

  it("turns the shell's refusal into words the reader knows", async () => {
    api.tuiPath.mockResolvedValue(info({ on: true, scope: "system" }));
    api.setTuiPath.mockRejectedValue("access-denied");
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(toggleOf(container)).not.toBeNull());
    await fireEvent.click(toggleOf(container)!);
    await waitFor(() => expect(container.querySelector('[role="alert"]')?.textContent).toContain(t("terminal.path_failed", { why: t("terminal.path_needs_admin") })));
  });

  it("says why when PATH cannot be read at all", async () => {
    api.tuiPath.mockRejectedValue(new Error("registry error 2"));
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(container.querySelector('[role="alert"]')?.textContent).toContain(t("terminal.path_unreadable", { why: "registry error 2" })));
    expect(toggleOf(container)).toBeNull();
  });

  it("shows only the explanation where the shell has no PATH to edit", async () => {
    api.tuiPath.mockResolvedValue({ dir: "", on: false, scope: "", supported: false });
    const { container } = render(Terminal, { props: { settingsProps: props() } });
    await waitFor(() => expect(container.textContent).toContain(t("terminal.path_unsupported")));
    expect(toggleOf(container)).toBeNull();
    expect(container.querySelector('[role="alert"]')).toBeNull();
  });
});