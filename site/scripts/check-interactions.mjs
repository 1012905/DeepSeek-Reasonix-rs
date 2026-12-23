// Interaction gate: keyboard traversal, visible focus, copy feedback,
// install tabs, mobile navigation, and reduced-motion behaviour.
// Usage: npm run check:interact  (needs a prior `npm run build`)
import { createRequire } from 'node:module';
import { spawn } from 'node:child_process';
import { readFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const siteRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const repoRoot = path.resolve(siteRoot, '..');
const PORT = Number(process.env.CHECK_PORT || 4401);
const ORIGIN = `http://127.0.0.1:${PORT}`;
const HOME = `${ORIGIN}/`;
const current = JSON.parse(
  readFileSync(path.join(siteRoot, 'src', 'data', 'release-line.json'), 'utf8'),
).current;

const candidates = [
  process.env.PLAYWRIGHT_ROOT && path.join(process.env.PLAYWRIGHT_ROOT, 'package.json'),
  path.join(repoRoot, 'GUI', 'desktop-tauri', 'package.json'),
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

const server = process.env.CHECK_PORT
  ? null
  : spawn(process.execPath, [path.join(siteRoot, 'node_modules/astro/bin/astro.mjs'), 'preview', '--port', String(PORT)], {
      cwd: siteRoot,
      stdio: 'ignore',
    });
process.on('exit', () => server?.kill());

let previewUp = false;
for (let i = 0; i < 300; i += 1) {
  try {
    const res = await fetch(HOME);
    if (res.ok) { previewUp = true; break; }
  } catch {}
  await new Promise((r) => setTimeout(r, 500));
}
if (!previewUp) throw new Error(`preview did not answer on ${HOME} within 150s`);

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

  const copy = page.locator('.qq-copy-btn');
  await copy.scrollIntoViewIfNeeded();
  await copy.click();
  await page.waitForTimeout(120);
  const copied = (await copy.textContent())?.trim();
  check('QQ copy button reports success', copied === '已复制', copied);

  const install = await page.evaluate(() => {
    const panel = document.querySelector('#install');
    const main = panel?.querySelector('.install-main');
    const card = panel?.querySelector('.install-main-card');
    return {
      text: panel?.textContent || '',
      downloads: panel?.querySelectorAll('a[href*="/releases/download/"]').length ?? -1,
      tabs: panel?.querySelectorAll('[data-ip-tab]').length ?? -1,
      legacy: panel?.querySelectorAll('a[href*="releases/tag/studio-v0.3.0"]').length ?? -1,
      primary: panel?.querySelectorAll('.btn.btn-dark').length ?? -1,
      mainHref: main?.getAttribute('href') || '',
      mainText: main?.textContent || '',
      cardHas03: (card?.innerHTML || '').includes('studio-v0.3.0'),
      manualOpen: panel?.querySelector('details.manual-steps')?.hasAttribute('open') ?? true,
    };
  });
  check(
    'install panel CTA opens the pinned current release, one primary, manual path folded',
    install.text.includes(current) && install.text.includes('Legacy') && install.text.includes('已撤包')
      && install.downloads === 0 && install.tabs === 0 && install.legacy > 0 && install.primary === 1
      && install.mainHref.endsWith(`releases/tag/studio-v${current}`) && !install.mainHref.includes('releases?q=studio-v')
      && !install.mainHref.includes('studio-v0.3.0') && !/releases\/tag\/studio-v1\.0\.0(?![-.\w])/.test(install.mainHref)
      && !install.cardHas03 && install.mainText.includes(`下载 Reasonix Studio ${current} (Rust) 安装包`)
      && install.manualOpen === false,
    JSON.stringify(install),
  );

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

// --- Mobile: navigation, overflow, touch targets, anchors --------------------
for (const width of [360, 375, 390]) {
  const context = await browser.newContext({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  await page.goto(HOME, { waitUntil: 'networkidle' });

  const toggle = page.locator('.nav-menu-toggle');
  check(`mobile menu button exists (${width})`, (await toggle.count()) === 1);
  await toggle.click();
  await page.waitForTimeout(150);
  const open = await page.evaluate(() => ({
    expanded: document.querySelector('.nav-menu-toggle')?.getAttribute('aria-expanded'),
    visibleLinks: Array.from(document.querySelectorAll('.mobile-nav-links a')).filter((a) => a.getBoundingClientRect().height > 0).length,
    focus: document.activeElement?.className,
    inert: document.querySelector('main')?.hasAttribute('inert'),
  }));
  check(`mobile menu opens with links (${width})`, open.expanded === 'true' && open.visibleLinks >= 3, JSON.stringify(open));
  check(`drawer focuses its close button (${width})`, String(open.focus).includes('mobile-nav-close'), String(open.focus));
  check(`drawer makes the page inert (${width})`, open.inert === true, String(open.inert));

  await page.keyboard.press('Escape');
  await page.waitForTimeout(300);
  const closed = await page.evaluate(() => ({
    expanded: document.querySelector('.nav-menu-toggle')?.getAttribute('aria-expanded'),
    inert: document.querySelector('main')?.hasAttribute('inert'),
  }));
  check(`mobile menu closes with Escape (${width})`, closed.expanded === 'false' && closed.inert === false, JSON.stringify(closed));

  const overflow = await page.evaluate(() => document.documentElement.scrollWidth - window.innerWidth);
  check(`no horizontal scroll at ${width}`, overflow <= 0, `${overflow}px`);

  const targets = await page.evaluate(() => {
    const selector = '.btn, .brand, .nav-menu-toggle, .mobile-nav-close, .ip-tab, [data-copy], .lang-switch a, .theme-switch button, .mobile-nav-links a, .mobile-nav-lang, .foot-cols a, .manual-steps summary';
    return Array.from(document.querySelectorAll(selector))
      .filter((el) => {
        const r = el.getBoundingClientRect();
        return r.width > 0 && r.height > 0 && getComputedStyle(el).visibility !== 'hidden';
      })
      .map((el) => ({ label: el.className || el.tagName, w: Math.round(el.getBoundingClientRect().width), h: Math.round(el.getBoundingClientRect().height) }))
      .filter((t) => t.h < 44 || t.w < 44);
  });
  check(`controls meet 44px targets (${width})`, targets.length === 0, JSON.stringify(targets.slice(0, 4)));

  await page.evaluate(() => { window.location.hash = '#product'; });
  await page.waitForTimeout(1600);
  const anchor = await page.evaluate(() => {
    const header = document.querySelector('.nav')?.getBoundingClientRect();
    const target = document.querySelector('#product')?.getBoundingClientRect();
    return { gap: Math.round((target?.top || 0) - (header?.bottom || 0)) };
  });
  check(`anchor clears the fixed header (${width})`, anchor.gap >= 8 && anchor.gap <= 40, `${anchor.gap}px`);

  await context.close();
}

// --- Docs: wide tables and code scroll inside the page ----------------------
for (const width of [360, 390]) {
  const context = await browser.newContext({ viewport: { width, height: 844 }, isMobile: true, hasTouch: true });
  const page = await context.newPage();
  await page.goto(`${HOME}docs/guide/`, { waitUntil: 'networkidle' });
  // Sections below the fold are content-visibility:auto; bring the first
  // table and first code block into view before measuring their scroll boxes.
  const firstTable = page.locator('.table-scroll').first();
  if (await firstTable.count()) await firstTable.scrollIntoViewIfNeeded();
  await page.waitForTimeout(150);
  const tableState = await page.evaluate(() => {
    const table = document.querySelector('.table-scroll');
    return {
      overflow: document.documentElement.scrollWidth - window.innerWidth,
      tables: document.querySelectorAll('.table-scroll').length,
      tableScrolls: !!table && table.scrollWidth > table.clientWidth,
      tableFocusable: table?.tabIndex === 0,
    };
  });
  const firstPre = page.locator('.prose pre').first();
  if (await firstPre.count()) await firstPre.scrollIntoViewIfNeeded();
  await page.waitForTimeout(150);
  const preState = await page.evaluate(() => {
    const pre = document.querySelector('.prose pre');
    return {
      overflow: document.documentElement.scrollWidth - window.innerWidth,
      preScrolls: !!pre && pre.scrollWidth > pre.clientWidth,
      preFocusable: pre?.tabIndex === 0,
    };
  });
  const docs = { ...tableState, ...preState };
  check(`docs tables scroll in place (${width})`, docs.tables > 0 && docs.tableScrolls && docs.tableFocusable, JSON.stringify(docs));
  check(`docs code scrolls in place (${width})`, docs.preScrolls && docs.preFocusable, JSON.stringify(docs));
  check(`docs page never scrolls sideways (${width})`, docs.overflow <= 0, `${docs.overflow}px`);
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
server?.kill();

if (failures.length) {
  console.error(`\ncheck-interactions: ${failures.length} failure(s)`);
  process.exit(1);
}
console.log('\ncheck-interactions: OK');
