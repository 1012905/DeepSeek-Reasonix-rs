// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/vue";
import "../../testkit";
import { boot, t } from "../../../i18n";
import { MockPort } from "../../../port/mock";
import type { AgentPort } from "../../../port/port";
import type { SettingsProps } from "../../SettingsProps";
import Persona from "./persona.vue";

beforeEach(() => boot());
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const MB = 1024 * 1024;

const draw = async (port: AgentPort) => {
  const props: SettingsProps = {
    hub: {} as never, onError: () => {}, port, status: null, theme: "auto",
    reloadThemes: () => {}, onTheme: () => {}, contrast: "", weight: "", onWeight: () => {},
    look: {} as never, onLook: () => {}, onContrast: () => {}, onClose: () => {}, onChanged: () => {},
  };
  const view = render(Persona, { props: { settingsProps: props } });
  const field = await waitFor(() => {
    const el = view.container.querySelector('input[type="file"]');
    expect(el).not.toBeNull();
    return el!;
  });
  return { ...view, field };
};

const oversized = async () => {
  const port = new MockPort() as unknown as AgentPort;
  const imported = vi.spyOn(port, "importAgentPreset");
  const { container, field } = await draw(port);
  const file = new File([new Uint8Array(5 * MB)], "big.json", { type: "application/json" });
  Object.defineProperty(field, "files", { value: [file], configurable: true });
  await fireEvent.change(field);
  const alert = await waitFor(() => {
    const el = container.querySelector('p.find[data-lvl="err"]');
    expect(el).not.toBeNull();
    return el!;
  });
  return { imported, text: alert.textContent ?? "", role: alert.getAttribute("role") };
};

describe("importing an oversized preset file", () => {
  it("names the size the file has to come down to", async () => {
    const { text } = await oversized();
    expect(text).toBe(t("persona.the_preset_file_is_too", { limit: 4 }));
    expect(text).toContain("4 MB");
  });

  it("leaves no placeholder for the reader to interpret", async () => {
    const { text, role } = await oversized();
    expect(text).not.toMatch(/\{\w+\}/);
    expect(role).toBe("alert");
  });

  it("refuses the file before the kernel sees it", async () => {
    const { imported } = await oversized();
    expect(imported).not.toHaveBeenCalled();
  });
});
