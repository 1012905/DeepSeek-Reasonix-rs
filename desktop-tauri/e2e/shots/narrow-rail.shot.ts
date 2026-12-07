import { expect, test } from "@playwright/test";
import { installBootScript, settle, skipGuide } from "./harness";

// A phone-width window turns the workspace rail into a drawer that sits off
// canvas by default. The composer in the main area must never sit under the
// rail's open-canvas box, the overlap the 390px audit measured.
test("a_phone_viewport_does_not_let_the_rail_cover_the_composer", async ({ page }) => {
  await page.setViewportSize({ width: 390, height: 844 });
  await installBootScript(page, "light");
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await settle(page);
  await skipGuide(page);

  await page.locator('[data-action="session.new"]').first().click();
  await settle(page);

  const railBox = await page.locator(".rail").first().boundingBox();
  const composerBox = await page.locator('textarea[role="combobox"]').first().boundingBox();
  expect(railBox).not.toBeNull();
  expect(composerBox).not.toBeNull();

  const overlap =
    railBox!.x < composerBox!.x + composerBox!.width &&
    composerBox!.x < railBox!.x + railBox!.width &&
    railBox!.y < composerBox!.y + composerBox!.height &&
    composerBox!.y < railBox!.y + railBox!.height;
  expect(overlap).toBe(false);
});
