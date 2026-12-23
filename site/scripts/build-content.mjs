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
const docsBlob = `${repo}/blob/main/docs`;
const docsRaw = `${repo}/raw/main/docs`;

// The commit this site was recovered from. Its migration guides were never
// landed on `main`, so their source links must name the SHA.
const seedRef = '64ac95efed9922d30342d47e9502e2e7f131fe46';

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
    descEn: 'Where Reasonix Studio (Rust) keeps config, secrets, sessions, memory and caches on each platform.',
    descZh: 'Reasonix Studio (Rust) 在各平台保存配置、密钥、会话、记忆与缓存的位置。',
  },
  {
    slug: 'migrate',
    file: 'MIGRATE.md',
    zh: 'MIGRATE.zh-CN.md',
    titleEn: 'Migrating to Reasonix Studio (Rust)',
    titleZh: '迁移到 Reasonix Studio (Rust)',
    descEn: 'Import sessions from upstream, recover from the withdrawn 0.9.0 build, and run both products side by side.',
    descZh: '从上游导入会话与配置、从已撤包的 0.9.0 回退，以及让两个产品并存而不互相覆盖。',
    // Neither file landed on main; the source link must name the commit that has it.
    ref: seedRef,
    zhRef: seedRef,
  },
  {
    slug: 'update',
    file: 'UPDATE.md',
    zh: null,
    titleEn: 'Updates',
    titleZh: '自动更新',
    descEn: 'The update channel the client polls, the verification order before an installer runs, and how a rollback is staged.',
    descZh: '客户端轮询的更新通道、安装器运行前的校验顺序，以及回退的编排方式。',
    // The seed fork of this page told readers the updater polls a release asset;
    // the live document names the channel the client actually asks, so the fork
    // is retired instead of kept beside it. No live ref carries a Chinese copy.
  },
];

// Published Studio releases that also have a notes file, newest first. Dates are
// the GitHub `published_at` values, pinned in `src/data/release-line.json` so the
// build stays offline and the pages read the same table. `1.0.0` is absent on
// purpose: the Rust line ships `1.0.0-alpha.N` and there is no `studio-v1.0.0`
// release, only a pre-renumbering notes file.
const releaseLine = JSON.parse(
  readFileSync(path.join(siteRoot, 'src', 'data', 'release-line.json'), 'utf8'),
);
const RELEASES = releaseLine.list;
const currentTag = `studio-v${releaseLine.current}`;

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

// The published docs were inherited from the upstream line. Keep their
// substance, but make the site's own identity and paths consistent at render
// time: this repository ships `reasonix-rs`, stores data in ~/.reasonix-rs and
// calls the product Reasonix Studio (Rust).
const DOC_TERMS = [
  ['Reasonix Studio (Rust)', 'Reasonix Studio (Rust)'],
  ['Reasonix Studio', 'Reasonix Studio'],
  ['DeepSeek-Reasonix-rs', 'DeepSeek-Reasonix-rs'],
  ['DeepSeek-Reasonix', 'DeepSeek-Reasonix'],
  ['Reasonix 1.x', 'Reasonix 1.x'],
  ['Reasonix 2.x', 'Reasonix 2.x'],
];
const VERSIONED_UPSTREAM = /Reasonix v[12]\.[0-9][0-9.]*/g;

// Rewrites prose only: a version inside `<code>` or `<pre>` is a literal tag,
// file name or JSON field and must reach the reader exactly as the source wrote it.
function mapProse(html, fn) {
  return html.replace(/<pre[\s\S]*?<\/pre>|<code[\s\S]*?<\/code>/gi, (block) => `\u0000${block}\u0000`)
    .split('\u0000')
    .map((part, i) => (i % 2 ? part : fn(part)))
    .join('');
}

