// Build-time content pipeline.
//
// Renders the selected Markdown documents from `docs/` and the published
// release notes from `release-notes/studio/` into JSON that Astro imports.
// No network access: every input is a file in this repository, so the site
// builds identically on a laptop and in CI.
import { marked } from 'marked';
import { existsSync, mkdirSync, readFileSync, readdirSync, writeFileSync } from 'node:fs';
import path from 'node:path';
import { fileURLToPath } from 'node:url';

const here = path.dirname(fileURLToPath(import.meta.url));
const siteRoot = path.resolve(here, '..');
const repoRoot = path.resolve(siteRoot, '..');
const outDir = path.join(siteRoot, '.generated');

const repo = 'https://github.com/1012905/DeepSeek-Reasonix-rs';
const docsBlob = `${repo}/blob/studio/docs`;
const docsRaw = `${repo}/raw/studio/docs`;

// The documents this site publishes. Kept deliberately short: these are the
// pages a reader needs before installing and extending the product. The rest
// of docs/ stays in the repository.
const DOCS = [
  {
    slug: 'guide',
    file: 'GUIDE.md',
    zh: 'GUIDE.zh-CN.md',
    titleEn: 'Guide',
    titleZh: '使用指南',
    descEn: 'Configuration, permissions, hooks, slash commands, plugins and day-to-day use.',
    descZh: '配置、权限、钩子、斜杠命令、插件与日常使用。',
  },
  {
    slug: 'cli',
    file: 'CLI.md',
    zh: 'CLI.zh-CN.md',
    titleEn: 'CLI reference',
    titleZh: 'CLI 参考',
    descEn: 'Interactive sessions, one-shot runs, resume, permission flags and in-session commands.',
    descZh: '交互会话、单次运行、恢复、权限参数与会话内命令。',
  },
  {
    slug: 'acp',
    file: 'ACP.md',
    zh: null,
    titleEn: 'ACP editor integration',
    titleZh: 'ACP 编辑器接入',
    descEn: 'Agent Client Protocol v1 over stdio: sessions, streaming, permissions and editors.',
    descZh: '基于 stdio 的 Agent Client Protocol v1：会话、流式消息、权限与编辑器。',
  },
  {
    slug: 'extensions',
    file: 'EXTENSIONS.md',
    zh: null,
    titleEn: 'Extensions',
    titleZh: '扩展',
    descEn: 'How plugin packages change runtime behaviour, ship providers, UI and sidecars.',
    descZh: '插件包如何改变运行时行为、提供 Provider、UI 与 Sidecar。',
  },
  {
    slug: 'config-paths',
    file: 'CONFIG_PATHS.md',
    zh: null,
    titleEn: 'Configuration paths',
    titleZh: '配置路径',
    descEn: 'Where Reasonix keeps config, secrets, sessions, memory and caches on each platform.',
    descZh: 'Reasonix 在各平台保存配置、密钥、会话、记忆与缓存的位置。',
  },
  {
    slug: 'migrating',
    file: 'MIGRATING.md',
    zh: null,
    titleEn: 'Moving between lines',
    titleZh: '版本线迁移',
    descEn: 'What the 1.x and 2.x lines share, and how to run both without losing sessions.',
    descZh: '1.x 与 2.x 共享什么，以及如何在同一台机器上并存而不丢会话。',
    noteEn:
      'This page was written for the 2.x line. The shared-home, session and configuration rules still apply, but the version numbers it mentions are upstream’s.',
    noteZh:
      '本页写于 2.x 版本线时期。共享 home、会话与配置的规则仍然适用，但文中的版本号属于上游。',
  },
];

// Published releases of this repository, newest first. Dates come from the
// GitHub releases API and are pinned here so the build stays offline.
const RELEASES = [
  { version: '0.9.0', date: '2026-12-04' },
  { version: '0.3.0', date: '2026-11-20' },
  { version: '0.2.0', date: '2026-11-20' },
  { version: '0.1.0', date: '2026-11-19' },
];

const docByFile = new Map(DOCS.map((d) => [d.file, d.slug]));
let currentSlug = '';

