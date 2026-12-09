import { expect, test } from "@playwright/test";
import {
  SHOTS,
  installBootScript,
  settle,
  skipGuide,
  driveGuideStep,
  openSettings,
  openSection,
  closeSettings,
  activatePack,
} from "./harness";

for (const shot of SHOTS) {
  test(shot.name, async ({ page }) => {
    if (shot.narrow) await page.setViewportSize({ width: 390, height: 844 });
    await installBootScript(page, shot.theme, { configured: !shot.guideStep });
    // `load` hangs on pending mock/resource requests; the DOM ready signal is
    // enough, and `settle()` waits for the real app mount afterwards.
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await settle(page);

    if (shot.guideStep) {
      await driveGuideStep(page, shot.guideStep);
    } else {
      await skipGuide(page);
    }

    if (shot.pack) {
      // Reach the backdrop pack through the settings appearance picker, the
      // same route a user would; then close the sheet so the shell frame behind
      // it is what the shot captures.
      await openSettings(page);
      await activatePack(page, shot.pack);
      await closeSettings(page);
    } else if (shot.settingsSection) {
      await openSection(page, shot.settingsSection);
    } else if (shot.settingsOpen) {
      await openSettings(page);
    }

    await settle(page);
    await expect(page).toHaveScreenshot(`${shot.name}.png`);
  });
}
