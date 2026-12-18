import type { EraserMode, LinePoint, Rect } from '../../types';
import { clamp } from '../../core/geometry';

export type Point = LinePoint;

// 单元格坐标的纯几何工具，舞台与指针状态机共用

export const normalizeRect = (a: Point, b: Point, cols: number, rows: number): Rect => {
  const x0 = Math.max(0, Math.min(a.x, b.x));
  const y0 = Math.max(0, Math.min(a.y, b.y));
  const x1 = Math.min(cols - 1, Math.max(a.x, b.x));
  const y1 = Math.min(rows - 1, Math.max(a.y, b.y));
  return { x: x0, y: y0, w: Math.max(1, x1 - x0 + 1), h: Math.max(1, y1 - y0 + 1) };
};

export const clampZoom = (value: number) => clamp(value, 0.25, 4);

// 指针连续格位落到目标格的比例：拖出该格后按 0 / 1 收边，路过的格子才停在满档
export const fracInCell = (cx: number, cy: number, cell: Point) => ({
  fx: clamp(cx - cell.x, 0, 1),
  fy: clamp(cy - cell.y, 0, 1),
});

export const altEraser = (alt: boolean, mode: EraserMode): EraserMode =>
  alt ? (mode === 'clear' ? 'delete' : 'clear') : mode;
