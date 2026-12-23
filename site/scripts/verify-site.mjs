// Post-build quality gate for the Reasonix site.
//
// Runs against site/dist after `astro build`. Everything here is local: it
// proves that the static output is self-contained, base-path correct, that
// Chinese is the default language at the root, that English lives under /en/,
// that old /zh/ links stay alive as canonical aliases, and that nothing links
// back to reasonix.io. Exit code 1 on any error.
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';

const siteRoot = process.cwd();
const dist = path.join(siteRoot, 'dist');
const ORIGIN_ROOT = 'https://reasonix.qd.je';
const ORIGIN = `${ORIGIN_ROOT}/`;
const CJK = /[\u3400-\u9fff]/;

// Version copy is read from the same pinned table the build used, so the gate
// cannot drift into asserting a release the site no longer publishes.
const releaseLine = JSON.parse(readFileSync(path.join(siteRoot, 'src', 'data', 'release-line.json'), 'utf8'));
const current = releaseLine.current;
const currentTag = `studio-v${current}`;
const pinnedVersions = new Set(releaseLine.list.map((r) => r.version));

const errors = [];
const notes = [];
const fail = (file, message) => errors.push(`${file}: ${message}`);

if (!existsSync(dist)) {
  console.error('dist/ is missing; run `npm run build` first.');
  process.exit(1);
}

function walk(dir) {
  const out = [];
  for (const name of readdirSync(dir)) {
    const abs = path.join(dir, name);
    if (statSync(abs).isDirectory()) out.push(...walk(abs));
    else out.push(abs);
  }
  return out;
}

const files = walk(dist);
const htmlFiles = files.filter((f) => f.endsWith('.html'));
const rel = (f) => path.relative(dist, f).split(path.sep).join('/');

