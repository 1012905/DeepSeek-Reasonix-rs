import type { Rect } from '../../types';
import { clamp } from '../../core/geometry';

export type HandleId = 'nw' | 'n' | 'ne' | 'e' | 'se' | 's' | 'sw' | 'w';

export type HandleAxes = 'full' | 'horizontal' | 'vertical';

export const HANDLE_SIZE = 7;

export interface HandlePoint {
  id: HandleId;
  x: number;
  y: number;
}

export interface MoveHandlePoint {
  x: number;
  y: number;
  side: 'above' | 'below';
}

export const MOVE_HANDLE_SIZE = 30;
// 从选区边到箭头尖的竖线约 23px，手柄整体 30px
export const MOVE_HANDLE_GAP = 38;
// 短边小于 24px 时，框内没有好抓的拖动空间
export const MOVE_HANDLE_MIN = 24;

export const handlePixel = (
  handle: HandlePoint,
  cellW: number,
  cellH: number,
  zoom: number,
  width: number,
  height: number,
) => {
  const half = HANDLE_SIZE / 2;
  return {
    x: clamp(handle.x * cellW * zoom, half, width - half),
    y: clamp(handle.y * cellH * zoom, half, height - half),
  };
};

export const handlePoints = (rect: Rect, axes: HandleAxes): HandlePoint[] => {
  const cx = rect.x + rect.w / 2;
  const cy = rect.y + rect.h / 2;
  if (axes === 'horizontal') {
    return [
      { id: 'w', x: rect.x, y: cy },
      { id: 'e', x: rect.x + rect.w, y: cy },
    ];
  }
  if (axes === 'vertical') {
    return [
      { id: 'n', x: cx, y: rect.y },
      { id: 's', x: cx, y: rect.y + rect.h },
    ];
  }
  return [
    { id: 'nw', x: rect.x, y: rect.y },
    { id: 'n', x: cx, y: rect.y },
    { id: 'ne', x: rect.x + rect.w, y: rect.y },
    { id: 'e', x: rect.x + rect.w, y: cy },
    { id: 'se', x: rect.x + rect.w, y: rect.y + rect.h },
    { id: 's', x: cx, y: rect.y + rect.h },
    { id: 'sw', x: rect.x, y: rect.y + rect.h },
    { id: 'w', x: rect.x, y: cy },
  ];
};

export const handleCursor = (id: HandleId): string => {
  switch (id) {
    case 'nw':
    case 'se':
      return 'nwse-resize';
    case 'ne':
    case 'sw':
      return 'nesw-resize';
    case 'n':
    case 's':
      return 'ns-resize';
    case 'w':
    case 'e':
      return 'ew-resize';
  }
};

export const resizeRect = (
  base: Rect,
  handle: HandleId,
  dx: number,
  dy: number,
  minW: number,
  minH: number,
  cols: number,
  rows: number,
): Rect => {
  let x = base.x;
  let y = base.y;
  let w = base.w;
  let h = base.h;

  if (handle.includes('w')) {
    x = base.x + dx;
    w = base.x + base.w - x;
  }
  if (handle.includes('e')) {
    w = base.w + dx;
  }
  if (handle.includes('n')) {
    y = base.y + dy;
    h = base.y + base.h - y;
  }
  if (handle.includes('s')) {
    h = base.h + dy;
  }

  if (x < 0) {
    w += x;
    x = 0;
  }
  if (y < 0) {
    h += y;
    y = 0;
  }
  if (x + w > cols) w = cols - x;
  if (y + h > rows) h = rows - y;

  if (w < minW) {
    if (handle.includes('w')) x = Math.max(0, base.x + base.w - minW);
    w = minW;
  }
  if (h < minH) {
    if (handle.includes('n')) y = Math.max(0, base.y + base.h - minH);
    h = minH;
  }

  if (x + w > cols) w = Math.max(minW, cols - x);
  if (y + h > rows) h = Math.max(minH, rows - y);

  return {
    x: Math.round(x),
    y: Math.round(y),
    w: Math.round(w),
    h: Math.round(h),
  };
};

export const clampMoveDelta = (
  bounds: Rect,
  dx: number,
  dy: number,
  cols: number,
  rows: number,
  originFloor?: { x: number; y: number } | null,
) => {
  const minDx = originFloor ? Math.max(-bounds.x, -originFloor.x) : -bounds.x;
  const minDy = originFloor ? Math.max(-bounds.y, -originFloor.y) : -bounds.y;
  const maxDx = bounds.w >= cols ? 0 : cols - bounds.x - bounds.w;
  const maxDy = bounds.h >= rows ? 0 : rows - bounds.y - bounds.h;
  return {
    dx: maxDx < minDx ? 0 : clamp(dx, minDx, maxDx),
    dy: maxDy < minDy ? 0 : clamp(dy, minDy, maxDy),
  };
};

// 小选区在框外挂一个四向移动手柄：先试下方，放不下翻到上方
export const moveHandlePoint = (
  rect: Rect,
  cellW: number,
  cellH: number,
  zoom: number,
  cssW: number,
  cssH: number,
): MoveHandlePoint | null => {
  const w = rect.w * cellW * zoom;
  const h = rect.h * cellH * zoom;
  if (w <= 0 || h <= 0 || Math.min(w, h) >= MOVE_HANDLE_MIN) return null;
  const half = MOVE_HANDLE_SIZE / 2;
  const x = clamp(
    rect.x * cellW * zoom + w / 2,
    half + 2,
    Math.max(half + 2, cssW - half - 2),
  );
  const below = rect.y * cellH * zoom + h + MOVE_HANDLE_GAP;
  const above = rect.y * cellH * zoom - MOVE_HANDLE_GAP;
  if (below + half <= cssH - 2) return { x, y: below, side: 'below' };
  if (above - half >= 2) return { x, y: above, side: 'above' };
  return null;
};
