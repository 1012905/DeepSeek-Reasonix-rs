import { afterEach, expect, it, vi } from "vitest";

// Host selection is cached at module load/use; each test needs a fresh module.

afterEach(() => vi.unstubAllGlobals());

const off = { dir: "", on: false, scope: "", supported: false };

it("does not offer a browser tab the machine's PATH", async () => {
  vi.resetModules();
  vi.stubGlobal("window", {});
  const { host } = await import("./host");
  expect(await host().tuiPath()).toEqual(off);
  expect(await host().setTuiPath(true)).toEqual(off);
});

it("treats a shell without the PATH switch as unsupported", async () => {
  vi.resetModules();
  vi.stubGlobal("window", { reasonixHost: { shell: "tauri", platform: "win32" } });
  const { host } = await import("./host");
  expect(await host().tuiPath()).toEqual(off);
  expect(await host().setTuiPath(false)).toEqual(off);
});

it("asks the Windows shell which PATH holds the bundled folder", async () => {
  vi.resetModules();
  let state = { dir: "C:\\Program Files\\Reasonix Studio\\bin\\rikkatui", on: false, scope: "", supported: true };
  const set = vi.fn(async (enabled: boolean) => {
    state = { ...state, on: enabled, scope: enabled ? "user" : "" };
    return state;
  });
  vi.stubGlobal("window", { reasonixHost: { shell: "tauri", platform: "win32", tuiPath: async () => state, setTuiPath: set } });
  const { host } = await import("./host");
  expect(await host().tuiPath()).toEqual(state);
  expect(await host().setTuiPath(true)).toEqual({ ...state, on: true, scope: "user" });
  expect(set).toHaveBeenCalledWith(true);
});