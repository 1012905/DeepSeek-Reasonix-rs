import { CLEAR_CHAR, type Rect } from '../types';
import type { TerminalMetrics } from '../term/metrics';
import { charColumns as termColumns, measureMetrics } from '../term/metrics';

export { MONO_STACK } from '../term/metrics';

export const BASE_FONT_SIZE = 16;

const metricsCache = new Map<number, TerminalMetrics>();

export const metricsFor = (size: number): TerminalMetrics => {
  let metrics = metricsCache.get(size);
  if (!metrics) {
    metrics = measureMetrics(size);
    metricsCache.set(size, metrics);
  }
  return metrics;
};

export const cellWidth = (size: number) => metricsFor(size).cellW;

export const cellHeight = (size: number) => metricsFor(size).cellH;

export const charColumns = (ch: string, size: number) => termColumns(ch, metricsFor(size));

// 零宽字符单独占不住一格：零宽空格 / 连接符与变体选择符
const isInvisible = (ch: string) => {
  const cp = ch.codePointAt(0) ?? 0;
  return (cp >= 0x200b && cp <= 0x200d) || (cp >= 0xfe00 && cp <= 0xfe0f);
};

const segmenter = new Intl.Segmenter(undefined, { granularity: 'grapheme' });

export const graphemes = (text: string): string[] =>
  Array.from(segmenter.segment(text), (part) => part.segment);

const hasVisibleChar = (cluster: string) => Array.from(cluster).some((ch) => !isInvisible(ch));

export const sanitizeChar = (raw: string): string => {
  const trimmed = raw.replace(/[\r\n\t]/g, '');
  if (!trimmed) return CLEAR_CHAR;
  const clusters = graphemes(trimmed);
  // 只取最后一个完整字素簇：粘贴多字符时与逐格输入一致，变体选择符与 ZWJ 不被拆掉
  let index = clusters.length - 1;
  while (index >= 0 && !hasVisibleChar(clusters[index])) index -= 1;
  return index >= 0 ? clusters[index] : CLEAR_CHAR;
};

export const clamp = (v: number, min: number, max: number) => Math.min(max, Math.max(min, v));

export const reverseRect = (r: { x: number; y: number; w: number; h: number }) => ({
  x: r.w < 0 ? r.x + r.w : r.x,
  y: r.h < 0 ? r.y + r.h : r.y,
  w: Math.abs(r.w),
  h: Math.abs(r.h),
});

export const rectsIntersect = (a: Rect, b: Rect) =>
  a.x < b.x + b.w && b.x < a.x + a.w && a.y < b.y + b.h && b.y < a.y + a.h;

export const unionRect = (rects: Rect[]): Rect | null => {
  if (!rects.length) return null;
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const rect of rects) {
    if (rect.w <= 0 || rect.h <= 0) continue;
    minX = Math.min(minX, rect.x);
    minY = Math.min(minY, rect.y);
    maxX = Math.max(maxX, rect.x + rect.w);
    maxY = Math.max(maxY, rect.y + rect.h);
  }
  if (!Number.isFinite(minX)) return null;
  return { x: minX, y: minY, w: maxX - minX, h: maxY - minY };
};

export const rectContains = (rect: Rect, x: number, y: number) =>
  x >= rect.x && y >= rect.y && x < rect.x + rect.w && y < rect.y + rect.h;

// 外框是否把内框整个包住；没有内容的内框（宽或高为 0）不算被包住，免得把空组当成被选区吃掉
export const rectEncloses = (outer: Rect, inner: Rect) =>
  inner.w > 0 && inner.h > 0
  && inner.x >= outer.x && inner.y >= outer.y
  && inner.x + inner.w <= outer.x + outer.w
  && inner.y + inner.h <= outer.y + outer.h;
