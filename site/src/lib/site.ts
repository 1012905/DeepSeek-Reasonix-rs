// Shared site constants. Change the repository identity here, not in pages.
export const repo = 'https://github.com/1012905/DeepSeek-Reasonix-rs';
export const siteUrl = 'https://reasonix.qd.je/';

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
export const windowsInstallDir = '%LOCALAPPDATA%\\Reasonix Studio (Rust)';

import releaseLine from '../data/release-line.json';

// One pinned release table for both the rendered pages and the build-time
// content pipeline; `scripts/build-content.mjs` reads the same file.
export const interimVersion = releaseLine.legacy;
export const interimDate = releaseLine.list.find((r) => r.version === interimVersion)!.date;
export const interimReleaseUrl = `${repo}/releases/tag/studio-v${interimVersion}`;

// The Rust line publishes `1.0.0-alpha.N`; there is no `studio-v1.0.0` tag or
// release, so no page may offer a plain 1.0.0 download.
export const currentVersion = releaseLine.current;
export const currentTag = `studio-v${currentVersion}`;
export const currentDate = releaseLine.list.find((r) => r.version === currentVersion)!.date;
export const currentIsPreRelease = currentVersion.includes('-');
export const currentWithdrawn = false;
export const currentReleaseUrl = `${repo}/releases/tag/${currentTag}`;

// Single source for the Releases-list link. `/releases/latest` is not usable
// because GitHub's "Latest" badge sits on the newest non-prerelease entry, and
// the newest one (0.9.0) is withdrawn with its binaries delisted.
export const studioReleasesUrl = `${repo}/releases?q=Reasonix+Studio`;

export const latestVersion = releaseLine.withdrawn;
export const latestTag = `studio-v${latestVersion}`;
export const latestDate = releaseLine.list.find((r) => r.version === latestVersion)!.date;
export const latestWithdrawn = true;
export const nextVersion = releaseLine.stableTarget;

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
