// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/vue";
import "../../testkit";
import { boot, t } from "../../../i18n";
import { HttpError } from "../../../port/http_error";
import { MockHub } from "../../../port/mock_hub";
import { MockPort } from "../../../port/mock";
import type { AgentPort } from "../../../port/port";
import type { SettingsProps } from "../../SettingsProps";
import Session from "./session.vue";

beforeEach(() => boot());
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const props = (port: AgentPort, over: Partial<SettingsProps> = {}): SettingsProps => ({
  hub: new MockHub() as never, onError: () => {}, port, status: null, theme: "auto",
  reloadThemes: () => {}, onTheme: () => {}, contrast: "", weight: "", onWeight: () => {},
  look: {} as never, onLook: () => {}, onContrast: () => {}, onClose: () => {},
  onChanged: () => {}, ...over,
});

const draw = (port: AgentPort) => render(Session, { props: { settingsProps: props(port) } });

const row = (container: Element) => container.querySelector<HTMLElement>("#set-turn-narration")!;

describe("the turn-narration row", () => {
  it("says the kernel refused rather than greying out a value it never gave", async () => {
    const port = new MockPort() as unknown as AgentPort;
    vi.spyOn(port, "turnNarrationSettings").mockRejectedValue(
      new HttpError(405, "/turn-narration-settings: 405", { code: "request.method_not_allowed", error: "nope" }),
    );
    const { container } = draw(port);
    await waitFor(() => expect(row(container).textContent).toContain(t("settings.could_not_read_the_narration")));

    // The refusal is the whole story: no radiogroup stands there asserting
    // "brief", which is the default this window invented, not an answer.
    expect(row(container).querySelector('[role="radiogroup"]')).toBeNull();
    expect(row(container).textContent).not.toContain(t("settings.detailed"));
  });

  it("draws the level the kernel answered and keeps the choice on the row", async () => {
    const port = new MockPort() as unknown as AgentPort;
    vi.spyOn(port, "turnNarrationSettings").mockResolvedValue({ level: "detailed", path: "/c.toml" });
    const { container } = draw(port);
    const group = await waitFor(() => {
      const g = row(container).querySelector('[role="radiogroup"]');
      expect(g).not.toBeNull();
      return g!;
    });
    expect(group.querySelector('[data-value="detailed"]')?.getAttribute("aria-checked")).toBe("true");
    expect(group.querySelector('[data-value="brief"]')?.getAttribute("aria-checked")).toBe("false");
  });

  it("shows the kernel's sentence when the write is refused, over the choice it kept", async () => {
    const port = new MockPort() as unknown as AgentPort;
    vi.spyOn(port, "turnNarrationSettings").mockResolvedValue({ level: "brief", path: "/c.toml" });
    const save = vi.spyOn(port, "saveTurnNarrationSettings").mockRejectedValue(
      new HttpError(403, "denied", { code: "config.read_only", error: "the config is read-only" }),
    );
    const { container } = draw(port);
    const detailed = await waitFor(() => {
      const b = row(container).querySelector<HTMLButtonElement>('[data-value="detailed"]');
      // Throw while it is missing: waitFor treats a returned null as an answer,
      // so a bare lookup here would resolve before the read has landed.
      expect(b, "the row draws the choices once the read lands").not.toBeNull();
      return b!;
    });
    await fireEvent.click(detailed);

    const why = await waitFor(() => {
      const w = container.querySelector<HTMLElement>('[role="alert"]');
      expect(w).not.toBeNull();
      return w!;
    });
    expect(save).toHaveBeenCalledWith("detailed");
    // The refused write puts nothing on the kernel's side: the row still reads
    // the level that is actually stored, not the one that was clicked.
    expect(why.textContent).toBeTruthy();
    expect(row(container).querySelector('[data-value="brief"]')?.getAttribute("aria-checked")).toBe("true");
  });
});
