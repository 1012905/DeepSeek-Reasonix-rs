// Local visual QA: screenshots at three widths in both themes, with a
// horizontal-overflow check and a WCAG AA contrast check on real computed
// colours.
//
// Playwright is not a site dependency: this repository already ships it for the
// desktop app's screenshot baselines, so we reuse that installation.
// Usage: npm run shots
import { createRequire } from 'node:module';
import { mkdirSync } from 'node:fs';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = path.resolve(siteRoot, '..');
const outDir = path.join(siteRoot, '.shots');
const PORT = Number(process.env.SHOT_PORT || 4399);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const BASE_PATH = '/';
const WIDTHS = [360, 375, 390, 1440];

const candidates = [
  process.env.PLAYWRIGHT_ROOT && path.join(process.env.PLAYWRIGHT_ROOT, 'package.json'),
  path.join(repoRoot, 'GUI', 'desktop-tauri', 'package.json'),
  path.join(repoRoot, 'desktop-tauri', 'package.json'),
  // A git worktree has no node_modules; fall back to the main checkout beside it.
  path.join(repoRoot, '..', '..', 'desktop-tauri', 'package.json'),
].filter(Boolean);

let chromium;
for (const candidate of candidates) {
  try {
    const requireFrom = createRequire(candidate);
    ({ chromium } = requireFrom('playwright'));
    break;
  } catch {}
}
if (!chromium) {
  console.error('playwright not found. Set PLAYWRIGHT_ROOT to the desktop-tauri directory that has node_modules.');
  process.exit(1);
}

