import type { Rect } from '../../types';
import type { Point } from './grid';

// 圆 / 三角的 Shift 吸附：按字符格 1:2 取视觉比例，先收缩到起点方向的可用空间，再贴边夹取
export const snapShapeRect = (
  start: Point,
  current: Point,
  cols: number,
  rows: number,
): Rect => {
  const rawW = Math.abs(current.x - start.x) + 1;
  const rawH = Math.abs(current.y - start.y) + 1;
  const signX = current.x < start.x ? -1 : 1;
  const signY = current.y < start.y ? -1 : 1;
  const availW = signX > 0 ? cols - start.x : start.x + 1;
  const availH = signY > 0 ? rows - start.y : start.y + 1;
  const desiredH = Math.round(Math.max(rawW, rawH * 2) / 2);
  const maxH = Math.min(availH, Math.floor(availW / 2));
  const h = Math.max(2, Math.min(desiredH, maxH));
  const w = h * 2;
  const x = signX > 0 ? start.x : start.x - (w - 1);
  const y = signY > 0 ? start.y : start.y - (h - 1);
  return {
    x: Math.min(Math.max(0, x), Math.max(0, cols - w)),
    y: Math.min(Math.max(0, y), Math.max(0, rows - h)),
    w,
    h,
  };
};
