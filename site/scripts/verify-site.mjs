// Post-build quality gate for the Reasonix site.
//
// Runs against site/dist after `astro build`. Everything here is local: it
// proves that the static output is self-contained, base-path correct, and that
// the English and Chinese trees are complete. Exit code 1 on any error.
import { existsSync, readFileSync, readdirSync, statSync } from 'node:fs';
import path from 'node:path';

const siteRoot = process.cwd();
const dist = path.join(siteRoot, 'dist');
const BASE = '/DeepSeek-Reasonix-rs';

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
  if (inner === '' ) return path.join(dist, 'index.html');
  if (clean.endsWith('/')) return path.join(abs, 'index.html');
  if (existsSync(abs) && statSync(abs).isFile()) return abs;
  return path.join(abs, 'index.html');
}

const titles = new Map();
const htmlByPath = new Map(htmlFiles.map((f) => [rel(f), readFileSync(f, 'utf8')]));

for (const file of htmlFiles) {
  const name = rel(file);
  const html = htmlByPath.get(name);
  const pageIssues = [];

  const lang = html.match(/<html[^>]*\slang="([^"]*)"/i);
  if (!lang || !lang[1].trim()) pageIssues.push('missing <html lang>');

  const title = html.match(/<title>([\s\S]*?)<\/title>/i);
  const titleText = title ? title[1].trim() : '';
  if (!titleText) pageIssues.push('missing or empty <title>');
  else {
    if (titles.has(titleText)) pageIssues.push(`duplicate title with ${titles.get(titleText)}`);
    else titles.set(titleText, name);
  }

  if (!/<meta\s+name="description"\s+content="[^"]+"/i.test(html)) pageIssues.push('missing meta description');
  const og = html.match(/<meta\s+property="og:image"\s+content="([^"]+)"/i);
  if (!og || !/^https:\/\//.test(og[1])) pageIssues.push('missing absolute og:image');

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

  // Chinese pages must carry a language switch target ("translation block").
  if (name.startsWith('zh/') && name !== 'zh/404.html') {
    if (!/data-lang="zh"/.test(html)) pageIssues.push('zh page without data-lang="zh"');
    if (!/data-lang-link="en"/.test(html)) pageIssues.push('zh page without language switch');
    if (/^zh\/(?:docs\/[^/]+\/|changelog\/v[^/]+\/)/.test(name) && !/data-translation="(?:complete|missing)"/.test(html)) {
      pageIssues.push('zh document page without translation block');
    }
  }

  for (const issue of pageIssues) fail(name, issue);
}

// English/Chinese pairs.
for (const name of htmlByPath.keys()) {
  if (name === '404.html') continue;
  const counterpart = name.startsWith('zh/') ? name.slice(3) : `zh/${name}`;
  if (!htmlByPath.has(counterpart)) fail(name, `missing counterpart ${counterpart}`);
}

// Sitemap and robots.
const sitemap = path.join(dist, 'sitemap-0.xml');
if (!existsSync(sitemap)) fail('sitemap-0.xml', 'missing');
else {
  const xml = readFileSync(sitemap, 'utf8');
  const locs = [...xml.matchAll(/<loc>([^<]+)<\/loc>/g)].map((m) => m[1]);
  if (!locs.length) fail('sitemap-0.xml', 'no <loc> entries');
  for (const loc of locs) {
    if (!loc.startsWith(`https://1012905.github.io${BASE}/`)) fail('sitemap-0.xml', `wrong origin/base: ${loc}`);
  }
  notes.push(`sitemap: ${locs.length} URLs`);
}
const robots = path.join(dist, 'robots.txt');
if (!existsSync(robots)) fail('robots.txt', 'missing');
else if (!readFileSync(robots, 'utf8').includes(`https://1012905.github.io${BASE}/sitemap-index.xml`)) {
  fail('robots.txt', 'sitemap URL is missing the base path');
}

// Product requirements that are easy to lose in a refactor.
const home = htmlByPath.get('index.html') || '';
for (const id of ['install', 'product', 'surfaces', 'screenshots', 'versions', 'lineage', 'stars']) {
  if (!home.includes(`id="${id}"`)) fail('index.html', `missing section #${id}`);
}
const tabs = [...home.matchAll(/data-ip-tab="([^"]+)"/g)].map((m) => m[1]);
if (tabs.length !== 3) fail('index.html', `expected 3 install tabs, found ${tabs.length}`);
if (!home.includes('data-copy')) fail('index.html', 'install commands have no copy control');
if (!home.includes('screenshots/shell-dark.png')) fail('index.html', 'no real product screenshot');
if (!/src="[^"]*screenshots\/shell-dark\.png"[^>]*loading="lazy"/.test(home)) fail('index.html', 'screenshot not lazy-loaded');
if (!existsSync(path.join(dist, 'changelog/v0.9.0/index.html'))) fail('changelog', 'v0.9.0 page missing');
if (!existsSync(path.join(dist, '404.html'))) fail('404.html', 'missing');

const docPages = [...htmlByPath.keys()].filter((n) => /^docs\/[^/]+\/index\.html$/.test(n));
if (docPages.length !== 6) fail('docs', `expected 6 doc pages, found ${docPages.length}`);

// No leftover upstream identity in the pages this fork authors. Documentation
// may legitimately link to upstream releases when describing the 1.x line.
for (const [name, html] of htmlByPath) {
  if (name !== 'index.html' && !name.startsWith('changelog/') && name !== 'zh/index.html' && !name.startsWith('zh/changelog/')) continue;
  const stray = html.match(/https:\/\/github\.com\/esengine\/DeepSeek-Reasonix\/releases/g);
  if (stray) fail(name, 'links to upstream release downloads');
}

console.log(`checked ${htmlFiles.length} HTML pages, ${files.length} files`);
for (const note of notes) console.log(`  ${note}`);
if (errors.length) {
  console.error(`\n${errors.length} problem(s):`);
  for (const error of errors) console.error(`  - ${error}`);
  process.exit(1);
}
console.log('verify-site: OK');
