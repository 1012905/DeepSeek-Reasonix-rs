// @vitest-environment jsdom
import { flushPromises, mount } from "@vue/test-utils";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t } from "../../../i18n";
import { HttpError } from "../../../port/http_error";
import { MockPort } from "../../../port/mock";
import type { UpdateProgress, VersionHub } from "../../../port/version";
import { releasePage, releasesPage } from "../../versionFailure";
import Versions from "./data-versions.vue";

const idle: UpdateProgress = { version: "", phase: "idle", received: 0, total: 0 };

const hub = (over: Partial<VersionHub> = {}): VersionHub => ({
  current: "2.20.0",
  pinned: "",
  stalePin: false,
  latest: "2.21.0",
  newer: true,
  versions: [
    { version: "2.21.0", tag: "studio-v2.21.0", publishedAt: days(0), hasNotes: true, current: false, older: false },
    { version: "2.20.0", tag: "studio-v2.20.0", publishedAt: days(9), hasNotes: true, current: true, older: false },
    { version: "2.19.1", tag: "studio-v2.19.1", publishedAt: days(26), hasNotes: false, current: false, older: true },
    { version: "2.19.0", tag: "studio-v2.19.0", publishedAt: days(44), hasNotes: true, current: false, older: true },
    { version: "2.18.4", tag: "studio-v2.18.4", publishedAt: days(71), hasNotes: true, current: false, older: true },
    { version: "2.18.3", tag: "studio-v2.18.3", publishedAt: days(96), hasNotes: false, current: false, older: true },
  ],
  ...over,
});

// Ages the panel folds into a calendar date have to sit in the past, and a
// fixture frozen at one instant reads differently the day it is re-recorded.
function days(n: number): string {
  return new Date(Date.now() - n * 86_400_000).toISOString();
}

const opened: ReturnType<typeof mount>[] = [];
afterEach(() => { while (opened.length > 0) opened.pop()?.unmount(); });

function panel(over: Partial<VersionHub> = {}, go?: (v: string) => Promise<void>) {
  const versions = vi.fn(async () => hub(over));
  const wrapper = mount(Versions, {
    props: {
      versions,
      pinVersion: vi.fn(async () => {}),
      goToVersion: go ?? vi.fn(async () => {}),
      cancelVersion: vi.fn(async () => {}),
      restartToVersion: vi.fn(async () => {}),
      onUpdateProgress: (cb: (p: UpdateProgress) => void) => { cb(idle); return () => {}; },
    },
  });
  opened.push(wrapper);
  return { wrapper, versions };
}

describe("the version panel over a published hub", () => {
  it("draws the history newest first and folds what is past the third older row", async () => {
    const { wrapper } = panel();
    await flushPromises();

    const rows = wrapper.findAll(".vrow");
    expect(rows.map((r) => r.get(".nm").text())).toEqual([
      "2.21.0", "2.20.0", "2.19.1", "2.19.0", "2.18.4",
    ]);
    expect(wrapper.get("[data-action='versions.more']").text()).toBe(t("about.show_n_earlier_versions", { n: 1 }));

    await wrapper.get("[data-action='versions.more']").trigger("click");
    expect(wrapper.findAll(".vrow")).toHaveLength(6);
  });

  // A row the catalog carries states when it landed; the running one states that
  // it is running rather than an age.
  it("dates every row the catalog published and marks where the machine is", async () => {
    const { wrapper } = panel();
    await flushPromises();

    const rows = wrapper.findAll(".vrow");
    expect(rows[1].get(".nm").text()).toBe("2.20.0");
    expect(rows[1].attributes("data-on")).toBe("");
    expect(rows[1].get(".sc").text()).toBe(t("common.n_days_ago", { n: 9 }));
    expect(rows[0].get(".sc").text()).toBe(t("common.today"));
    expect(rows[2].get(".sa").text()).toBe(t("about.roll_back_to_this_version"));
    expect(rows[0].get(".sa").text()).toBe(t("about.install_this_version"));
  });

  // The offer the person has not asked for must not sit under a withdrawal: the
  // release it names is the one that was pulled.
  it("names the withdrawal and its reason, and stops offering the release it covered", async () => {
    const { wrapper } = panel({ withdrawn: { version: "2.21.0", reason: "the installer does not verify on Windows ARM" } });
    await flushPromises();

    const warning = wrapper.get("[role='alert']");
    expect(warning.text()).toContain(t("about.v_was_withdrawn", { v: "2.21.0" }));
    expect(warning.text()).toContain("the installer does not verify on Windows ARM");
    expect(wrapper.text()).not.toContain(t("about.v_is_out", { v: "2.21.0" }));
  });

  it("reads a hold as stale when the pinned release is not what runs", async () => {
    const { wrapper } = panel({ pinned: "2.21.0", stalePin: true });
    await flushPromises();

    expect(wrapper.text()).toContain(t("about.pinned_to_pinned_what_is", { pinned: "2.21.0", current: "2.20.0" }));
    expect(wrapper.text()).not.toContain(t("about.pinned_to_v_newer_versions", { v: "2.21.0" }));
    expect(wrapper.text()).not.toContain(t("about.v_is_out", { v: "2.21.0" }));
  });

  it("holds a live pin quietly and keeps the row pin off a held build", async () => {
    const { wrapper } = panel({ pinned: "2.20.0" });
    await flushPromises();

    expect(wrapper.text()).toContain(t("about.pinned_to_v_newer_versions", { v: "2.20.0" }));
    const running = wrapper.findAll(".vrow")[1];
    expect(running.get(".nm").text()).toBe("2.20.0");
    expect(running.find("[data-action='versions.pin']").exists()).toBe(false);
  });
});

