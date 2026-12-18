import type { Rect } from '../../types';

// 自定义画笔只有整格方笔 1~5；更细的形状交给填充笔
export const BRUSH_SIZES = [1, 2, 3, 4, 5] as const;

export type BrushSize = typeof BRUSH_SIZES[number];

export const BRUSH_SIZE_DEFAULT: BrushSize = 1;

export const snapBrushSize = (value: unknown): BrushSize => {
  if (typeof value !== 'number' || !Number.isFinite(value)) return BRUSH_SIZE_DEFAULT;
  let best: BrushSize = BRUSH_SIZES[0];
  for (const size of BRUSH_SIZES) {
    if (Math.abs(size - value) < Math.abs(best - value)) best = size;
  }
  return best;
};

export const brushSizeIndex = (sizes: readonly BrushSize[], size: BrushSize): number =>
  sizes.indexOf(size);

export const brushSizeLabel = (size: BrushSize): string => String(size);

// 笔头落格矩形：整数按边长 N，偶数档把落点放在左上角
export const brushRect = (size: BrushSize, x: number, y: number): Rect => {
  const n = Math.max(1, Math.floor(size));
  const offset = Math.floor((n - 1) / 2);
  return { x: x - offset, y: y - offset, w: n, h: n };
};

// 方笔落格范围裁到画布内：落笔与悬停预览共用，越界部分直接收掉
export const brushRectInCanvas = (
  size: BrushSize,
  x: number,
  y: number,
  cols: number,
  rows: number,
): Rect => {
  const rect = brushRect(size, x, y);
  const left = Math.max(0, rect.x);
  const top = Math.max(0, rect.y);
  const right = Math.min(cols, rect.x + rect.w);
  const bottom = Math.min(rows, rect.y + rect.h);
  return { x: left, y: top, w: Math.max(0, right - left), h: Math.max(0, bottom - top) };
};
