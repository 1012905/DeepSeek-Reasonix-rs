import { readFileSync } from 'node:fs';
import path from 'node:path';

export type Heading = { level: number; text: string; id: string };

export type DocSide = {
  html: string;
  headings: Heading[];
  source: string;
  // The ref that carries this side's Markdown; a retired source is not on main.
  ref: string;
  translated: boolean;
};

export type DocEntry = {
  slug: string;
  titleEn: string;
  titleZh: string;
  descEn: string;
  descZh: string;
  noteEn: string | null;
  noteZh: string | null;
  en: DocSide;
  zh: DocSide;
};

export type ReleaseEntry = {
  version: string;
  date: string;
  tag: string;
  current: boolean;
  prerelease: boolean;
  source: string;
  withdrawn: boolean;
  legacy?: boolean;
  releaseUrl: string;
  summaryZh: string;
  summaryEn: string | null;
  zh: { html: string; headings: Heading[] };
  en: { html: string; headings: Heading[] } | null;
};

function read<T>(name: string): T {
  const file = path.join(process.cwd(), '.generated', name);
  return JSON.parse(readFileSync(file, 'utf8')) as T;
}

export const loadDocs = () => read<DocEntry[]>('docs.json');
export const loadReleases = () => read<ReleaseEntry[]>('releases.json');