function distTarget(urlPath) {
  const clean = decodeURIComponent(urlPath.split('#')[0].split('?')[0]);
  if (!clean.startsWith('/')) return null;
  const inner = clean.replace(/^\//, '');
  const abs = path.join(dist, inner);
  if (inner === '') return path.join(dist, 'index.html');
  if (clean.endsWith('/')) return path.join(abs, 'index.html');
  if (existsSync(abs) && statSync(abs).isFile()) return abs;
  return path.join(abs, 'index.html');
}

const titles = new Map();
const htmlByPath = new Map(htmlFiles.map((f) => [rel(f), readFileSync(f, 'utf8')]));
const isAlias = (html) => /<meta[^>]+http-equiv="refresh"/i.test(html);
const text = (html) => html.replace(/<[^>]+>/g, ' ').replace(/\s+/g, ' ').trim();

let reasonixIoRaw = 0;
let reasonixCnRaw = 0;
let reasonixIoLinks = 0;

for (const file of htmlFiles) {
  const name = rel(file);
  const html = htmlByPath.get(name);
  const pageIssues = [];
  const alias = isAlias(html);

  // reasonix.io must never be a link again. Protocol identifiers such as
  // `_reasonix.io/session/steer` are literals in documentation code and are
  // counted but not treated as links.
  reasonixIoRaw += (html.match(/reasonix\.io/g) || []).length;
  reasonixCnRaw += (html.match(/reasonix\.cn/g) || []).length;
  const badIoLink = html.match(/<a\b[^>]*href="[^"]*reasonix\.io[^"]*"/gi) || [];
  // Prose is checked outside <pre>/<code>, where reasonix.io only appears as an
  // ACP protocol identifier (`_reasonix.io/session/...`).
  const prose = html.replace(/<pre[\s\S]*?<\/pre>/gi, '').replace(/<code[\s\S]*?<\/code>/gi, '');
  const badIoText = prose.match(/reasonix\.io/gi) || [];
  if (badIoLink.length || badIoText.length) {
    reasonixIoLinks += badIoLink.length + badIoText.length;
    pageIssues.push(`links to reasonix.io (${[...badIoLink, ...badIoText].join(', ')})`);
  }

  const lang = html.match(/<html[^>]*\slang="([^"]*)"/i);
  if (!lang || !lang[1].trim()) pageIssues.push('missing <html lang>');
  if (alias && lang?.[1] !== 'zh-CN') pageIssues.push('alias page must be lang="zh-CN"');

  const title = html.match(/<title>([\s\S]*?)<\/title>/i);
  const titleText = title ? title[1].trim() : '';
  if (!titleText) pageIssues.push('missing or empty <title>');
  else {
    if (!/Reasonix Studio(?: \d+\.\d+\.\d+)? \(Rust\)/.test(titleText)) pageIssues.push('title does not use the product name');
    if (titles.has(titleText)) pageIssues.push(`duplicate title with ${titles.get(titleText)}`);
    else titles.set(titleText, name);
  }
  if (!alias) {
    const siteName = html.match(/<meta\s+property="og:site_name"\s+content="([^"]+)"/i);
    if (!siteName || siteName[1] !== 'Reasonix Studio (Rust)') pageIssues.push('og:site_name is not the product name');
    const ogAlt = html.match(/<meta\s+property="og:image:alt"\s+content="([^"]+)"/i);
    if (!ogAlt || !ogAlt[1].includes('Reasonix Studio (Rust)')) pageIssues.push('og:image:alt does not use the product name');
  }

  if (!alias && !/<meta\s+name="description"\s+content="[^"]+"/i.test(html)) pageIssues.push('missing meta description');
  const og = html.match(/<meta\s+property="og:image"\s+content="([^"]+)"/i);
  if (!alias && (!og || !/^https:\/\//.test(og[1]))) pageIssues.push('missing absolute og:image');

  // Assets referenced by the page.
  for (const m of html.matchAll(/<link[^>]+rel="stylesheet"[^>]*href="([^"]+)"/gi)) {
    const href = m[1];
    if (/^https?:/i.test(href)) pageIssues.push(`external stylesheet ${href}`);
    else {
      const target = href.startsWith('/') ? distTarget(href) : path.resolve(path.dirname(file), href);
      if (!target || !existsSync(target)) pageIssues.push(`missing stylesheet ${href}`);
    }
  }
  for (const m of html.matchAll(/<script[^>]+src="([^"]+)"/gi)) {
    const src = m[1];
    if (/^https?:/i.test(src)) pageIssues.push(`external script ${src}`);
    else {
      const target = src.startsWith('/') ? distTarget(src) : path.resolve(path.dirname(file), src);
      if (!target || !existsSync(target)) pageIssues.push(`missing script ${src}`);
    }
  }

  // Images: alt, dimensions, local file.
  for (const m of html.matchAll(/<img\b([^>]*)>/gi)) {
    const attrs = m[1];
    const src = (attrs.match(/\ssrc="([^"]*)"/i) || [])[1] || '';
    if (!/\salt="[^"]*"/i.test(attrs)) pageIssues.push(`img without alt: ${src}`);
    if (!/\swidth="\d+"/i.test(attrs) || !/\sheight="\d+"/i.test(attrs)) pageIssues.push(`img without width/height: ${src}`);
    if (/^https?:/i.test(src)) pageIssues.push(`external image ${src}`);
    else {
      const target = src.startsWith('/') ? distTarget(src) : path.resolve(path.dirname(file), src);
      if (!target || !existsSync(target)) pageIssues.push(`missing image ${src}`);
    }
  }

  // Internal links.
  for (const m of html.matchAll(/<a\b[^>]*\shref="([^"]*)"/gi)) {
    const href = m[1];
    // A template that lost a field renders `undefined` into the link target.
    if (href.includes('undefined')) pageIssues.push(`unresolved link target ${href}`);
    if (!href || href.startsWith('#') || /^(?:mailto:|tel:|https?:)/i.test(href)) continue;
    const target = href.startsWith('/') ? distTarget(href) : path.resolve(path.dirname(file), href.split('#')[0].split('?')[0] || '.');
    const check = href.startsWith('/') ? target : (href.endsWith('/') ? path.join(target, 'index.html') : target);
    if (!check || !existsSync(check)) pageIssues.push(`dead link ${href}`);
  }

  // The site is rooted at the custom domain, so an absolute path must be
  // root-anchored and must never carry the retired repository prefix.
  for (const m of html.matchAll(/(?:href|src)="(\/[^"]*)"/gi)) {
    if (!m[1].startsWith('/')) pageIssues.push(`relative path treated as absolute ${m[1]}`);
    if (m[1].startsWith('/DeepSeek-Reasonix-rs')) pageIssues.push(`retired base prefix ${m[1]}`);
    if (!distTarget(m[1].split('#')[0].split('?')[0])) pageIssues.push(`absolute path outside the site ${m[1]}`);
  }

  // Alias pages: canonical to the new URL, noindex, refresh to the same place.
  if (alias) {
    const canonical = html.match(/<link\s+rel="canonical"\s+href="([^"]+)"/i);
    const refresh = html.match(/<meta\s+http-equiv="refresh"\s+content="0;\s*url=([^"]+)"/i);
    if (!canonical) pageIssues.push('alias without canonical');
    if (!refresh) pageIssues.push('alias without meta refresh target');
    if (canonical && refresh && canonical[1] !== refresh[1]) pageIssues.push('alias canonical and refresh target differ');
    if (!/name="robots"\s+content="noindex/i.test(html)) pageIssues.push('alias not noindex');
    if (canonical && !canonical[1].startsWith(ORIGIN)) pageIssues.push(`alias canonical outside site: ${canonical[1]}`);
    if (canonical) {
      const target = distTarget(canonical[1].slice(ORIGIN_ROOT.length));
      if (!target || !existsSync(target)) pageIssues.push(`alias canonical target missing ${canonical[1]}`);
    }
  }

  // Chinese pages (root tree, not aliases) must read Chinese, not be English
  // placeholders with Chinese chrome.
  if (!alias && (name === 'index.html' || (!name.startsWith('en/') && !name.startsWith('zh/') && name !== '404.html'))) {
    if (!/data-lang="zh"/.test(html)) pageIssues.push('zh page without data-lang="zh"');
    if (!/data-lang-link="en"/.test(html)) pageIssues.push('zh page without language switch');
    if (!CJK.test(titleText)) pageIssues.push('zh page title has no Chinese text');
    const desc = html.match(/<meta\s+name="description"\s+content="([^"]*)"/i);
    if (desc && !CJK.test(desc[1])) pageIssues.push('zh page description has no Chinese text');
    const h1 = html.match(/<h1[^>]*>([\s\S]*?)<\/h1>/i);
    const h1Text = h1 ? text(h1[1]) : '';
    if (h1 && !CJK.test(h1Text) && !/^Reasonix Studio \d/.test(h1Text) && !/^Reasonix \d/.test(h1Text)) pageIssues.push('zh page h1 has no Chinese text');
    const translation = html.match(/data-translation="([^"]+)"/);
    if (translation && translation[1] === 'missing' && !/暂无中文译文|本页暂无中文/.test(html)) {
      pageIssues.push('untranslated doc without a Chinese notice');
    }
  }

  for (const issue of pageIssues) fail(name, issue);
}

