import type { CellStyle, LineKind, LineLayer, LinePoint, Rect, RowBand } from '../types';
import { cellKey } from '../types';
import { charColumns, clamp } from './geometry';

// 线图层几何：取格、路径并集、包围盒与包围盒缩放
// 只产出格点，字形由图层样式逐格平铺，不复用图形臂位

export const LINE_FALLBACK_CHAR = '█';

export const LINE_KINDS: LineKind[] = ['straight', 'polyline', 'bezier'];

export const LINE_KIND_LABEL: Record<LineKind, string> = {
  straight: '直线',
  polyline: '折线',
  bezier: '曲线',
};

// 界面上的完整名字；图层名仍用短名
export const LINE_TOOL_LABEL: Record<LineKind, string> = {
  straight: '直线',
  polyline: '多段直线',
  bezier: '贝塞尔曲线',
};

// 取格直线：两端都含，Bresenham 保证八连通
export const segmentCells = (a: LinePoint, b: LinePoint): LinePoint[] => {
  const points: LinePoint[] = [];
  let x = a.x;
  let y = a.y;
  const dx = Math.abs(b.x - a.x);
  const dy = Math.abs(b.y - a.y);
  const sx = a.x < b.x ? 1 : -1;
  const sy = a.y < b.y ? 1 : -1;
  let err = dx - dy;
  for (let i = 0; i < 10000; i += 1) {
    points.push({ x, y });
    if (x === b.x && y === b.y) break;
    const e2 = 2 * err;
    if (e2 > -dy) {
      err -= dy;
      x += sx;
    }
    if (e2 < dx) {
      err += dx;
      y += sy;
    }
  }
  return points;
};

const quadraticSamples = (p0: LinePoint, c: LinePoint, p1: LinePoint): LinePoint[] => {
  const span = Math.max(
    Math.abs(c.x - p0.x),
    Math.abs(c.x - p1.x),
    Math.abs(c.y - p0.y),
    Math.abs(c.y - p1.y),
    1,
  );
  const steps = clamp(Math.round(span * 4), 16, 1024);
  const samples: LinePoint[] = [];
  let lastKey = '';
  for (let i = 0; i <= steps; i += 1) {
    const t = i / steps;
    const u = 1 - t;
    const x = Math.round(u * u * p0.x + 2 * u * t * c.x + t * t * p1.x);
    const y = Math.round(u * u * p0.y + 2 * u * t * c.y + t * t * p1.y);
    const key = cellKey(x, y);
    if (key === lastKey) continue;
    lastKey = key;
    samples.push({ x, y });
  }
  return samples;
};

// 路径按格去重：折线逐段取格，贝塞尔先在采样格之间补线，保证曲线不断
export const linePathCells = (kind: LineKind, points: LinePoint[]): LinePoint[] => {
  if (points.length < 2) return [];
  const cells = new Map<string, LinePoint>();
  const add = (point: LinePoint) => cells.set(cellKey(point.x, point.y), point);
  const addSegment = (a: LinePoint, b: LinePoint) => {
    for (const point of segmentCells(a, b)) add(point);
  };

  if (kind === 'bezier') {
    if (points.length < 3) return [];
    const samples = quadraticSamples(points[0], points[1], points[2]);
    for (let i = 0; i < samples.length; i += 1) {
      if (i === 0) add(samples[0]);
      else addSegment(samples[i - 1], samples[i]);
    }
  } else if (kind === 'polyline') {
    for (let i = 1; i < points.length; i += 1) addSegment(points[i - 1], points[i]);
  } else {
    addSegment(points[0], points[points.length - 1]);
  }
  return [...cells.values()];
};

export interface LineGeometry {
  x: number;
  y: number;
  w: number;
  h: number;
  points: LinePoint[];
}

// 点集转图层几何：包围盒取所有点的极值，点改为相对 x/y
export const normalizeLinePoints = (points: LinePoint[]): LineGeometry => {
  if (!points.length) return { x: 0, y: 0, w: 0, h: 0, points: [] };
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const point of points) {
    minX = Math.min(minX, point.x);
    minY = Math.min(minY, point.y);
    maxX = Math.max(maxX, point.x);
    maxY = Math.max(maxY, point.y);
  }
  return {
    x: minX,
    y: minY,
    w: maxX - minX + 1,
    h: maxY - minY + 1,
    points: points.map((point) => ({ x: point.x - minX, y: point.y - minY })),
  };
};

// 包围盒缩放：两端按比例映射到新边，极值点仍贴边；单格轴没有可拉伸空间
export const scaleLinePoints = (points: LinePoint[], from: Rect, to: Rect): LinePoint[] => {
  const scaleAxis = (value: number, fromSize: number, toSize: number) => {
    if (toSize <= 1 || fromSize <= 1) return 0;
    return clamp(Math.round(value * (toSize - 1) / (fromSize - 1)), 0, toSize - 1);
  };
  return points.map((point) => ({
    x: scaleAxis(point.x, from.w, to.w),
    y: scaleAxis(point.y, from.h, to.h),
  }));
};

// 合成用：行带内按行优先落格；宽字符占邻格，后写到的格子跳过
export const buildLineCells = (
  layer: LineLayer,
  cols: number,
  fontSize: number,
  band?: RowBand,
): Record<string, CellStyle> => {
  const cells: Record<string, CellStyle> = {};
  const path = linePathCells(layer.kind, layer.points);
  if (!path.length) return cells;
  const style: CellStyle = { ...layer.style };
  const ch = style.ch || LINE_FALLBACK_CHAR;
  const step = Math.max(1, charColumns(ch, fontSize));
  const covered = new Set<string>();

  path.sort((a, b) => a.y - b.y || a.x - b.x);
  for (const point of path) {
    const x = layer.x + point.x;
    const y = layer.y + point.y;
    if (x < 0 || x >= cols) continue;
    if (band && (y < band.y || y >= band.y + band.h)) continue;
    if (covered.has(cellKey(x, y))) continue;
    // 起点在画布内的宽字符照常落格，右半格溢出交给渲染裁切；整列跳过会让贴右缘的竖线消失
    cells[cellKey(x, y)] = { ...style, ch };
    for (let i = 1; i < step; i += 1) covered.add(cellKey(x + i, y));
  }
  return cells;
};