function normalizeDocHtml(html, slug, ref) {
  // The inherited install/migration prose names bare `1.0.0` as the build to
  // install; no `studio-v1.0.0` release exists, so render the pinned current one.
  html = mapProse(html, (prose) => prose.replace(/(?<![\w.-])1\.0\.0(?![\w.-])/g, releaseLine.current));
  // A copy still pinned to the seed commit also writes that claim as code, so its
  // exact-version span moves too. A live ref's spans are literals and stay put.
  if (ref === seedRef) {
    html = html.replace(/<code>1\.0\.0<\/code>/g, `<code>${releaseLine.current}</code>`);
    // `releases/latest` still resolves to the withdrawn 0.9.0, which publishes no
    // `latest.json`; the pinned tag is the address that serves that catalog today.
    html = html.split(`${repo}/releases/latest/download/`).join(`${repo}/releases/download/${currentTag}/`);
  }

  // Keep the legacy backup path available to the migration page only. Every
  // other page must use the current data directory.
  if (!['migrate', 'update'].includes(slug)) {
    html = html.replace(/~\/\.reasonix(?!-rs)/g, '~/.reasonix-rs');
    html = html.replace(/%APPDATA%\\reasonix/gi, '%USERPROFILE%\\.reasonix-rs');
    html = html.replace(/%AppData%\\reasonix/gi, '%USERPROFILE%\\.reasonix-rs');
  }
  html = html.replace(/\.reasonix\/reasonix\.toml/g, '.reasonix-rs/reasonix-rs.toml');
  html = html.replace(/reasonix\.toml/g, 'reasonix-rs.toml');

  // Command examples: `reasonix acp`, `reasonix run`, config subcommands and
  // the bare TUI invocation all become `reasonix-rs`. Package names and
  // upstream install recipes are left alone.
  html = html.replace(
    /(?<![\w./-])reasonix(?=[ \t]+(?:acp|run|setup|web|mcp|plugin|config|import|upgrade|update|serve|session|trust|doctor|review|report|tui|--|-[a-z]))/g,
    'reasonix-rs',
  );
  html = html.replace(/<code>reasonix<\/code>/g, '<code>reasonix-rs</code>');
  html = html.replace(/(^|\n)([ \t]*)(?:\$ )?reasonix(?=[ \t]*(?:\n|<\/code>|<br))/g, (m) =>
    m.replace(/reasonix$/, 'reasonix-rs'),
  );

  // Product prose. Protect upstream history and repository names first, then
  // expand the remaining bare product name. Existing full names are protected
  // so the replacement is idempotent.
  const held = [];
  const hold = (value) => {
    const token = `@@RXTERM${held.length}@@`;
    held.push(value);
    return token;
  };
  html = html.replace(VERSIONED_UPSTREAM, (m) => hold(m));
  for (const [term, value] of DOC_TERMS) {
    html = html.replaceAll(term, hold(value));
  }
  html = html.replace(/\bReasonix\b/g, 'Reasonix Studio (Rust)');
  html = html.replace(/@@RXTERM(\d+)@@/g, (_, i) => held[Number(i)]);

  return html;
}

function renderMarkdown(md, slug, ref) {
  currentSlug = slug;
  let html = marked.parse(stripBreadcrumb(stripFrontMatter(md)), { async: false });
  // The upstream docs still point readers at the old marketing domain. It is
  // not reachable and must not be promoted; send those references to this site.
  html = html.replace(/https?:\/\/(?:www\.)?reasonix\.io\b/gi, 'https://reasonix.qd.je/');
  html = html.replace(/https?:\/\/(?:www\.)?reasonix\.cn\b/gi, 'https://reasonix.qd.je/');
  // ACP identifiers keep the product's protocol namespace (`_reasonix.io/...`)
  // but the build output must not contain either dead marketing domain as a
  // literal. Escaping only the dot renders and copies the same text.
  html = html.replace(/reasonix\.(io|cn)/gi, 'reasonix&#46;$1');
  html = normalizeDocHtml(html, slug, ref);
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
  const zhSide = lang === 'zh';
  const file = zhSide && doc.zh ? doc.zh : doc.file;
  const abs = path.join(repoRoot, 'docs', file);
  if (!existsSync(abs)) throw new Error(`missing doc source: docs/${file}`);
  const ref = (zhSide ? doc.zhRef || doc.ref : doc.ref) || 'main';
  const raw = readFileSync(abs, 'utf8');
  const { html, headings } = renderMarkdown(raw, doc.slug, ref);
  return {
    html,
    headings: headings.filter((h) => h.level <= 3),
    source: `docs/${file}`,
    ref,
    translated: zhSide ? Boolean(doc.zh) : true,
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
      current: entry.version === releaseLine.current,
      prerelease: entry.version.includes('-'),
      source: `release-notes/studio/${entry.version}.md`,
      withdrawn: Boolean(entry.withdrawn),
      legacy: Boolean(entry.legacy),
      releaseUrl: entry.withdrawn
        ? `${repo}/releases`
        : `${repo}/releases/tag/studio-v${entry.version}`,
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
