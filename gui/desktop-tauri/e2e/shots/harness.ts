import type { Page } from "@playwright/test";

/**
 * Shared state and driving helpers for the shell screenshot gate.
 *
 * The gate exists to prove a CSS layer reorder (dropping legacy-layer
 * `!important` overrides, merging equal-specificity groups) leaves the rendered
 * shell pixel-identical. Every shot drives the app the way a user would: through
 * the boot, the onboarding skip, the settings sheet and its controls. Nothing
 * here injects DOM to fake a state.
 */

/** Fixed wall-clock the screenshot run sees. The mock fixture computes relative
 *  timestamps ("2 hours ago") from `Date.now()`; freezing it keeps those rows
 *  identical between the baseline run and every later check. */
export const FIXED_TIME = "2026-01-15T12:00:00.000Z";

export type ShotTheme = "dark" | "light";

export interface Shot {
  /** English, data-driven shot name; also the baseline file name. */
  name: string;
  theme: ShotTheme;
  /** Activate this mock theme pack before the shot (reaches `:root[data-bg]`). */
  pack?: "tide";
  /** Leave the preferences sheet open for the shot. */
  settingsOpen?: boolean;
  /** Open the preferences sheet on this section instead of the home page. */
  settingsSection?: string;
  /** Drive the onboarding guide to this step instead of leaving it. */
  guideStep?: "welcome" | "connect" | "model" | "project";
  /** Render the shell in a phone-width viewport (390×844). */
  narrow?: boolean;
}

/**
 * Surfaces covered: the shell frame (`body`, `.app`, `.rail`, `.main`,
 * `.panes`, composer `.compose`, transcript `.flow`) in dark and light, one
 * background-pack (`:root[data-bg]`) variant, and the preferences sheet in
 * both themes.
 */
export const SHOTS: Shot[] = [
  { name: "shell-dark", theme: "dark" },
  { name: "shell-light", theme: "light" },
  { name: "shell-bg-pack-dark", theme: "dark", pack: "tide" },
  { name: "preferences-dark", theme: "dark", settingsOpen: true },
  { name: "preferences-light", theme: "light", settingsOpen: true },
  // Guide steps: welcome, connect, model, project.
  { name: "guide-welcome-light", theme: "light", guideStep: "welcome" },
  { name: "guide-connect-light", theme: "light", guideStep: "connect" },
  { name: "guide-model-light", theme: "light", guideStep: "model" },
  { name: "guide-project-light", theme: "light", guideStep: "project" },
  // Representative settings pages beyond the preferences home.
  { name: "settings-model-light", theme: "light", settingsSection: "model" },
  { name: "settings-network-light", theme: "light", settingsSection: "network" },
  // Phone-width shell and a session flow with tool cards.
  { name: "narrow-shell-light", theme: "light", narrow: true },
  { name: "session-flow-light", theme: "light" },
];

/**
 * Installed before any page script: fixed clock, deterministic PRNG, persisted
 * language/theme, and a freeze stylesheet. The function is serialized into the
 * page context, so it closes over nothing from this module.
 */
export async function installBootScript(
  page: Page,
  theme: ShotTheme,
  opts: { configured?: boolean } = {},
): Promise<void> {
  const configured = opts.configured ?? true;
  await page.addInitScript(
    ({ theme, lang, fixed, configured }: { theme: ShotTheme; lang: string; fixed: string; configured: boolean }) => {
      // Freeze the clock: relative timestamps do not drift between runs.
      const FIXED = Date.parse(fixed);
      const RealDate = Date;
      function FakeDate(...args: unknown[]) {
        // eslint-disable-next-line @typescript-eslint/no-explicit-any
        return args.length === 0 ? new RealDate(FIXED) : new (RealDate as any)(...args);
      }
      FakeDate.prototype = RealDate.prototype;
      FakeDate.now = () => FIXED;
      FakeDate.parse = RealDate.parse.bind(RealDate);
      FakeDate.UTC = RealDate.UTC.bind(RealDate);
      // @ts-expect-error replace the global Date constructor for the page
      window.Date = FakeDate;

      // Deterministic PRNG in place of Math.random: the sky canvas seeds its
      // cloud bank from randomness, and two mounts must draw the same bank.
      let seed = 0x9e3779b9;
      Math.random = () => {
        seed |= 0;
        seed = (seed + 0x6d2b79f5) | 0;
        let t = Math.imul(seed ^ (seed >>> 15), 1 | seed);
        t = (t + Math.imul(t ^ (t >>> 7), 61 | t)) ^ t;
        return ((t ^ (t >>> 14)) >>> 0) / 4294967296;
      };

      // Persisted preferences the boot reads before first paint. The configured
      // flag is a fixture seam that keeps the first-run guide off the shell shot;
      // guide shots leave it unset so the onboarding stage stays up.
      try {
        localStorage.setItem("rx-theme", theme);
        localStorage.setItem("rx-lang", lang);
        if (configured) localStorage.setItem("rx-mock-configured", "1");
      } catch {
        /* storage unavailable: defaults stand */
      }

      // Kill animation/transition duration and the caret blink for this
      // screenshot run only; the stylesheet is tagged so it is easy to spot.
      const css = [
        "*,*::before,*::after{",
        "animation-duration:.01ms!important;",
        "animation-iteration-count:1!important;",
        "transition-duration:.01ms!important;",
        "transition-delay:0ms!important;",
        "}",
        "input,textarea,[contenteditable=true]{caret-color:transparent!important;}",
      ].join("");
      const inject = () => {
        if (document.querySelector('style[data-e2e-freeze]')) return;
        const el = document.createElement("style");
        el.setAttribute("data-e2e-freeze", "");
        el.textContent = css;
        document.documentElement.appendChild(el);
      };
      if (document.documentElement) inject();
      else document.addEventListener("DOMContentLoaded", inject);
    },
    { theme, lang: "en", fixed: FIXED_TIME, configured },
  );
}

