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
import type { ChangedSettings } from "../../../port/boundary";
import type { SettingsProps } from "../../SettingsProps";
import Common from "./common.vue";
import Advanced from "./advanced.vue";
import { ELSEWHERE } from "../../prefsnav";

// The changed-key read is the answer to "why does this machine behave differently
// from a fresh install". It is a card of its own on the common page, and the card
// stays out of the way until the read answers: no read is not a finding.
beforeEach(() => boot());
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const port = (read: () => Promise<ChangedSettings>): AgentPort => {
  const p = markRaw(new MockPort()) as unknown as AgentPort;
  vi.spyOn(p, "changedSettings").mockImplementation(read);
  return p;
};

const props = (p: AgentPort): SettingsProps => ({
  hub: markRaw(new MockHub()) as unknown as HubPort, onError: () => {}, port: p, networkPort: p,
  status: null, theme: "auto", reloadThemes: () => {}, onTheme: () => {}, contrast: "", weight: "",
  onWeight: () => {}, look: {} as never, onLook: () => {}, onContrast: () => {}, onClose: () => {},
  onChanged: () => {},
});

const card = (root: Element, title: string) =>
  [...root.querySelectorAll<HTMLElement>(".prefs-card")]
    .find((el) => el.querySelector(":scope > header > h3")?.textContent === title);

describe("what this machine changed from the defaults", () => {
  it("is its own card on the common page, with the count and the key list", async () => {
    const read: ChangedSettings = { keys: ["ui.fold_turn_work", "agent.effort"], path: "/x/config.toml" };
    const { container } = render(Common, { props: { settingsProps: props(port(() => Promise.resolve(read))) } });
    await waitFor(() => expect(card(container, t("settings.changed_settings"))).toBeDefined());
    const el = card(container, t("settings.changed_settings"))!;
    expect(el.querySelector(".srow-name")?.textContent).toBe(t("settings.n_differ_from_the_defaults", { n: 2 }));
    expect(el.querySelector(".changed-keys")).toBeNull();
    expect(el.textContent).not.toContain("/x/config.toml");

    await fireEvent.click(el.querySelector<HTMLElement>('[data-action="settings.changed-toggle"]')!);
    expect([...el.querySelectorAll(".changed-keys li")].map((li) => li.textContent)).toEqual(["ui.fold_turn_work", "agent.effort"]);
  });

  it("offers nothing to look at when every setting is the default", async () => {
    const { container } = render(Common, { props: { settingsProps: props(port(() => Promise.resolve({ keys: [], path: "/x/config.toml" }))) } });
    await waitFor(() => expect(card(container, t("settings.changed_settings"))).toBeDefined());
    const el = card(container, t("settings.changed_settings"))!;
    expect(el.querySelector(".srow-name")?.textContent).toBe(t("settings.every_setting_is_the_default"));
    expect(el.querySelector('[data-action="settings.changed-toggle"]')).toBeNull();
  });

  it("says nothing while the read is out, and nothing about why when it fails", async () => {
    const pending = render(Common, { props: { settingsProps: props(port(() => new Promise<ChangedSettings>(() => {}))) } });
    expect(card(pending.container, t("settings.changed_settings"))).toBeUndefined();
    cleanup();

    const failed = render(Common, {
      props: { settingsProps: props(port(() => Promise.reject(new Error("settings.local_runtime_required")))) },
    });
    await waitFor(() => expect(failed.container.querySelectorAll(".prefs-card").length).toBeGreaterThan(0));
    expect(card(failed.container, t("settings.changed_settings"))).toBeUndefined();
    expect(failed.container.textContent).not.toContain(t("settings.changed_settings"));
  });

  it("is not on the advanced page, which holds only what has no screen of its own", async () => {
    ELSEWHERE.push("agent.some_retired_key");
    try {
      const { container } = render(Advanced, { props: { settingsProps: props(port(() => Promise.resolve({ keys: ["a.b"], path: "/x" }))) } });
      await waitFor(() => expect(container.querySelectorAll('[data-setting="elsewhere"] .lrow').length).toBe(1));
      const rows = container.querySelectorAll<HTMLElement>('[data-setting="elsewhere"] .lrow');
      expect(rows[0].querySelector(".ds")?.textContent).toBe("agent.some_retired_key");
      expect(rows[0].querySelector(".sc")?.textContent).toBe(t("settings.previous_desktop_app"));
      expect(container.querySelector(".changed-keys")).toBeNull();
      expect(container.querySelectorAll(".prefs-card").length).toBe(0);
    } finally {
      ELSEWHERE.length = 0;
    }
  });
});
