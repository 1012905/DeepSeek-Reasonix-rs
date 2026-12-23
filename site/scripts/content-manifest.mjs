// The single declaration of what the site publishes: each documentation page,
// the Markdown side it renders, and the ref that carries that side.
// `build-content.mjs` renders this table; `stage-content.mjs` stages it.
export const SEED_REF = '64ac95efed9922d30342d47e9502e2e7f131fe46';

// Kept deliberately short: these are the pages a reader needs before installing
// and extending the product. The rest of docs/ stays in the repository.
export const DOCS = [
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
    ref: SEED_REF,
    zhRef: SEED_REF,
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

// Repo-relative Markdown the build reads, split by the ref that must carry it.
// Images and unpublished documents are rewritten to remote blob URLs, so no
// other file kind crosses into the build tree.
export function contentInputs(releaseVersions) {
  const live = [];
  const seed = [];
  for (const doc of DOCS) {
    for (const [file, ref] of [
      [doc.file, doc.ref],
      [doc.zh, doc.zhRef || doc.ref],
    ]) {
      if (!file) continue;
      (ref === SEED_REF ? seed : live).push(`docs/${file}`);
    }
  }
  for (const version of releaseVersions) live.push(`release-notes/studio/${version}.md`);
  return { live, seed };
}
