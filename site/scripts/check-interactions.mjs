// Interaction gate: keyboard traversal, visible focus, copy feedback,
// install tabs, mobile navigation, and reduced-motion behaviour.
// Usage: npm run check:interact  (needs a prior `npm run build`)
import { createRequire } from 'node:module';
import { spawn } from 'node:child_process';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = path.resolve(siteRoot, '..');
const PORT = 4401;
const ORIGIN = `http://127.0.0.1:${PORT}`;
const HOME = `${ORIGIN}/DeepSeek-Reasonix-rs/`;

const candidates = [
  process.env.PLAYWRIGHT_ROOT && path.join(process.env.PLAYWRIGHT_ROOT, 'package.json'),
  path.join(repoRoot, 'desktop-tauri', 'package.json'),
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

const server = spawn(process.execPath, [path.join(siteRoot, 'node_modules/astro/bin/astro.mjs'), 'preview', '--port', String(PORT)], {
  cwd: siteRoot,
  stdio: 'ignore',
});
process.on('exit', () => server.kill());

for (let i = 0; i < 40; i += 1) {
  try {
    const res = await fetch(HOME);
    if (res.ok) break;
  } catch {}
  await new Promise((r) => setTimeout(r, 500));
}

const failures = [];
const pass = (label) => console.log(`ok   ${label}`);
const fail = (label, detail) => {
  failures.push(label);
  console.log(`FAIL ${label}${detail ? ` — ${detail}` : ''}`);
};
const check = (label, condition, detail) => (condition ? pass(label) : fail(label, detail));

const browser = await chromium.launch();

// --- Desktop: keyboard, focus, copy, tabs -----------------------------------
{
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
  const page = await context.newPage();
  await page.goto(HOME, { waitUntil: 'networkidle' });

  await page.keyboard.press('Tab');
  const focus = await page.evaluate(() => {
    const el = document.activeElement;
    const s = getComputedStyle(el);
    return {
      tag: el.tagName,
      text: (el.textContent || '').trim().slice(0, 30),
      outline: s.outlineStyle,
      outlineWidth: s.outlineWidth,
    };
  });
  check('first Tab lands on a focusable element', focus.tag === 'A' || focus.tag === 'BUTTON', focus.tag);
  check('focus ring is visible', focus.outline !== 'none' && parseFloat(focus.outlineWidth) > 0, JSON.stringify(focus));

  const copy = page.locator('[data-copy]:visible').first();
  await copy.click();
  await page.waitForTimeout(120);
  const copied = (await copy.textContent())?.trim();
  check('copy button reports success', copied === 'Copied', copied);

  const winTab = page.locator('[data-ip-tab="win"]');
  await winTab.click();
  const tabState = await page.evaluate(() => ({
    selected: document.querySelector('[data-ip-tab="win"]')?.getAttribute('aria-selected'),
    paneHidden: document.querySelector('[data-ip-pane="win"]')?.hasAttribute('hidden'),
  }));
  check('install tab switches pane', tabState.selected === 'true' && tabState.paneHidden === false, JSON.stringify(tabState));

  await winTab.focus();
  await page.keyboard.press('ArrowRight');
  const wrapped = await page.evaluate(() => document.querySelector('[data-ip-tab].active')?.dataset.ipTab);
  check('install tabs wrap with arrow keys', wrapped === 'mac', String(wrapped));

  const headers = await page.evaluate(() =>
    Array.from(document.querySelectorAll('h1,h2'))
      .filter((h) => !h.closest('[hidden]'))
      .map((h) => {
        const visible = Array.from(h.children).filter((c) => getComputedStyle(c).display !== 'none');
        return visible.length ? visible.map((c) => c.textContent || '').join(' ') : h.textContent || '';
      })
      .filter((t) => t.trim().length > 140),
  );
  check('no heading is a paragraph in disguise', headers.length === 0, String(headers[0] || '').slice(0, 80));

  await context.close();
}

// --- Mobile: navigation, overflow, touch targets ----------------------------
{
  const context = await browser.newContext({ viewport: { width: 390, height: 844 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  await page.goto(HOME, { waitUntil: 'networkidle' });

  const toggle = page.locator('.nav-menu-toggle');
  check('mobile menu button exists', (await toggle.count()) === 1);
  await toggle.click();
  await page.waitForTimeout(150);
  const open = await page.evaluate(() => ({
    expanded: document.querySelector('.nav-menu-toggle')?.getAttribute('aria-expanded'),
    visibleLinks: Array.from(document.querySelectorAll('.mobile-nav-links a')).filter((a) => a.getBoundingClientRect().height > 0).length,
  }));
  check('mobile menu opens with links', open.expanded === 'true' && open.visibleLinks >= 3, JSON.stringify(open));

  await page.keyboard.press('Escape');
  await page.waitForTimeout(300);
  const closed = await page.evaluate(() => document.querySelector('.nav-menu-toggle')?.getAttribute('aria-expanded'));
  check('mobile menu closes with Escape', closed === 'false', String(closed));

  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  check('no horizontal scroll at 390', overflow <= 0, `${overflow}px`);

  await context.close();
}

// --- Reduced motion ---------------------------------------------------------
{
  const context = await browser.newContext({ viewport: { width: 1440, height: 900 }, reducedMotion: 'reduce' });
  const page = await context.newPage();
  await page.goto(HOME, { waitUntil: 'networkidle' });
  const motion = await page.evaluate(() => {
    const el = document.querySelector('.reveal');
    return {
      smooth: getComputedStyle(document.documentElement).scrollBehavior,
      transform: getComputedStyle(el).transform,
      transition: getComputedStyle(el).transitionDuration,
    };
  });
  check('reduced motion disables smooth scrolling', motion.smooth === 'auto', motion.smooth);
  check('reduced motion leaves reveal elements in place', motion.transform === 'none', motion.transform);
  await context.close();
}

await browser.close();
server.kill();

if (failures.length) {
  console.error(`\ncheck-interactions: ${failures.length} failure(s)`);
  process.exit(1);
}
console.log('\ncheck-interactions: OK');