// English/Chinese pairs: /foo/ <-> /en/foo/, excluding aliases and 404.
for (const name of htmlByPath.keys()) {
  if (name === '404.html') continue;
  if (isAlias(htmlByPath.get(name))) continue;
  const counterpart = name.startsWith('en/') ? name.slice(3) : `en/${name}`;
  if (!htmlByPath.has(counterpart)) fail(name, `missing counterpart ${counterpart}`);
}

// Sitemap and robots.
const sitemap = path.join(dist, 'sitemap-0.xml');
if (!existsSync(sitemap)) fail('sitemap-0.xml', 'missing');
else {
  const xml = readFileSync(sitemap, 'utf8');
  const locs = [...xml.matchAll(/<loc>([^<]+)<\/loc>/g)].map((m) => m[1]);
  if (!locs.length) fail('sitemap-0.xml', 'no <loc> entries');
  if (locs.length !== 38) fail('sitemap-0.xml', `expected 38 URLs, found ${locs.length}`);
  for (const loc of locs) {
    if (!loc.startsWith(ORIGIN)) fail('sitemap-0.xml', `wrong origin/base: ${loc}`);
    if (/\/zh(\/|$)/.test(loc)) fail('sitemap-0.xml', `legacy alias in sitemap: ${loc}`);
    if (/\/404\//.test(loc)) fail('sitemap-0.xml', `404 in sitemap: ${loc}`);
  }
  for (const required of [ORIGIN, `${ORIGIN}en/`, `${ORIGIN}docs/guide/`, `${ORIGIN}en/docs/guide/`, `${ORIGIN}docs/update/`, `${ORIGIN}en/docs/update/`, `${ORIGIN}docs/migrate/`, `${ORIGIN}en/docs/migrate/`]) {
    if (!locs.includes(required)) fail('sitemap-0.xml', `missing ${required}`);
  }
  notes.push(`sitemap: ${locs.length} URLs (zh root + en/ mirror)`);
}
const robots = path.join(dist, 'robots.txt');
if (!existsSync(robots)) fail('robots.txt', 'missing');
else if (!readFileSync(robots, 'utf8').includes(`${ORIGIN}sitemap-index.xml`)) {
  fail('robots.txt', 'sitemap URL is missing the base path');
}

// Product requirements that are easy to lose in a refactor.
for (const homeName of ['index.html', 'en/index.html']) {
  const home = htmlByPath.get(homeName) || '';
  for (const id of ['install', 'product', 'surfaces', 'screenshots', 'versions', 'lineage', 'registry', 'community', 'stars']) {
    if (!home.includes(`id="${id}"`)) fail(homeName, `missing section #${id}`);
  }
  const tabs = [...home.matchAll(/data-ip-tab="([^"]+)"/g)].map((m) => m[1]);
  if (tabs.length !== 0) fail(homeName, `platform download tabs should be gone, found ${tabs.length}`);
  if (!home.includes(`${current} 是当前版本`)) fail(homeName, `${current} is not marked current`);
  if (!home.includes('0.3.0 仅作回退')) fail(homeName, '0.3.0 is not marked legacy/rollback');
  if (!home.includes('0.9.0 已撤包')) fail(homeName, '0.9.0 withdrawal is not stated');
  if (!home.includes('新建会话没有输入框，版本检查也失败')) fail(homeName, 'withdrawal reason is missing');
  if (!home.includes('安装器会自动备份数据、卸载旧版、导入会话')) fail(homeName, 'one-click upgrade promise is missing');
  if (!home.includes('手动步骤（一般用不到）')) fail(homeName, 'manual fallback is not folded/labelled');
  if (!home.includes(`0.3.0 → ${current} 是一次性手动升级`)) fail(homeName, 'one-time upgrade / in-app update distinction is missing');
  if (!home.includes('%LOCALAPPDATA%\\Reasonix Studio (Rust)')) fail(homeName, 'new Windows install directory is missing');
  if (!home.includes('~/.reasonix-rs')) fail(homeName, 'new data directory is missing');
  if (!home.includes('Reasonix Studio (Rust)')) fail(homeName, 'product name is missing');
  if (!home.includes('reasonix-rs')) fail(homeName, 'reasonix-rs command is missing');
  if (!home.includes('reasonix-rs acp')) fail(homeName, 'ACP command is not reasonix-rs acp');

  // The install panel has exactly one primary CTA, and it points at the tag of
  // the pinned current release; the stable 1.0.0 tag does not exist to link to.
  const installStart = home.indexOf('id="install"');
  const installEnd = home.indexOf('id="product"');
  const installHtml = installStart >= 0 && installEnd > installStart ? home.slice(installStart, installEnd) : '';
  const mainCta = installHtml.match(/<a[^>]*class="[^"]*install-main[^"]*"[^>]*href="([^"]+)"/i);
  if (!mainCta || !mainCta[1].endsWith(`releases/tag/${currentTag}`)) fail(homeName, `main CTA does not open the ${currentTag} release page`);
  if (mainCta && mainCta[1].includes('releases?q=studio-v')) fail(homeName, 'main CTA still uses the retired tag-prefix filter');
  if (mainCta && mainCta[1].includes('studio-v0.3.0')) fail(homeName, 'main CTA points at the legacy 0.3.0 release');
  if (home.includes('q=studio-v')) fail(homeName, 'a home-page link still uses the retired releases filter');
  if (/releases\/tag\/studio-v1\.0\.0(?![-.\w])/.test(home)) fail(homeName, 'a home-page link still points at the unpublished 1.0.0 tag page');
  if (!installHtml.includes('下载 Reasonix Studio ')) fail(homeName, 'main CTA copy is missing');
  if (!installHtml.includes(`Download Reasonix Studio ${current} (Rust) installer`)) fail(homeName, 'main CTA English copy is missing');
  if (!home.includes('No stable 1.0.0 has been published yet') || !home.includes('1.0.0 稳定版尚未发布')) {
    fail(homeName, 'the unpublished stable 1.0.0 is not stated');
  }
  if (!home.includes(`${current} 是当前版本`) || !home.includes(`${current} is the current release`)) {
    fail(homeName, 'the current version is not named in both languages');
  }
  const installPrimary = installHtml.match(/class="btn btn-dark/gi) || [];
  if (installPrimary.length !== 1) fail(homeName, `install panel must have one primary CTA, found ${installPrimary.length}`);
  const mainCardStart = installHtml.indexOf('install-main-card');
  const manualStart = installHtml.indexOf('manual-steps');
  const mainCard = mainCardStart >= 0 && manualStart > mainCardStart ? installHtml.slice(mainCardStart, manualStart) : '';
  if (mainCard.includes('studio-v0.3.0')) fail(homeName, '0.3.0 release link appears in the main CTA/card');
  if (!installHtml.includes('href="https://github.com/1012905/DeepSeek-Reasonix-rs/releases/tag/studio-v0.3.0"')) fail(homeName, 'legacy 0.3.0 link is missing');
  if (!installHtml.includes('Legacy')) fail(homeName, '0.3.0 is not labelled Legacy');
  if (/<details[^>]*class="[^"]*manual-steps[^"]*"[^>]*\sopen(?:\s|>)/i.test(installHtml)) fail(homeName, 'manual steps are open by default');
  if (!home.includes('https://github.com/1012905/DeepSeek-Reasonix-rs/releases')) fail(homeName, 'no Releases fallback link');
  if (/releases\/download\/studio-v0\.9\.0|releases\/tag\/studio-v0\.9\.0/.test(home)) fail(homeName, 'links to a 0.9.0 release asset or tag');  if (home.includes('Download 0.9.0') || home.includes('下载 0.9.0')) fail(homeName, 'still offers a 0.9.0 download');
  if (!home.includes('data-copy')) fail(homeName, 'no copy control');
  if (!home.includes('screenshots/shell-dark.png')) fail(homeName, 'no real product screenshot');
  if (!/src="[^"]*screenshots\/shell-dark\.png"[^>]*loading="lazy"/.test(home)) fail(homeName, 'screenshot not lazy-loaded');
  for (const needle of [
    'github.com/1012905/reasonix-registry',
    'integrations/dsh-plugin',
    '0.2.1-rc.2',
    'cordis.patch.yml',
  ]) {
    if (!home.includes(needle)) fail(homeName, `missing DSH/registry fact: ${needle}`);
  }
  if (!/ACP client/i.test(home) || !/available once/i.test(home)) {
    fail(homeName, 'VS Code is not labelled as an unavailable ACP client');
  }  if (home.includes('Editor · ACP') || home.includes('编辑器 · ACP')) fail(homeName, 'VS Code still listed as a supported surface');
  for (const needle of [
    '1127438296',
    'DeepSeek-Reasonix-rs 交流群',
    'DeepSeek-Reasonix-rs community group (QQ, 1127438296)',
    '社区群，非上游官方群',
    'qq-group.png',
    'data-copy="1127438296"',
    'https://qm.qq.com/q/2aEdbOOLW8',
  ]) {
    if (!home.includes(needle)) fail(homeName, `missing QQ community fact: ${needle}`);
  }
  const qqJoin = home.match(/<a[^>]*href="https:\/\/qm\.qq\.com\/q\/2aEdbOOLW8"[^>]*>/i);
  if (!qqJoin || !/target="_blank"/.test(qqJoin[0]) || !/rel="noreferrer"/.test(qqJoin[0])) {
    fail(homeName, 'QQ join link must open in a new tab with rel="noreferrer"');
  }
  if (home.includes('1093562660')) fail(homeName, 'uses the upstream official group number');
  if (home.includes('qm.qq.com/q/i59b0z2R8s')) fail(homeName, 'join link points at the upstream official group');
  if (home.includes('没有可猜的加入短链') || home.includes('no join short-link to guess')) {
    fail(homeName, 'still claims there is no join short-link');
  }
}

// Root language is Chinese and the old English title is no longer the title.
const root = htmlByPath.get('index.html') || '';
if (!/<html[^>]*\slang="zh-CN"/i.test(root)) fail('index.html', 'root page must be lang="zh-CN"');
if (!/<meta\s+property="og:locale"\s+content="zh_CN"/i.test(root)) fail('index.html', 'root og:locale must be zh_CN');
if (!/<link\s+rel="alternate"\s+hreflang="en"\s+href="[^"]*\/en\/"/i.test(root)) fail('index.html', 'missing hreflang="en"');
if (!/<link\s+rel="alternate"\s+hreflang="x-default"\s+href="https:\/\/reasonix\.qd\.je\/"/i.test(root)) {
  fail('index.html', 'x-default must point at the Chinese root on the custom domain');
}
if (!/class="[^"]*l-zh/.test(root)) fail('index.html', 'root page has no Chinese copy');

