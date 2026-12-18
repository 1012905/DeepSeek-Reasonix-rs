import type { Point } from './grid';
import { clamp } from '../../core/geometry';

// 指针落到格内，拖到画布外时预览与落点仍贴边
export const clampLinePoint = (point: Point, cols: number, rows: number): Point => ({
  x: clamp(point.x, 0, cols - 1),
  y: clamp(point.y, 0, rows - 1),
});

// Shift 吸附：取最近的 0° / 45° / 90°，对角按两轴投影取步数，边缘处收在可用空间内
export const snapLineEnd = (start: Point, current: Point, cols: number, rows: number): Point => {
  const target = clampLinePoint(current, cols, rows);
  const dx = target.x - start.x;
  const dy = target.y - start.y;
  if (dx === 0 && dy === 0) return start;
  const dirs: Array<[number, number]> = [
    [1, 0], [1, 1], [0, 1], [-1, 1], [-1, 0], [-1, -1], [0, -1], [1, -1],
  ];
  const octant = ((Math.round(Math.atan2(dy, dx) / (Math.PI / 4)) % 8) + 8) % 8;
  const [sx, sy] = dirs[octant];
  if (sy === 0) return { x: target.x, y: start.y };
  if (sx === 0) return { x: start.x, y: target.y };
  const maxStep = Math.min(
    sx > 0 ? cols - 1 - start.x : start.x,
    sy > 0 ? rows - 1 - start.y : start.y,
  );
  const step = Math.min(Math.max(1, Math.round((Math.abs(dx) + Math.abs(dy)) / 2)), maxStep);
  if (step <= 0) return start;
  return { x: start.x + sx * step, y: start.y + sy * step };
};
