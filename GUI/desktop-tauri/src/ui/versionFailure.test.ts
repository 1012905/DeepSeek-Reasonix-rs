// @vitest-environment jsdom
import { afterEach, describe, expect, it } from "vitest";
// The two withdrawal codes are the kernel's to name, so they are read out of its
// source rather than retyped: a rename on that side lands here as an arm that no
// longer matches, which is exactly the break this file exists to catch.
import kernelUpdater from "../../../../Core/crates/serve/src/updater/mod.rs?raw";
import { boot, STORAGE } from "../i18n";
import { MESSAGES } from "../i18n/msg";
import type { UpdateProgress } from "../port/port";
import { catalogFailureCopy, failureCopy, releasePage, releasesPage } from "./versionFailure";

const kernelCode = (name: string): string => {
  const found = kernelUpdater.match(new RegExp(`pub const ${name}: &str = "([^"]*)";`));
  if (!found) throw new Error(`${name} is no longer a &str constant in the kernel's updater`);
  return found[1];
};
const WITHDRAWN = kernelCode("CODE_WITHDRAWN");
const UNCONFIRMED = kernelCode("CODE_WITHDRAWAL_UNCONFIRMED");

const speak = (lang: "zh" | "en") => {
  localStorage.setItem(STORAGE, lang);
  boot();
};
const after = (code: string): UpdateProgress => ({ version: "9.9.9", phase: "error", received: 0, total: 0, code });
// The pane draws these with the full-installer link instead of a retry prompt.
// A dead channel address is here too: the same read that fails forever for the
// version page fails forever mid-move, so neither row may promise a retry.
// update.withdrawn belongs to neither set — no retry works, and the build it
// names is the one that must not be fetched — so it has its own case below.
// update.withdrawal_unconfirmed does belong to ACTS: the read failed rather than the
// release being pulled, so the hand path stays open and has its own case too.
const ACTS = ["update.catalog_unreachable", "update.catalog_tls_untrusted", "update.download_stalled", "update.no_package", "update.installer_failed", "update.not_applied", "update.install_rejected", UNCONFIRMED];
const WAITS = ["update.download_failed", "update.signature_invalid", "update.disk", "update.host_rejected", "update.redirect_refused", "update.too_large"];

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

  // A move that failed without naming a code cannot say what happened to the
  // install: the write may have half-applied. So it may not promise the running
  // version was left alone, and it must show the hand path that works either way.
  it("neither promises an untouched version nor hides the installer when the move reports no code", () => {
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      const codeless = failureCopy({ version: "9.9.9", phase: "error", received: 0, total: 0, err: "aborted" }, "1.0.0");
      expect(codeless.manual, lang).toBe(true);
      expect(codeless.why, lang).not.toBe(MESSAGES["about.the_running_version_was_not"][lang]);
      expect(codeless.why, lang).not.toMatch(lang === "en" ? /not touched|you can try again/ : /未被改动|可以重试/);
      expect(codeless.title, lang).toBe(MESSAGES["about.switching_to_v_failed"][lang].replace("{v}", "9.9.9"));
      expect(`${codeless.title}${codeless.why}`, lang).not.toMatch(/about\./);
    }
  });

  // A move resolves its target through the same index the version page reads, so
  // the same dead address ends the move with the same code. Only the move knows
  // which release it was working on, so this row names it and hands over the
  // installer for it rather than the list of them.
  it("gives the in-flight index failure the hand path the version page row gives", () => {
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      const copy = failureCopy(after("update.catalog_unreachable"), "1.0.0");
      expect(copy.title, lang).toBe(MESSAGES["about.could_not_read_the_release"][lang].replace("{v}", "9.9.9"));
      expect(copy.why, lang).toBe(MESSAGES["about.the_version_index_cannot_be"][lang]);
      expect(copy.manual, lang).toBe(true);
      expect(copy.why, lang).not.toMatch(/try again|retry|again later|later\.$/i);
      expect(copy.why, lang).not.toMatch(/重试|稍后/);
      expect(copy.why, lang).toContain(lang === "en" ? "not touched" : "未被改动");
      expect(copy.why, lang).toContain(lang === "en" ? "by hand" : "完整安装包");
      expect(`${copy.title}${copy.why}`, lang).not.toMatch(/about\./);
    }
  });

  // A release the publisher pulled is gone for good, and the pane reaches this
  // refusal by clicking a row as well as by the pipeline recording it. Waiting is
  // the wrong advice, and so is the installer of the build they took back.
  it("sends a refused withdrawal to another release rather than to a retry", () => {
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      const refused = failureCopy(after("update.withdrawn"), "1.0.0");
      expect(refused, lang).toEqual({
        title: MESSAGES["about.switching_to_v_failed"][lang].replace("{v}", "9.9.9"),
        why: MESSAGES["about.pick_a_version_below"][lang],
        manual: false,
      });
      expect(refused.why, lang).not.toMatch(/try again|retry/i);
      expect(refused.why, lang).not.toMatch(/重试|稍后/);
      // What the row said before the code survived: the codeless default.
      expect(refused, lang).not.toEqual(failureCopy({ version: "9.9.9", phase: "error", received: 0, total: 0 }, "1.0.0"));
      expect(refused.manual, lang).not.toBe(failureCopy(after("update.no_package"), "1.0.0").manual);
    }
  });

  // The kernel refuses an install it could not clear as a withdrawal under a code of
  // its own, exactly because the shell must not render it as the publisher having
  // pulled the release. So the panel may answer it with neither the forever words of
  // the row above nor the codeless default the arm was missing into.
  it("says the read failed rather than the release was pulled when the withdrawal is unconfirmed", () => {
    // Vacuity guards first: if the two constants collapsed into one string, nothing
    // asserted to be distinct from the other would still mean anything.
    expect(UNCONFIRMED).toBeTruthy();
    expect(UNCONFIRMED).not.toBe(WITHDRAWN);
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      const open = failureCopy(after(UNCONFIRMED), "1.0.0");
      expect(open, lang).toEqual({
        title: MESSAGES["about.could_not_confirm_whether_v"][lang].replace("{v}", "9.9.9"),
        why: MESSAGES["about.the_published_index_did_not"][lang],
        manual: true,
      });
      expect(`${open.title}${open.why}`, lang).not.toMatch(/about\./);
      // Kept apart from the confirmed withdrawal in both lines, not only in tone.
      const refused = failureCopy(after(WITHDRAWN), "1.0.0");
      expect(open.title, lang).not.toBe(refused.title);
      expect(open.why, lang).not.toBe(refused.why);
      // Kept apart from the switch's tail, which is where a missing arm lands.
      expect(open.why, lang).not.toBe(MESSAGES["about.the_running_version_was_not"][lang]);
      expect(open, lang).not.toEqual(failureCopy({ version: "9.9.9", phase: "error", received: 0, total: 0 }, "1.0.0"));
      // No document reported a pull, so none may be claimed here either.
      expect(open.why, lang).not.toMatch(/withdrawn by the publisher|publisher (?:has )?(?:pulled|took)/i);
      expect(open.why, lang).toContain(lang === "en" ? "not known" : "无法确认");
      // A failed read is a condition that ends, so unlike the row above it does name
      // the retry, and the release stays open to the hand path.
      expect(open.manual, lang).toBe(true);
      expect(open.why, lang).toContain(lang === "en" ? "by hand" : "手动安装");
    }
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
          manual: true,
        });
      }
    }
  });

  // A build whose compiled-in channel address has been deleted, and a channel the
  // pipeline failed to publish, both arrive here as an unreadable read. Neither is
  // cleared by asking the person to wait, and both are cleared by the installer.
  it("sends a read that answered nothing to the installer rather than to a retry", () => {
    for (const lang of ["zh", "en"] as const) {
      speak(lang);
      for (const code of [undefined, "update.catalog_unreachable", "update.something_new"]) {
        const copy = catalogFailureCopy(code, "update.catalog_unreachable: catalog answered HTTP 404 Not Found");
        expect(copy.manual, String(code)).toBe(true);
        expect(copy.why, String(code)).not.toMatch(/try again|retry|again later|later\.$/i);
        expect(copy.why, String(code)).not.toMatch(/重试|稍后/);
        expect(copy.why, String(code)).toContain(lang === "en" ? "nothing local is affected" : "本地功能不受影响");
        expect(copy.why, String(code)).toContain(lang === "en" ? "by hand" : "手动安装");
        expect(`${copy.title}${copy.why}`, String(code)).not.toMatch(/about\./);
      }
    }
  });

  // The read blanked the version list, so there is no version to name: the hand
  // path is the list of them, on this repository, never an invented tag.
  it("opens the release list for the hand path and keeps a named version on its tag", () => {
    expect(releasesPage()).toBe("https://github.com/1012905/DeepSeek-Reasonix-rs/releases");
    expect(releasesPage()).not.toContain("/tag/");
    expect(releasesPage()).not.toContain("esengine");
    expect(releasePage("1.0.0-alpha.7")).toBe("https://github.com/1012905/DeepSeek-Reasonix-rs/releases/tag/studio-v1.0.0-alpha.7");
  });
});