// Legacy aliases must exist and point at the new paths.
const aliasExpectations = [
  ['zh/index.html', `${ORIGIN}`],
  ['zh/docs/index.html', `${ORIGIN}docs/`],
  ['zh/docs/guide/index.html', `${ORIGIN}docs/guide/`],
  ['zh/changelog/index.html', `${ORIGIN}changelog/`],
  ['zh/changelog/v0.9.0/index.html', `${ORIGIN}changelog/v0.9.0/`],
];
for (const [alias, target] of aliasExpectations) {
  const html = htmlByPath.get(alias);
  if (!html) {
    fail(alias, 'legacy alias missing');
    continue;
  }
  if (!html.includes(`rel="canonical" href="${target}"`)) fail(alias, `canonical does not point at ${target}`);
  if (!html.includes(`url=${target}`)) fail(alias, `refresh does not point at ${target}`);
}

if (!existsSync(path.join(dist, 'changelog/v0.9.0/index.html'))) fail('changelog', 'v0.9.0 zh page missing');
if (!existsSync(path.join(dist, 'en/changelog/v0.9.0/index.html'))) fail('changelog', 'v0.9.0 en page missing');
const log09 = htmlByPath.get('changelog/v0.9.0/index.html') || '';
if (!/Withdrawn|已撤包/.test(log09)) fail('changelog/v0.9.0', 'missing Withdrawn marker');
if (!log09.includes('studio-v0.9.0')) fail('changelog/v0.9.0', 'tag note missing');
if (!existsSync(path.join(dist, 'changelog/v0.3.0/index.html'))) fail('changelog', 'v0.3.0 zh page missing');
const log03 = htmlByPath.get('changelog/v0.3.0/index.html') || '';
if (!/Legacy|老版本/.test(log03)) fail('changelog/v0.3.0', 'missing Legacy marker');
const logIndex = htmlByPath.get('changelog/index.html') || '';
if (!/Withdrawn|已撤包/.test(logIndex)) fail('changelog/index.html', '0.9.0 row is not marked withdrawn');
if (!/Current · installer|当前版本 · 安装包/.test(logIndex)) fail('changelog/index.html', 'no row is marked current');
if (!logIndex.includes(`>${current}<`)) fail('changelog/index.html', `the current row does not name ${current}`);
if (!/log-badge pre/.test(logIndex)) fail('changelog/index.html', 'a pre-release row carries no Pre-release badge');
if (!/Legacy|老版本/.test(logIndex)) fail('changelog/index.html', '0.3.0 is not marked legacy');
if (!existsSync(path.join(dist, 'changelog', `v${current}`, 'index.html'))) fail('changelog', `v${current} zh page missing`);
if (!existsSync(path.join(dist, 'en', 'changelog', `v${current}`, 'index.html'))) fail('changelog', `v${current} en page missing`);
if (!existsSync(path.join(dist, '404.html'))) fail('404.html', 'missing');

