// Shared site constants. Change the repository identity here, not in pages.
export const repo = 'https://github.com/1012905/DeepSeek-Reasonix-rs';
export const upstreamRepo = 'https://github.com/esengine/DeepSeek-Reasonix';
// The site source snapshot this fork was adapted from. Reasonix.io is not a
// reachable dependency and is never linked from the published site.
export const upstreamSiteCommit = 'a150cdd5afc900da5c1cccedc10b5a3b3ad3026b';
export const upstreamSiteSnapshot = `${upstreamRepo}/tree/${upstreamSiteCommit}`;
export const siteUrl = 'https://1012905.github.io/DeepSeek-Reasonix-rs/';

// Signed content registry: community skills, themes, MCP servers and plugins.
// It stores content and publishes a signed index; it is not a download mirror
// and does not host this site.
export const registryRepo = 'https://github.com/1012905/reasonix-registry';
export const registryContributing = `${registryRepo}/blob/main/CONTRIBUTING.md`;

// Product identity is independent from the repository name. Keep the display
// name and version format in one place so titles, OG tags, buttons and docs nav
// cannot drift apart.
export const productName = 'Reasonix Studio (Rust)';
export const productNameVersion = (version: string) => `Reasonix Studio ${version} (Rust)`;
export const dataHome = '~/.reasonix-rs';
export const legacyDataHome = '~/.reasonix';
export const windowsInstallDir = '%LOCALAPPDATA%\\Programs\\Reasonix Studio (Rust)';
export const upstreamInstallDir = '%LOCALAPPDATA%\\Programs\\Reasonix Studio';

export const interimVersion = '0.3.0';
export const interimDate = '2026-11-20';
export const interimReleaseUrl = `${repo}/releases/tag/studio-v${interimVersion}`;

export const currentVersion = '0.10.0';
export const currentWithdrawn = false;

// Single source for every primary download CTA. The 0.10.0 release tag does
// not exist yet (its tag page 404s), and /releases/latest redirects to the
// legacy 0.3.0 tag, so neither can be the main button. The filtered Releases
// list returns 200 and will list 0.10.0 once it is published.
export const studioReleasesUrl = `${repo}/releases?q=studio-v`;

export const latestVersion = '0.9.0';
export const latestTag = `studio-v${latestVersion}`;
export const latestDate = '2026-12-04';
export const latestWithdrawn = true;
export const nextVersion = '0.10.0';

export const releasesUrl = `${repo}/releases`;

export const starHistory =
  'https://www.star-history.com/?repos=esengine%2FDeepSeek-Reasonix,1012905%2FDeepSeek-Reasonix-rs&type=date&legend=top-left';

export const vscodeMarketplace =
  'https://marketplace.visualstudio.com/items?itemName=SivanLiu.reasonix-agent';
export const openVsx =
  'https://open-vsx.org/extension/SivanLiu/reasonix-agent';

export type Lang = 'en' | 'zh';

/** Absolute, base-aware site URL for a logical path such as `docs/guide/`. */
export function href(lang: Lang, path = ''): string {
  const base = import.meta.env.BASE_URL.replace(/\/$/, '');
  const clean = path.replace(/^\//, '');
  return `${base}${lang === 'en' ? '/en' : ''}/${clean}`;
}

/** File in public/, base-aware. */
export function asset(path: string): string {
  const base = import.meta.env.BASE_URL.replace(/\/$/, '');
  return `${base}/${path.replace(/^\//, '')}`;
}

/** The same page in the other language, for the header switch. */
export function alternate(lang: Lang, path = ''): string {
  return href(lang === 'zh' ? 'en' : 'zh', path);
}

/** Old path of a page before Chinese moved to the root. */
export function legacyPath(lang: Lang, path = ''): string {
  const base = import.meta.env.BASE_URL.replace(/\/$/, '');
  const clean = path.replace(/^\//, '');
  return `${base}/zh/${clean}`;
}
