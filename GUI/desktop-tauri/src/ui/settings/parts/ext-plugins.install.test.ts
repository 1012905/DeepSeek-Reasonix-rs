// @vitest-environment jsdom
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { cleanup, fireEvent, render, waitFor } from "@testing-library/vue";
import "../../testkit";
import { boot, t } from "../../../i18n";
import { MockPort } from "../../../port/mock";
import type { AgentPort } from "../../../port/port";
import type { PluginPlan } from "../../../port/plugin";
import ExtPlugins from "./ext-plugins.vue";

beforeEach(() => boot());
afterEach(() => { cleanup(); vi.restoreAllMocks(); });

const PLAN: PluginPlan = {
  ok: true, status: "planned", applied: false, source: "https://example.test/pack", planId: "low:sha256:x",
  actions: [{ kind: "skill", action: "install_skill", status: "planned", riskLevel: "low", name: "draft" }],
};

const find = (container: Element, selector: string) =>
  waitFor(() => {
    const el = container.querySelector<HTMLElement>(selector);
    expect(el, selector).not.toBeNull();
    return el!;
  });

const outcome = async (install: PluginPlan) => {
  const port = new MockPort() as unknown as AgentPort;
  vi.spyOn(port, "planPlugin").mockResolvedValue(PLAN);
  vi.spyOn(port, "installPlugin").mockResolvedValue(install);
  const { container } = render(ExtPlugins, { props: { port, onChanged: () => {} } });
  await fireEvent.click(await find(container, '[data-action="extensions.add"]'));
  await fireEvent.update(await find(container, "textarea.paste"), "https://example.test/pack");
  await fireEvent.click(await find(container, '[data-action="extensions.inspect"]'));
  await fireEvent.click(await find(container, '[data-action="extensions.install"]'));
  return (await find(container, '[data-stage="done"] .find .t')).textContent ?? "";
};

describe("what the plugin installer says once the kernel answers", () => {
  it("calls a clean install an install", async () => {
    expect(await outcome({ ok: true, status: "done", applied: true })).toBe(t("ext.installed_the_next_turn_can"));
  });

  it("names the reason the runtime did not reload", async () => {
    const said = await outcome({ ok: true, status: "done", applied: true, reloadError: "a turn is still running" });
    expect(said).toContain("a turn is still running");
    expect(said).not.toContain("{reason}");
  });

  it("still calls a refused install a refusal", async () => {
    expect(await outcome({ ok: false, status: "failed", applied: false })).toBe(t("ext.not_all_items_were_installed"));
  });
});