const docPages = [...htmlByPath.keys()].filter((n) => /^docs\/[^/]+\/index\.html$/.test(n));
if (docPages.length !== 7) fail('docs', `expected 7 zh doc pages, found ${docPages.length}`);
const enDocPages = [...htmlByPath.keys()].filter((n) => /^en\/docs\/[^/]+\/index\.html$/.test(n));
if (enDocPages.length !== 7) fail('en/docs', `expected 7 en doc pages, found ${enDocPages.length}`);

const updateZh = htmlByPath.get('docs/update/index.html') || '';
const updateEn = htmlByPath.get('en/docs/update/index.html') || '';
// Both sides render `main`'s document, which has no Chinese copy, so the gate
// names what that document states: the channel, the checks, the rollback shape.
const updateFacts = [
  'There is no telemetry and no third-party update source',
  'studio-update/latest.json',
  'Verification order',
  'SHA-256',
  'minisign',
  'Install and rollback model',
  'The held release',
  'HTTP surface',
];
for (const [name, html] of [
  ['docs/update/index.html', updateZh],
  ['en/docs/update/index.html', updateEn],
]) {
  if (!html) fail(name, 'update page missing');
  for (const needle of updateFacts) if (!html.includes(needle)) fail(name, `missing update fact: ${needle}`);
}

