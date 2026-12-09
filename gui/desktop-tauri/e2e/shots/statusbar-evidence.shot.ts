import { test } from "@playwright/test";
import { fileURLToPath } from "node:url";
import fs from "node:fs";
import path from "node:path";
import { installBootScript, settle, skipGuide } from "./harness";

// Evidence captures for the composer status line. These are non-baseline
// screenshots saved to evidence/stability/status-bar/shots; they do not run a
// pixel comparison. The app boots on MockPort with no backend, so every figure
// is a MockPort/fixture replay snapshot — see evidence/stability/status-bar/report.md.
const shotsDir = fileURLToPath(
  new URL("../../../../evidence/stability/status-bar/shots", import.meta.url),
);
fs.mkdirSync(shotsDir, { recursive: true });

async function boot(page: import("@playwright/test").Page) {
  await installBootScript(page, "light", { configured: true });
  await page.goto("/", { waitUntil: "domcontentloaded" });
  await settle(page);
  await skipGuide(page);
}

test("status-bar evidence: 1440x900 eye on then off", async ({ page }) => {
  await page.setViewportSize({ width: 1440, height: 900 });
  await boot(page);
  await page.screenshot({ path: path.join(shotsDir, "1440x900-status-on.png") });
  await page.locator(".sb-eye").click();
  await settle(page);
  await page.screenshot({ path: path.join(shotsDir, "1440x900-status-off.png") });
});

test("status-bar evidence: 900x600 eye on then off", async ({ page }) => {
  await page.setViewportSize({ width: 900, height: 600 });
  await boot(page);
  await page.screenshot({ path: path.join(shotsDir, "900x600-status-on.png") });
  await page.locator(".sb-eye").click();
  await settle(page);
  await page.screenshot({ path: path.join(shotsDir, "900x600-status-off.png") });
});

test("status-bar evidence: wide column shows the full five-metric row", async ({ page }) => {
  await page.setViewportSize({ width: 1680, height: 900 });
  await boot(page);
  const paneWidth = await page.evaluate(
    () => document.querySelector(".pane")?.getBoundingClientRect().width ?? 0,
  );
  console.log("status-bar evidence pane width:", paneWidth);
  await page.screenshot({ path: path.join(shotsDir, "1680-wide-all-metrics.png") });
});
