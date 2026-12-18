// @vitest-environment jsdom
import { mount, flushPromises } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t } from "../../../i18n";
import { HttpError } from "../../../port/port";
import type { AgentPort } from "../../../port/port";
import type { HubPort } from "../../../port/hub";
import type { ConfigImportPlan, ConfigImportResult } from "../../../port/config_import";
import LegacyConfig from "./data-legacy-config.vue";

const SOURCE = "/home/you/.reasonix";

const plan: ConfigImportPlan = {
  source: SOURCE,
  entries: 3,
  categories: [
    { category: "config", entries: 1, items: ["config.toml"] },
    { category: "credentials", entries: 2, items: ["DEEPSEEK_API_KEY", "OTHER_KEY"] },
  ],
};

const result: ConfigImportResult = {
  source: SOURCE,
  backup: true,
  imported: 2,
  skipped: 1,
  failed: 0,
  categories: [{ category: "credentials", imported: 2, skipped: 1, failed: 0 }],
  items: [{ category: "credentials", rel: "DEEPSEEK_API_KEY", outcome: "imported" }],
};

function fakePort(over: Partial<Record<"configImportSources" | "configImportPlan" | "runConfigImport", () => Promise<unknown>>> = {}) {
  return {
    configImportSources: vi.fn(over.configImportSources ?? (async () => ({ sources: [{ path: SOURCE }] }))),
    configImportPlan: vi.fn(over.configImportPlan ?? (async () => plan)),
    runConfigImport: vi.fn(over.runConfigImport ?? (async () => result)),
  } as unknown as AgentPort;
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

function card(port: AgentPort) {
  const wrapper = mount(LegacyConfig, { props: { port } });
  opened.push(wrapper);
  return wrapper;
}

describe("the older-configuration row", () => {
  it("says so when this machine holds nothing to import from", async () => {
    const wrapper = card(fakePort({ configImportSources: async () => ({ sources: [] }) }));
    await flushPromises();

    expect(wrapper.text()).toContain(t("data.no_older_installation_was_found"));
  });

  it("shows what one install holds per category and what the run then did", async () => {
    const port = fakePort();
    const wrapper = card(port);
    await flushPromises();

    expect(wrapper.text()).toContain(SOURCE);

    await wrapper.get('[data-action="config-import.plan"]').trigger("click");
    await flushPromises();

    expect(port.configImportPlan).toHaveBeenCalledWith(SOURCE);
    expect(wrapper.text()).toContain(t("data.category_credentials"));
    expect(wrapper.text()).toContain(t("data.n_entries", { n: 2 }));

    await wrapper.get('[data-action="config-import.run"]').trigger("click");
    await flushPromises();

    expect(port.runConfigImport).toHaveBeenCalledWith(SOURCE);
    expect(wrapper.text()).toContain(t("data.imported_n_skipped_m_failed_k", { n: 2, m: 1, k: 0 }));
  });

  it("takes a folder the machine did not detect and plans it", async () => {
    const port = fakePort({ configImportSources: async () => ({ sources: [] }) });
    const hub = { pickFolder: vi.fn(async () => "/elsewhere/reasonix") } as unknown as HubPort;
    const wrapper = mount(LegacyConfig, { props: { port, hub } });
    opened.push(wrapper);
    await flushPromises();

    await wrapper.get('[data-action="config-import.pick"]').trigger("click");
    await flushPromises();

    expect(port.configImportPlan).toHaveBeenCalledWith("/elsewhere/reasonix");
    expect(wrapper.text()).toContain("/elsewhere/reasonix");
  });

  it("falls back to a typed path when the window has no folder picker", async () => {
    const port = fakePort({ configImportSources: async () => ({ sources: [] }) });
    const wrapper = card(port);
    await flushPromises();

    await wrapper.get('[data-action="config-import.pick"]').trigger("click");
    await flushPromises();
    await wrapper.get('input[data-action="config-import.path"]').setValue("/typed/reasonix");
    await wrapper.get('form[data-action="config-import.path"]').trigger("submit");
    await flushPromises();

    expect(port.configImportPlan).toHaveBeenCalledWith("/typed/reasonix");
  });

  it("surfaces a typed refusal in the reader's language and imports nothing", async () => {
    const refusal = new HttpError(400, "the source install could not be read", {
      code: "config.import_source_unreadable",
      error: "the source install could not be read",
    });
    const runConfigImport = vi.fn(async () => result);
    const wrapper = card(fakePort({ configImportPlan: async () => { throw refusal; }, runConfigImport }));
    await flushPromises();

    await wrapper.get('[data-action="config-import.plan"]').trigger("click");
    await flushPromises();

    expect(wrapper.text()).toContain(t("kernel.the_older_install_could_not"));
    expect(runConfigImport).not.toHaveBeenCalled();
  });
});