const migrateZh = htmlByPath.get('docs/migrate/index.html') || '';
const migrateEn = htmlByPath.get('en/docs/migrate/index.html') || '';
for (const [name, html, needles] of [
  ['docs/migrate/index.html', migrateZh, ['从 0.3.0 升级到 1.0.0', '从上游 Reasonix Studio 导入', '从已撤包的 0.9.0 回退到 0.3.0', 'reasonix-rs import --from ~/.reasonix', '%LOCALAPPDATA%\\Reasonix Studio (Rust)', '~/.reasonix-rs', '一次性手动升级', '0.3.0 的更新器不会被喂 1.0.0', '应用内自动更新', 'identifier 已经变过', '确认新版本能打开会话后再删']],
  ['en/docs/migrate/index.html', migrateEn, ['Upgrade from 0.3.0 to 1.0.0', 'Import from upstream Reasonix Studio', 'Roll back from the withdrawn 0.9.0 to 0.3.0', 'reasonix-rs import --from ~/.reasonix', '%LOCALAPPDATA%\\Reasonix Studio (Rust)', '~/.reasonix-rs', 'one-time manual upgrade', 'The 0.3.0 updater will not be offered 1.0.0', 'updates happen in-app', 'identifier already changed', 'only after the new build opens your sessions']],
]) {
  if (!html) fail(name, 'migration page missing');
  for (const needle of needles) if (!html.includes(needle)) fail(name, `missing migration fact: ${needle}`);
}

