import { expect, test } from "@playwright/test";
import {
  SHOTS,
  installBootScript,
  settle,
  skipGuide,
  openSettings,
  closeSettings,
  activatePack,
} from "./harness";

for (const shot of SHOTS) {
  test(shot.name, async ({ page }) => {
    await installBootScript(page, shot.theme);
    // `load` hangs on pending mock/resource requests; the DOM ready signal is
    // enough, and `settle()` waits for the real app mount afterwards.
    await page.goto("/", { waitUntil: "domcontentloaded" });
    await settle(page);
    await skipGuide(page);

    if (shot.pack) {
      // Reach the backdrop pack through the settings appearance picker, the
      // same route a user takes; then close the sheet so the shell frame behind
      // it is what the shot captures.
      await openSettings(page);
      await activatePack(page, shot.pack);
      await closeSettings(page);
    } else if (shot.settingsOpen) {
      await openSettings(page);
    }

    await settle(page);
    await expect(page).toHaveScreenshot(`${shot.name}.png`);
  });
}
