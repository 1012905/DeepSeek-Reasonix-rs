// Shared site constants. Change the repository identity here, not in pages.
export const repo = 'https://github.com/1012905/DeepSeek-Reasonix-rs';
export const upstreamRepo = 'https://github.com/esengine/DeepSeek-Reasonix';
export const upstreamSite = 'https://reasonix.io/';

export const latestVersion = '0.9.0';
export const latestTag = `studio-v${latestVersion}`;
export const latestDate = '2026-12-04';
export const nextVersion = '0.10.0';

export const releasesUrl = `${repo}/releases`;
export const latestReleaseUrl = `${repo}/releases/tag/${latestTag}`;
export const assetUrl = (name: string) =>
  `${repo}/releases/download/${latestTag}/${name}`;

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
  return `${base}${lang === 'zh' ? '/zh' : ''}/${clean}`;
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