// No page may keep an upstream identity link or the retired release filter.
const upstreamPages = [];
const retiredFilterPages = [];
const oldInstallDirPages = [];
for (const [name, html] of htmlByPath) {
  if (html.includes('esengine/DeepSeek-Reasonix')) upstreamPages.push(name);
  if (html.includes('q=studio-v')) retiredFilterPages.push(name);
  // The Tauri currentUser install lands directly under %LOCALAPPDATA%; the
  // extra Programs segment was never accurate and must not come back.
  if (html.includes('Programs' + '\\Reasonix Studio')) oldInstallDirPages.push(name);
}
if (upstreamPages.length) fail('upstream links', `pages link to the upstream repository: ${upstreamPages.join(', ')}`);
if (retiredFilterPages.length) fail('releases filter', `pages still use q=studio-v: ${retiredFilterPages.join(', ')}`);
if (oldInstallDirPages.length) fail('install dir', `pages still use the Programs\\ install path: ${oldInstallDirPages.join(', ')}`);
notes.push(`upstream repository links: ${upstreamPages.length} (must be 0)`);
notes.push(`q=studio-v occurrences: ${retiredFilterPages.length} (must be 0)`);
notes.push(`programs-segment install path occurrences: ${oldInstallDirPages.length} (must be 0)`);