/** Wait on a meaningful readiness signal: the app frame is mounted, the boot
 *  screen has left, fonts have resolved, and two consecutive animation frames
 *  have settled. No fixed sleep. */
export async function settle(page: Page): Promise<void> {
  await page.waitForSelector(".app", { state: "visible", timeout: 15_000 });
  await page.waitForSelector("#boot", { state: "detached", timeout: 15_000 }).catch(() => undefined);
  await page.evaluate(async () => {
    await document.fonts.ready;
    await new Promise((resolve) =>
      requestAnimationFrame(() => requestAnimationFrame(() => resolve(null))),
    );
  });
}

/** The mock machine reports a provider setup is required, so the first boot
 *  lands on either the welcome scene (`.oobe`) or the setup guide
 *  (`.onb-stage`). Leave it the way a user would: its skip control. The skip
 *  starts a fade before the overlay unmounts, so wait for the overlay to
 *  detach rather than relying on a fixed sleep. */
export async function skipGuide(page: Page): Promise<void> {
  const overlay = page.locator(".oobe, .onb-stage");
  const skip = page.locator('[data-action="onboarding.skip"]');
  for (let i = 0; i < 3 && (await overlay.count()) > 0; i++) {
    if ((await skip.count()) > 0) await skip.first().click();
    await page
      .waitForSelector(".oobe, .onb-stage", { state: "detached", timeout: 10_000 })
      .catch(() => undefined);
  }
  await settle(page);
}

export async function openSettings(page: Page): Promise<void> {
  await page.locator('.nav [data-action="chrome.settings"]').click();
  await page.waitForSelector(".prefs-sheet", { state: "visible", timeout: 10_000 });
  await settle(page);
}

export async function closeSettings(page: Page): Promise<void> {
  await page.locator('[data-action="settings.close"]').click();
  await page.waitForSelector(".prefs", { state: "detached", timeout: 10_000 });
  await settle(page);
}

/** Drive the onboarding guide to a named step. The welcome step is where the
 *  boot lands; each further step follows the same controls a person uses. */
export async function driveGuideStep(page: Page, step: NonNullable<Shot["guideStep"]>): Promise<void> {
  if (step === "welcome") return;
  await page.locator('[data-action="onboarding.begin"]').click();
  await settle(page);
  if (step === "connect") return;
  await page.locator("#onb-key").fill("sk-shot-fixture");
  await page.locator('[data-action="onboarding.connect"]').click();
  await settle(page);
  if (step === "model") return;
  await page.locator('[data-action="onboarding.start"]').click();
  await settle(page);
}

/** Open the preferences sheet and jump to one section page. */
export async function openSection(page: Page, section: string): Promise<void> {
  await openSettings(page);
  await page.locator(`[data-action="settings.section"][data-value="${section}"]`).first().click();
  await settle(page);
}

/** Activate a mock theme pack through the appearance picker, then wait until
 *  the root carries the `data-bg` flag that marks a backdrop-bearing pack. */
export async function activatePack(page: Page, pack: string): Promise<void> {
  await page.locator('[data-action="settings.section"][data-value="appearance"]').click();
  await page.locator(`[data-action="theme.activate"][data-value="${pack}"]`).click();
  await page.waitForFunction(
    () => document.documentElement.dataset.bg === "on",
    { timeout: 10_000 },
  );
  await settle(page);
}