function slugify(text) {
  return String(text)
    .replace(/<[^>]+>/g, '')
    .replace(/`/g, '')
    .toLowerCase()
    .replace(/[^\p{L}\p{N}\s-]/gu, '')
    .trim()
    .replace(/\s+/g, '-')
    .replace(/-+/g, '-');
}

function rewriteHref(href) {
  if (!href || /^(?:[a-z]+:|\/\/|#)/i.test(href)) return href;
  const [pathPart, hash = ''] = href.split('#');
  const suffix = hash ? `#${hash}` : '';
  const base = pathPart.split('/').filter(Boolean).pop() || '';
  if (base === 'README.md' || base === 'README.zh-CN.md') return `../../${suffix}`;
  if (base.endsWith('.md')) {
    const slug = docByFile.get(base);
    if (slug) return `../${slug}/${suffix}`;
    return `${docsBlob}/${base}${suffix}`;
  }
  if (/\.(?:png|jpe?g|svg|gif|webp)$/i.test(pathPart)) {
    const rest = pathPart.replace(/^\.?\//, '').replace(/^docs\//, '');
    return `${docsRaw}/${rest}${suffix}`;
  }
  return href;
}

marked.use({
  gfm: true,
  // Documentation prose mentions literal tags such as `<title>`; render raw
  // HTML as text so a stray tag cannot swallow a paragraph or inject markup.
  renderer: {
    html(token) {
      return String(token.text)
        .replace(/&/g, '&amp;')
        .replace(/</g, '&lt;')
        .replace(/>/g, '&gt;');
    },
  },
  walkTokens(token) {
    if (token.type === 'link' && token.href) token.href = rewriteHref(token.href);
    if (token.type === 'image' && token.href) token.href = rewriteHref(token.href);
  },
});

function stripFrontMatter(md) {
  return md.replace(/^---\r?\n[\s\S]*?\r?\n---\r?\n/, '');
}

function stripBreadcrumb(md) {
  const lines = md.split(/\r?\n/);
  const kept = [];
  let seenHeading = false;
  let index = 0;
  for (const line of lines) {
    if (/^#\s/.test(line)) seenHeading = true;
    const inHead = index < 30;
    const isCrumb =
      /^<a href="[^"]*">.*<\/a>$/.test(line.trim()) ||
      /^&nbsp;·&nbsp;$/.test(line.trim()) ||
      /^<br\s*\/?>$/.test(line.trim()) ||
      /^<\/?p[^>]*>$/.test(line.trim());
    if (seenHeading && inHead && isCrumb) {
      index += 1;
      continue;
    }
    kept.push(line);
    index += 1;
  }
  return kept.join('\n');
}

function renderMarkdown(md, slug) {
  currentSlug = slug;
  let html = marked.parse(stripBreadcrumb(stripFrontMatter(md)), { async: false });
  // The upstream docs still point readers at the old marketing domain. It is
  // not reachable and must not be promoted; send those references to this site.
  html = html.replace(/https?:\/\/(?:www\.)?reasonix\.io\b/gi, 'https://1012905.github.io/DeepSeek-Reasonix-rs/');
  html = html.replace(/https?:\/\/(?:www\.)?reasonix\.cn\b/gi, 'https://1012905.github.io/DeepSeek-Reasonix-rs/');
  // ACP identifiers keep the product's protocol namespace (`_reasonix.io/...`)
  // but the build output must not contain either dead marketing domain as a
  // literal. Escaping only the dot renders and copies the same text.
  html = html.replace(/reasonix\.(io|cn)/gi, 'reasonix&#46;$1');
  // Wide tables and code blocks become keyboard-focusable scroll regions so
  // phones can pan them without the page itself scrolling sideways.
  html = html.replace(/<table([^>]*)>/g, '<div class="table-scroll" role="region" aria-label="Table — 表格" tabindex="0"><table$1>');
  html = html.replace(/<\/table>/g, '</table></div>');
  html = html.replace(/<pre>/g, '<pre tabindex="0" role="region" aria-label="Code — 代码">');
  const seen = new Map();
  const headings = [];
  html = html.replace(/<h([2-4])>([\s\S]*?)<\/h\1>/g, (_, level, inner) => {
    const text = inner.replace(/<[^>]+>/g, '').trim();
    let id = slugify(text) || 'section';
    const count = seen.get(id) || 0;
    seen.set(id, count + 1);
    if (count) id = `${id}-${count}`;
    headings.push({ level: Number(level), text, id });
    return `<h${level} id="${id}">${inner}<a class="anchor-link" href="#${id}" aria-label="Link to this section">#</a></h${level}>`;
  });
  return { html, headings };
}

function stripMarkdownInline(text) {
  return text
    .replace(/`([^`]+)`/g, '$1')
    .replace(/\*\*([^*]+)\*\*/g, '$1')
    .replace(/\[([^\]]+)\]\([^)]*\)/g, '$1')
    .trim();
}

function summarize(md) {
  const line = md
    .split(/\r?\n/)
    .map((l) => l.trim())
    .find((l) => l && !l.startsWith('#') && !l.startsWith('---') && !l.startsWith('<!--'));
  return line ? stripMarkdownInline(line) : '';
}

function readDoc(doc, lang) {
  const file = lang === 'zh' && doc.zh ? doc.zh : doc.file;
  const abs = path.join(repoRoot, 'docs', file);
  if (!existsSync(abs)) throw new Error(`missing doc source: docs/${file}`);
  const raw = readFileSync(abs, 'utf8');
  const { html, headings } = renderMarkdown(raw, doc.slug);
  return {
    html,
    headings: headings.filter((h) => h.level <= 3),
    source: `docs/${file}`,
    translated: lang === 'zh' ? Boolean(doc.zh) : true,
  };
}

function buildDocs() {
  return DOCS.map((doc) => {
    const en = readDoc(doc, 'en');
    const zh = readDoc(doc, 'zh');
    if (!doc.zh) zh.html = en.html;
    if (!doc.zh) zh.headings = en.headings;
    return {
      slug: doc.slug,
      titleEn: doc.titleEn,
      titleZh: doc.titleZh,
      descEn: doc.descEn,
      descZh: doc.descZh,
      noteEn: doc.noteEn || null,
      noteZh: doc.noteZh || null,
      en,
      zh,
    };
  });
}

function splitLanguages(raw) {
  const marker = '<!-- lang:en -->';
  const at = raw.indexOf(marker);
  if (at === -1) return { zh: raw.trim(), en: null };
  return {
    zh: raw.slice(0, at).replace(/<!--[\s\S]*?-->/g, '').trim(),
    en: raw.slice(at + marker.length).trim(),
  };
}

function buildReleases() {
  const notesDir = path.join(repoRoot, 'release-notes', 'studio');
  return RELEASES.map((entry) => {
    const rel = path.join(notesDir, `${entry.version}.md`);
    if (!existsSync(rel)) throw new Error(`missing release notes: release-notes/studio/${entry.version}.md`);
    const raw = readFileSync(rel, 'utf8');
    const parts = splitLanguages(raw);
    const zh = renderMarkdown(parts.zh, '');
    const en = parts.en ? renderMarkdown(parts.en, '') : null;
    return {
      version: entry.version,
      date: entry.date,
      tag: `studio-v${entry.version}`,
      source: `release-notes/studio/${entry.version}.md`,
      releaseUrl: `${repo}/releases/tag/studio-v${entry.version}`,
      summaryZh: summarize(parts.zh),
      summaryEn: parts.en ? summarize(parts.en) : null,
      zh: { html: zh.html, headings: zh.headings.filter((h) => h.level === 2) },
      en: en ? { html: en.html, headings: en.headings.filter((h) => h.level === 2) } : null,
    };
  });
}

const requested = process.env.STUDIO_RELEASE_VERSION || '';
if (requested) {
  const version = requested.replace(/^v/, '');
  if (!RELEASES.some((r) => r.version === version)) {
    console.error(`release ${version} has no notes in this build; refusing to publish a changelog without it`);
    process.exit(1);
  }
}

// Sanity check: the notes directory must still contain the files we render.
const onDisk = new Set(readdirSync(path.join(repoRoot, 'release-notes', 'studio')));
for (const r of RELEASES) {
  if (!onDisk.has(`${r.version}.md`)) throw new Error(`release notes for ${r.version} disappeared`);
}

mkdirSync(outDir, { recursive: true });
writeFileSync(path.join(outDir, 'docs.json'), JSON.stringify(buildDocs(), null, 2));
writeFileSync(path.join(outDir, 'releases.json'), JSON.stringify(buildReleases(), null, 2));

console.log(`content: ${DOCS.length} documents, ${RELEASES.length} releases -> site/.generated/`);