function luminance([r, g, b]) {
  const f = (c) => {
    const v = c / 255;
    return v <= 0.03928 ? v / 12.92 : ((v + 0.055) / 1.055) ** 2.4;
  };
  return 0.2126 * f(r) + 0.7152 * f(g) + 0.0722 * f(b);
}
function parseColor(value) {
  const oklch = value.match(/^oklch\(\s*([\d.]+)\s+([\d.]+)\s+([\d.]+)/i);
  if (oklch) {
    const L = Number(oklch[1]);
    const C = Number(oklch[2]);
    const h = (Number(oklch[3]) * Math.PI) / 180;
    const a = C * Math.cos(h);
    const b = C * Math.sin(h);
    const l_ = L + 0.3963377774 * a + 0.2158037573 * b;
    const m_ = L - 0.1055613458 * a - 0.0638541728 * b;
    const s_ = L - 0.0894841775 * a - 1.291485548 * b;
    const l = l_ ** 3;
    const m = m_ ** 3;
    const s = s_ ** 3;
    const lin = [
      4.0767416621 * l - 3.3077115913 * m + 0.2309699292 * s,
      -1.2684380046 * l + 2.6097574011 * m - 0.3413193965 * s,
      -0.0041960863 * l - 0.7034186147 * m + 1.707614701 * s,
    ];
    const gamma = (x) => {
      const v = x <= 0.0031308 ? 12.92 * x : 1.055 * Math.abs(x) ** (1 / 2.4) - 0.055;
      return Math.max(0, Math.min(255, Math.round(v * 255)));
    };
    return [...lin.map(gamma), 1];
  }
  const hex = value.match(/^#([0-9a-f]{3}|[0-9a-f]{6})$/i);
  if (hex) {
    const h = hex[1];
    const full = h.length === 3 ? h.split('').map((c) => c + c).join('') : h;
    return [parseInt(full.slice(0, 2), 16), parseInt(full.slice(2, 4), 16), parseInt(full.slice(4, 6), 16), 1];
  }
  const m = value.match(/rgba?\(([^)]+)\)/);
  if (!m) return null;
  const parts = m[1].split(/[,\s/]+/).filter(Boolean).map(Number);
  return [parts[0], parts[1], parts[2], parts[3] ?? 1];
}
function ratio(fg, bg) {
  const L1 = luminance(fg);
  const L2 = luminance(bg);
  return (Math.max(L1, L2) + 0.05) / (Math.min(L1, L2) + 0.05);
}

async function waitForServer(url) {
  for (let i = 0; i < 300; i += 1) {
    try {
      const res = await fetch(url);
      if (res.ok) return;
    } catch {}
    await new Promise((r) => setTimeout(r, 500));
  }
  throw new Error(`preview server did not answer on ${url}`);
}

const server = process.env.SHOT_PORT
  ? null
  : spawn(process.execPath, [path.join(siteRoot, 'node_modules/astro/bin/astro.mjs'), 'preview', '--port', String(PORT)], {
      cwd: siteRoot,
      stdio: 'ignore',
    });
process.on('exit', () => server?.kill());

await waitForServer(`${ORIGIN}${BASE_PATH}`);
mkdirSync(outDir, { recursive: true });

const browser = await chromium.launch();
const results = [];
const contrast = [];

for (const theme of ['dark', 'light']) {
  for (const width of WIDTHS) {
    const context = await browser.newContext({
      viewport: { width, height: 900 },
      deviceScaleFactor: 1,
      colorScheme: theme,
      reducedMotion: 'reduce',
    });
    await context.addInitScript((t) => {
      try { localStorage.setItem('reasonix-theme', t); } catch {}
    }, theme);
    const page = await context.newPage();
    await page.goto(`${ORIGIN}${BASE_PATH}`, { waitUntil: 'networkidle' });
    // Review shots should show the real screenshots, not lazy placeholders.
    await page.evaluate(() => document.querySelectorAll('img[loading="lazy"]').forEach((img) => { img.loading = 'eager'; }));
    await page.waitForFunction(() => Array.from(document.images).every((img) => img.complete), null, { timeout: 6000 }).catch(() => {});
    await page.waitForTimeout(200);

    const overflow = await page.evaluate(() => ({
      scrollWidth: document.documentElement.scrollWidth,
      innerWidth: window.innerWidth,
    }));
    const name = `home-${width}-${theme}.png`;
    await page.screenshot({ path: path.join(outDir, name), fullPage: true });

    // Section-level viewports make the full-page shot reviewable in tools that
    // cap image height. Kept alongside the full-page image.
    const headerH = await page.evaluate(() => document.querySelector('.nav')?.getBoundingClientRect().height || 68);
    for (const section of ['hero', 'product', 'surfaces', 'screenshots', 'versions', 'lineage', 'registry', 'community']) {
      const sel = section === 'hero' ? '.hero' : `#${section}`;
      const locator = page.locator(sel).first();
      if (await locator.count()) {
        const top = await locator.evaluate((el) => el.getBoundingClientRect().top + window.scrollY) - headerH;
        await page.evaluate((y) => window.scrollTo(0, Math.max(0, y)), top);
        await page.waitForTimeout(120);
        await page.screenshot({ path: path.join(outDir, `section-${section}-${width}-${theme}.png`) });
      }
    }
    await page.evaluate(() => window.scrollTo(0, 0));

    // Drawer open state on phones: part of the mobile deliverable, not just
    // the closed header.
    if (width <= 390) {
      await page.locator('[data-mobile-nav-toggle]').click();
      await page.waitForTimeout(360);
      await page.screenshot({ path: path.join(outDir, `drawer-${width}-${theme}.png`) });
      await page.keyboard.press('Escape');
      await page.waitForTimeout(260);
    }

    // Document page at every requested width, same themes.
    if (width === 360 || width === 375 || width === 390 || width === 1440) {
      await page.goto(`${ORIGIN}${BASE_PATH}docs/guide/`, { waitUntil: 'networkidle' });
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.waitForTimeout(120);
      await page.screenshot({ path: path.join(outDir, `docs-guide-${width}-${theme}.png`), fullPage: false });
      await page.goto(`${ORIGIN}${BASE_PATH}`, { waitUntil: 'networkidle' });
    }

    // Deliverable-specific evidence: the download status panel and the new
    // migration page, on the 390px review width.
    if (width === 390) {
      const install = page.locator('#install');
      // Element screenshots still paint the fixed header over the top edge, so
      // park the panel just below the header before clipping it.
      const installTop = await install.evaluate((el) => el.getBoundingClientRect().top + window.scrollY);
      await page.evaluate((y) => window.scrollTo(0, Math.max(0, y)), installTop - headerH - 12);
      await page.waitForTimeout(150);
      await install.screenshot({ path: path.join(outDir, `install-status-390-${theme}.png`) });

      await page.goto(`${ORIGIN}${BASE_PATH}docs/migrate/`, { waitUntil: 'networkidle' });
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.waitForTimeout(150);
      await page.screenshot({ path: path.join(outDir, `docs-migrate-390-${theme}.png`) });
      await page.screenshot({ path: path.join(outDir, `docs-migrate-390-${theme}-full.png`), fullPage: true });

      await page.goto(`${ORIGIN}${BASE_PATH}docs/update/`, { waitUntil: 'networkidle' });
      await page.evaluate(() => window.scrollTo(0, 0));
      await page.waitForTimeout(150);
      await page.screenshot({ path: path.join(outDir, `docs-update-390-${theme}.png`) });
      await page.goto(`${ORIGIN}${BASE_PATH}`, { waitUntil: 'networkidle' });
    }
    results.push({ name, width, theme, overflow: overflow.scrollWidth - overflow.innerWidth });

    if (width === 1440) {
      const samples = await page.evaluate(() => {
        const ctx = document.createElement('canvas').getContext('2d');
        const norm = (value) => {
          ctx.fillStyle = '#000000';
          ctx.fillStyle = value;
          return ctx.fillStyle;
        };
        const pick = (selector) => {
          const el = document.querySelector(selector);
          if (!el) return null;
          const s = getComputedStyle(el);
          return { fg: norm(s.color), bg: norm(s.backgroundColor) };
        };
        return {
          body: pick('body'),
          sub: pick('.hero .sub'),
          feat: pick('.feat p'),
          muted: pick('.ip-note'),
          nav: pick('.nav-links a'),
        };
      });
      const pageBg = parseColor(samples.body.bg) || (theme === 'dark' ? [31, 35, 43, 1] : [255, 255, 255, 1]);
      for (const [label, sample] of Object.entries(samples)) {
        const fg = sample && parseColor(sample.fg);
        if (!fg) continue;
        contrast.push({ theme, label, ratio: ratio(fg, pageBg) });
      }
    }

    await context.close();
  }
}

await browser.close();
server?.kill();

let bad = 0;
for (const r of results) {
  if (r.overflow > 1) {
    bad += 1;
    console.error(`overflow ${r.name}: ${r.overflow}px wider than the viewport`);
  }
  console.log(`shot ${r.name} overflow=${r.overflow}px`);
}
console.log('\ncontrast (against body background):');
for (const c of contrast) {
  const ok = c.ratio >= 4.5;
  if (!ok) bad += 1;
  console.log(`  ${c.theme.padEnd(5)} ${c.label.padEnd(6)} ${c.ratio.toFixed(2)}:1 ${ok ? 'AA' : 'below AA'}`);
}
console.log(`\nwrote ${results.length} screenshots to ${outDir}`);
if (bad) process.exit(1);
