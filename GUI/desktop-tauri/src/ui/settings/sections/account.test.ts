// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import { cleanup, render, waitFor } from "@testing-library/vue";
import { markRaw } from "vue";
import "../../testkit";
import { boot, t } from "../../../i18n";
import { MockHub } from "../../../port/mock_hub";
import { MockPort } from "../../../port/mock";
import type { AgentPort } from "../../../port/port";
import type { HubPort } from "../../../port/hub";
import type { SettingsProps } from "../../SettingsProps";
import Account from "./account.vue";

// The account page is what the version, log, community and sponsor blocks fold
// into, so it owes their anchors as well as its own sign-in group.
beforeEach(() => boot());
afterEach(() => cleanup());

const props = (): SettingsProps => {
  const port = markRaw(new MockPort()) as unknown as AgentPort;
  return {
    hub: markRaw(new MockHub()) as unknown as HubPort, onError: () => {}, port, networkPort: port,
    status: null, theme: "auto", reloadThemes: () => {}, onTheme: () => {}, contrast: "", weight: "",
    onWeight: () => {}, look: {} as never, onLook: () => {}, onContrast: () => {}, onClose: () => {},
    onChanged: () => {},
  };
};

const PAGE = ["account", "versions", "logs", "trace-export", "community", "sponsor"];
const CARD_TITLE = ".prefs-card > header > h3";

describe("the account page", () => {
  it("draws the account, version-and-diagnostics and about cards in that order", async () => {
    const { container } = render(Account, { props: { settingsProps: props() } });
    await waitFor(() => expect(container.querySelectorAll(CARD_TITLE).length).toBe(3));
    expect([...container.querySelectorAll(CARD_TITLE)].map((h) => h.textContent)).toEqual([
      t("settings.account"), t("settings.version_and_diagnostics"), t("settings.about"),
    ]);
  });

  it("draws every folded anchor once, under the page that folds it in", async () => {
    const { container } = render(Account, { props: { settingsProps: props() } });
    await waitFor(() => expect(container.querySelector('[data-setting="sponsor"]')).not.toBeNull());
    const anchors = [...container.querySelectorAll<HTMLElement>("[data-setting]")].map((el) => el.dataset.setting);
    expect(anchors.filter((id) => PAGE.includes(id ?? ""))).toEqual(PAGE);
  });

  it("names what an account is for where the sign-in read would sit", async () => {
    const { container } = render(Account, { props: { settingsProps: props() } });
    await waitFor(() => expect(container.querySelector("#set-account")).not.toBeNull());
    const group = container.querySelector<HTMLElement>("#set-account")!;
    expect(group.querySelector("h4")?.textContent).toBe(t("settings.account"));
    expect(group.querySelector(".hint")?.textContent).toBe(t("settings.account_hint"));
    expect(group.querySelector(".acct-note")?.textContent).toBe(t("settings.used_for_posting_to_the"));
    expect(group.querySelectorAll("button").length).toBe(0);
  });
});