// Every release a page names must be a release this site pins: the stable
// `1.0.0` tag never existed, and an unlisted number is copy nobody measured.
const unpinnedReleaseRefs = [];
for (const [name, html] of htmlByPath) {
  // A release the page itself names must be pinned. A fenced block quotes another
  // line's catalog data — the retired Go index's tags — and is not site copy.
  const prose = html.replace(/<pre[\s\S]*?<\/pre>/gi, ' ');
  for (const m of prose.matchAll(/releases\/(?:tag|download)\/studio-v([0-9][0-9A-Za-z.-]*)/g)) {
    if (!pinnedVersions.has(m[1])) unpinnedReleaseRefs.push(`${name} -> studio-v${m[1]}`);
  }
}
if (unpinnedReleaseRefs.length) fail('release refs', `pages name a release the pinned line does not carry: ${unpinnedReleaseRefs.join(', ')}`);
notes.push(`studio-v references outside the pinned line: ${unpinnedReleaseRefs.length} (must be 0)`);

// `releases/latest` belongs to the withdrawn 0.9.0, so a link through that slot
// cannot resolve to a current artifact.
const latestSlotHits = [];
for (const [name, html] of htmlByPath) {
  if (html.includes('releases/latest/')) latestSlotHits.push(name);
}
if (latestSlotHits.length) fail('releases/latest', `links go through the occupied latest slot: ${latestSlotHits.join(', ')}`);
notes.push(`releases/latest links: ${latestSlotHits.length} (must be 0)`);

// Product-identity boundaries for the built output.
const legacyPathOutsideMigrate = [];
const bareAcp = [];
const oldIdentifier = [];
for (const [name, html] of htmlByPath) {
  if (html.includes('com.esengine.reasonix-studio')) oldIdentifier.push(name);
  if (/(?<![\w-])reasonix\s+acp/.test(html)) bareAcp.push(name);
  const legacyPathAllowed = new Set([
    'index.html', 'en/index.html',
    'docs/update/index.html', 'en/docs/update/index.html',
    'docs/migrate/index.html', 'en/docs/migrate/index.html',
  ]);
  if (/~\/\.reasonix(?!-rs)/.test(html) && !legacyPathAllowed.has(name)) {
    legacyPathOutsideMigrate.push(name);
  }
}
if (oldIdentifier.length) fail('identity', `old bundle identifier remains: ${oldIdentifier.join(', ')}`);
if (bareAcp.length) fail('commands', `bare \`reasonix acp\` remains: ${bareAcp.join(', ')}`);
if (legacyPathOutsideMigrate.length) fail('paths', `~/.reasonix appears outside the migration page: ${legacyPathOutsideMigrate.join(', ')}`);
notes.push('old bundle identifier: 0 (must be 0)');
notes.push('bare `reasonix acp`: 0 (must be 0)');
notes.push('`~/.reasonix` outside legacy-context pages: 0 (must be 0)');

// The 0.9.0 release is a draft; no built page may keep a binary download link.
const withdrawnAssetHits = [];
for (const [name, html] of htmlByPath) {
  const hits = html.match(/releases\/download\/studio-v0\.9\.0/g);
  if (hits) withdrawnAssetHits.push(`${name} (${hits.length})`);
}
if (withdrawnAssetHits.length) fail('0.9.0 assets', `download links remain: ${withdrawnAssetHits.join(', ')}`);
notes.push('studio-v0.9.0 download links: 0 (must be 0)');

notes.push(`reasonix.io links: ${reasonixIoLinks} (must be 0)`);
notes.push(`reasonix.io occurrences in output: ${reasonixIoRaw} (must be 0)`);
notes.push(`reasonix.cn occurrences in output: ${reasonixCnRaw} (must be 0)`);
if (reasonixIoLinks !== 0) fail('reasonix.io', 'outbound references remain');
if (reasonixIoRaw !== 0) fail('reasonix.io', 'dead marketing domain appears in the build');
if (reasonixCnRaw !== 0) fail('reasonix.cn', 'domain with an expired certificate appears in the build');

console.log(`checked ${htmlFiles.length} HTML pages, ${files.length} files`);
for (const note of notes) console.log(`  ${note}`);
if (errors.length) {
  console.error(`\n${errors.length} problem(s):`);
  for (const error of errors) console.error(`  - ${error}`);
  process.exit(1);
}
console.log('verify-site: OK');