// A channel that answers nothing is not always a network: a build whose compiled-in
// address has gone reads this way forever. The row is what the person can act on.
describe("the version panel over a catalog read that failed", () => {
  it("hands the person the full installer and promises them no retry", async () => {
    const err = "update.catalog_unreachable: catalog answered HTTP 404 Not Found";
    const { wrapper } = panel({ latest: "", newer: false, versions: [], err, errCode: "update.catalog_unreachable" });
    await flushPromises();

    const why = wrapper.get(".find[data-lvl='warn'] .why");
    expect(why.text()).toContain(t("about.err_nothing_local_is_affected", { err }));
    expect(why.text()).not.toMatch(/重试|稍后|try again|retry/i);

    const link = why.get("[data-action='versions.full-installer']");
    expect(link.text()).toBe(t("about.download_the_full_installer"));
    expect(link.attributes("href")).toBe(releasesPage());
  });
});

// A refusal that arrives at the click carries the same code the pipeline records
// for the same move, so the row has to read it: a release the publisher pulled and
// a build with no package for this machine ask for different next moves, and both
// collapsed into the default wording until the code survived the catch.
describe("the version panel over a move refused before it started", () => {
  async function refusedRow(code: string) {
    const { wrapper } = panel({}, async () => {
      throw new HttpError(409, "the kernel's own detail", { code });
    });
    await flushPromises();
    await wrapper.findAll(".vrow")[0].get("[data-action='versions.activate']").trigger("click");
    await flushPromises();
    return wrapper.get(".find[data-lvl='warn']");
  }

  it("tells the person to pick another release for a withdrawn one, installerless", async () => {
    const row = await refusedRow("update.withdrawn");

    expect(row.text()).toContain(t("about.switching_to_v_failed", { v: "2.21.0" }));
    expect(row.text()).toContain(t("about.pick_a_version_below"));
    expect(row.text()).not.toContain(t("about.the_running_version_was_not"));
    expect(row.find("[data-action='versions.full-installer']").exists()).toBe(false);
  });

  it("keeps a refusal's own wording for the code it carried", async () => {
    const row = await refusedRow("update.no_package");

    expect(row.text()).toContain(t("about.v_has_no_package_for", { v: "2.21.0" }));
    expect(row.text()).toContain(t("about.this_version_publishes_no_automatically"));
    expect(row.text()).not.toContain(t("about.the_running_version_was_not"));
    expect(row.get("[data-action='versions.full-installer']").attributes("href")).toBe(releasePage("2.21.0"));
  });
});

// The fixture is what a window without a kernel renders, so it is the only
// place the declared shape is walked end to end. sessionStorage is the knob
// mock_feedback.ts already uses for the same purpose.
describe("the demo fixture over a published hub", () => {
  afterEach(() => sessionStorage.removeItem("rx-mock-versions-hub"));

  function fromPort() {
    const port = new MockPort();
    const wrapper = mount(Versions, {
      props: {
        versions: (refresh?: boolean) => port.versions(refresh),
        pinVersion: vi.fn(async () => {}),
        goToVersion: vi.fn(async () => {}),
        cancelVersion: vi.fn(async () => {}),
        restartToVersion: vi.fn(async () => {}),
        onUpdateProgress: (cb: (p: UpdateProgress) => void) => { cb(idle); return () => {}; },
      },
    });
    opened.push(wrapper);
    return wrapper;
  }

  it("lists a real history with a tag, a date and a notes flag per row", async () => {
    const wrapper = fromPort();
    await flushPromises();

    const hub = await new MockPort().versions();
    expect(hub.versions.length).toBeGreaterThan(3);
    for (const entry of hub.versions) {
      expect(entry.tag).toBe(`studio-v${entry.version}`);
      expect(Number.isNaN(Date.parse(entry.publishedAt))).toBe(false);
      expect(typeof entry.hasNotes).toBe("boolean");
    }
    expect(wrapper.findAll(".vrow").length).toBeGreaterThan(3);
  });

  it("renders the withdrawal the knob selects, reason and all", async () => {
    sessionStorage.setItem("rx-mock-versions-hub", "withdrawn");
    const wrapper = fromPort();
    await flushPromises();

    const hub = await new MockPort().versions();
    expect(hub.withdrawn?.reason).toBeTruthy();
    expect(wrapper.text()).toContain(t("about.v_was_withdrawn", { v: hub.withdrawn?.version ?? "" }));
    expect(wrapper.text()).toContain(hub.withdrawn?.reason ?? "absent");
    expect(wrapper.text()).not.toContain(t("about.v_is_out", { v: hub.latest }));
  });

  it("renders the stale hold the knob selects", async () => {
    sessionStorage.setItem("rx-mock-versions-hub", "stale-pin");
    const wrapper = fromPort();
    await flushPromises();

    const hub = await new MockPort().versions();
    expect(hub.pinned).toBeTruthy();
    expect(hub.stalePin).toBe(true);
    expect(wrapper.text()).toContain(t("about.pinned_to_pinned_what_is", { pinned: hub.pinned, current: hub.current }));
  });
});
