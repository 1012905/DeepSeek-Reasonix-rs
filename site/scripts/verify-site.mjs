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
const BASE = '/DeepSeek-Reasonix-rs';
const ORIGIN_ROOT = 'https://1012905.github.io';
const ORIGIN = `${ORIGIN_ROOT}${BASE}/`;
const CJK = /[\u3400-\u9fff]/;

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
  if (!clean.startsWith(`${BASE}/`) && clean !== BASE) return null;
  const inner = clean.slice(BASE.length).replace(/^\//, '');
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
    if (titles.has(titleText)) pageIssues.push(`duplicate title with ${titles.get(titleText)}`);
    else titles.set(titleText, name);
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
    if (!href || href.startsWith('#') || /^(?:mailto:|tel:|https?:)/i.test(href)) continue;
    const target = href.startsWith('/') ? distTarget(href) : path.resolve(path.dirname(file), href.split('#')[0].split('?')[0] || '.');
    const check = href.startsWith('/') ? target : (href.endsWith('/') ? path.join(target, 'index.html') : target);
    if (!check || !existsSync(check)) pageIssues.push(`dead link ${href}`);
  }

  // Absolute paths must carry the repository base.
  for (const m of html.matchAll(/(?:href|src)="(\/[^"]*)"/gi)) {
    if (!m[1].startsWith(`${BASE}/`) && m[1] !== BASE) pageIssues.push(`unprefixed absolute path ${m[1]}`);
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
    if (h1 && !CJK.test(h1Text) && !/^Reasonix \d/.test(h1Text)) pageIssues.push('zh page h1 has no Chinese text');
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
  if (locs.length !== 26) fail('sitemap-0.xml', `expected 26 URLs, found ${locs.length}`);
  for (const loc of locs) {
    if (!loc.startsWith(ORIGIN)) fail('sitemap-0.xml', `wrong origin/base: ${loc}`);
    if (/\/zh(\/|$)/.test(loc)) fail('sitemap-0.xml', `legacy alias in sitemap: ${loc}`);
    if (/\/404\//.test(loc)) fail('sitemap-0.xml', `404 in sitemap: ${loc}`);
  }
  for (const required of [ORIGIN, `${ORIGIN}en/`, `${ORIGIN}docs/guide/`, `${ORIGIN}en/docs/guide/`]) {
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
  for (const id of ['install', 'product', 'surfaces', 'screenshots', 'versions', 'lineage', 'registry', 'stars']) {
    if (!home.includes(`id="${id}"`)) fail(homeName, `missing section #${id}`);
  }
  const tabs = [...home.matchAll(/data-ip-tab="([^"]+)"/g)].map((m) => m[1]);
  if (tabs.length !== 3) fail(homeName, `expected 3 install tabs, found ${tabs.length}`);
  if (!home.includes('data-copy')) fail(homeName, 'install commands have no copy control');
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
  }
  if (home.includes('Editor · ACP') || home.includes('编辑器 · ACP')) fail(homeName, 'VS Code still listed as a supported surface');
}

// Root language is Chinese and the old English title is no longer the title.
const root = htmlByPath.get('index.html') || '';
if (!/<html[^>]*\slang="zh-CN"/i.test(root)) fail('index.html', 'root page must be lang="zh-CN"');
if (!/<meta\s+property="og:locale"\s+content="zh_CN"/i.test(root)) fail('index.html', 'root og:locale must be zh_CN');
if (!/<link\s+rel="alternate"\s+hreflang="en"\s+href="[^"]*\/en\/"/i.test(root)) fail('index.html', 'missing hreflang="en"');
if (!/<link\s+rel="alternate"\s+hreflang="x-default"\s+href="[^"]*\/DeepSeek-Reasonix-rs\/"/i.test(root)) {
  fail('index.html', 'x-default must point at the Chinese root');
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
if (!existsSync(path.join(dist, '404.html'))) fail('404.html', 'missing');

const docPages = [...htmlByPath.keys()].filter((n) => /^docs\/[^/]+\/index\.html$/.test(n));
if (docPages.length !== 6) fail('docs', `expected 6 zh doc pages, found ${docPages.length}`);
const enDocPages = [...htmlByPath.keys()].filter((n) => /^en\/docs\/[^/]+\/index\.html$/.test(n));
if (enDocPages.length !== 6) fail('en/docs', `expected 6 en doc pages, found ${enDocPages.length}`);

// No leftover upstream identity in the pages this fork authors. Documentation
// may legitimately link to upstream source when describing the 1.x line.
for (const [name, html] of htmlByPath) {
  if (name !== 'index.html' && name !== 'en/index.html' && !name.startsWith('changelog/') && !name.startsWith('en/changelog/')) continue;
  const stray = html.match(/https:\/\/github\.com\/esengine\/DeepSeek-Reasonix\/releases/g);
  if (stray) fail(name, 'links to upstream release downloads');
}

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
