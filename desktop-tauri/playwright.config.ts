import { fileURLToPath } from "node:url";
import { defineConfig, devices } from "@playwright/test";

// The dev server is pinned to 5280 in vite.config.ts (strictPort). With no
// REASONIX_SERVE proxy the app boots on MockPort, so screenshots need no Go
// process, Tauri host, or backend — only the dev server.
const PORT = 5280;

export default defineConfig({
  testDir: "./e2e/shots",
  testMatch: /\.shot\.ts$/,
  // One worker: every shot shares one dev server, and a pixel gate has no use
  // for parallel contexts adding timing jitter.
  workers: 1,
  fullyParallel: false,
  retries: 0,
  timeout: 60_000,
  expect: {
    toHaveScreenshot: {
      // 0.5% of pixels may differ. That absorbs the subpixel antialiasing fringe
      // between two runs on the same OS/browser build; a real surface recoloring
      // changes whole rails/panels/rows and lands far above this ratio.
      maxDiffPixelRatio: 0.005,
      // Per-channel colour tolerance: ignore near-invisible AA shifts, fail on
      // an actual hue or lightness move.
      threshold: 0.1,
      animations: "disabled",
      caret: "hide",
    },
  },
  use: {
    baseURL: `http://localhost:${PORT}`,
    viewport: { width: 1440, height: 900 },
    deviceScaleFactor: 1,
    reducedMotion: "reduce",
    locale: "en-US",
    colorScheme: "light",
    timezoneId: "Asia/Shanghai",
    actionTimeout: 10_000,
    navigationTimeout: 15_000,
  },
  // Baselines are scoped per platform: a Linux run never compares against
  // Windows baselines and vice versa. The committed baseline was generated on
  // Windows, and the CI job pins windows-latest to match that rendering.
  snapshotPathTemplate: "e2e/{testFileName}-snapshots/{platform}/{arg}{ext}",
  projects: [{ name: "chromium", use: { ...devices["Desktop Chrome"] } }],
  webServer: {
    command: "node node_modules/vite/bin/vite.js --port 5280 --strictPort",
    cwd: fileURLToPath(new URL(".", import.meta.url)),
    url: `http://localhost:${PORT}/`,
    reuseExistingServer: !process.env.CI,
    // Cold-start dependency optimization in this large shell can take ~15s;
    // leave headroom instead of killing the server mid-optimize.
    timeout: 120_000,
    stdout: "pipe",
    stderr: "pipe",
  },
});
