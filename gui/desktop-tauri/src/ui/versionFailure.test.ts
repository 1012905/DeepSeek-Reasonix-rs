// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
import { boot, STORAGE } from "../i18n";
import { MESSAGES } from "../i18n/msg";
import type { UpdateProgress } from "../port/port";
import { catalogFailureCopy, failureCopy } from "./versionFailure";

const speak = (lang: "zh" | "en") => {
  localStorage.setItem(STORAGE, lang);
  boot();
};
const after = (code: string): UpdateProgress => ({ version: "9.9.9", phase: "error", received: 0, total: 0, code });
// The pane draws these with the full-installer link instead of a retry prompt.
const ACTS = ["update.catalog_tls_untrusted", "update.download_stalled", "update.no_package", "update.installer_failed", "update.not_applied", "update.install_rejected"];
const WAITS = ["update.catalog_unreachable", "update.download_failed", "update.signature_invalid", "update.disk", "update.host_rejected", "update.redirect_refused", "update.too_large"];

describe("what a version move that failed says about it", () => {
  afterEach(() => speak("zh"));

  it("resolves the untrusted-catalogue code to its own words in both languages", () => {
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      expect(failureCopy(after("update.catalog_tls_untrusted"), "1.0.0")).toEqual({
        title: MESSAGES["about.the_certificate_for_the_version"][lang],
        why: MESSAGES["about.a_local_proxy_intercepted_the"][lang],
        manual: true,
      });
    }
  });

  it("names the interception to undo rather than a network to wait out", () => {
    speak("zh");
    const zh = failureCopy(after("update.catalog_tls_untrusted"), "1.0.0");
    speak("en");
    const en = failureCopy(after("update.catalog_tls_untrusted"), "1.0.0");
    expect(zh.why).toContain("代理");
    expect(en.why.toLowerCase()).toContain("proxy");
    expect(`${zh.title}${zh.why}${en.title}${en.why}`).not.toMatch(/about\./);
    expect(zh.why).not.toMatch(/稍后重试|重试即可/);
    expect(en.why).not.toMatch(/try again later/);
    expect(zh.title).not.toBe(failureCopy(after("update.catalog_unreachable"), "1.0.0").title);
  });

  it("keeps the codes apart by what they ask of the person", () => {
    speak("zh");
    for (const code of ACTS) expect(failureCopy(after(code), "1.0.0").manual, code).toBe(true);
    for (const code of WAITS) expect(failureCopy(after(code), "1.0.0").manual, code).toBe(false);
  });

  it("still falls through to the default copy for a code it has never seen", () => {
    speak("zh");
    const unlisted = failureCopy(after("update.catalog_tls_untrusted_x"), "1.0.0");
    expect(unlisted).toEqual({
      title: MESSAGES["about.switching_to_v_failed"].zh.replace("{v}", "9.9.9"),
      why: MESSAGES["about.the_running_version_was_not"].zh,
      manual: false,
    });
    expect(unlisted).not.toEqual(failureCopy(after("update.catalog_tls_untrusted"), "1.0.0"));
  });

  // The version page reads the catalog failure off the hub, where there is no
  // in-flight version to name — so it has its own entry point, not the progress one.
  it("says the same thing about an untrusted chain whoever asks", () => {
    speak("zh");
    const hub = catalogFailureCopy("update.catalog_tls_untrusted", "update.catalog_tls_untrusted: github.com");
    expect(hub).toEqual(failureCopy({ ...after("update.catalog_tls_untrusted"), version: "" }, ""));
    expect(hub.why).toContain("代理");
  });

  it("keeps the reachability wording when the hub names no code at all", () => {
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      for (const code of [undefined, "update.catalog_unreachable", "update.something_new"]) {
        const copy = catalogFailureCopy(code, "client error (Connect)");
        expect(copy, String(code)).toEqual({
          title: MESSAGES["about.cannot_reach_the_version_index"][lang],
          why: MESSAGES["about.err_nothing_local_is_affected"][lang].replace("{err}", "client error (Connect)"),
          manual: false,
        });
      }
    }
  });
});
