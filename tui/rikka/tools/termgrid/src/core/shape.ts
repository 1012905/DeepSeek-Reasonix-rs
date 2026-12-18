import type { CellStyle, RowBand, ShapeKind, ShapeLayer, StrokeVariant } from '../types';
import { cellKey } from '../types';
import { charColumns } from './geometry';
import { strokeGlyph } from './stroke';

export const SHAPE_KIND_LABEL: Record<ShapeKind, string> = {
  rect: '矩形',
  ellipse: '圆',
  triangle: '三角形',
};

export type ShapeMask = (i: number, j: number) => boolean;

const triangleSpan = (w: number, h: number, j: number): [number, number] => {
  if (w <= 0 || h <= 0 || j < 0 || j >= h) return [0, -1];
  const apexW = w > 1 && w % 2 === 0 ? 2 : 1;
  const apexLeft = Math.floor((w - apexW) / 2);
  const apexRight = apexLeft + apexW - 1;
  if (h === 1 || j === h - 1) return [0, w - 1];
  const t = j / (h - 1);
  const left = Math.min(apexLeft, Math.round(apexLeft * (1 - t)));
  const right = Math.max(apexRight, Math.round(apexRight + (w - 1 - apexRight) * t));
  return [left, right];
};

// 三角按行线性收分：偶数宽顶点占两格，奇数宽占一格
export const triangleSpans = (w: number, h: number): Array<[number, number]> =>
  Array.from({ length: Math.max(0, h) }, (_, j) => triangleSpan(w, h, j));

export const shapeMask = (kind: ShapeKind, w: number, h: number): ShapeMask => {
  if (kind === 'ellipse') {
    const rx = w / 2;
    const ry = h / 2;
    return (i, j) => {
      if (i < 0 || j < 0 || i >= w || j >= h) return false;
      const nx = (i + 0.5 - rx) / rx;
      const ny = (j + 0.5 - ry) / ry;
      return nx * nx + ny * ny <= 1;
    };
  }
  if (kind === 'triangle') {
    return (i, j) => {
      if (i < 0 || j < 0 || i >= w || j >= h) return false;
      const [left, right] = triangleSpan(w, h, j);
      return i >= left && i <= right;
    };
  }
  return (i, j) => i >= 0 && j >= 0 && i < w && j < h;
};

const N = 1;
const E = 2;
const S = 4;
const W = 8;

const DIAGONALS: Array<[number, number]> = [[1, -1], [-1, -1], [1, 1], [-1, 1]];
const CROSS: Array<[number, number]> = [[0, -1], [1, 0], [0, 1], [-1, 0]];

const diagonalGlyph = (
  mask: ShapeMask,
  i: number,
  j: number,
  variant: StrokeVariant,
): string => {
  const ne = mask(i + 1, j - 1);
  const nw = mask(i - 1, j - 1);
  const se = mask(i + 1, j + 1);
  const sw = mask(i - 1, j + 1);
  const slash = (ne || sw) && !(nw || se);
  const back = (nw || se) && !(ne || sw);
  if (variant === 'ascii') return slash ? '/' : back ? '\\' : 'X';
  return slash ? '╱' : back ? '╲' : '╳';
};

const armsOf = (border: (i: number, j: number) => boolean, i: number, j: number): number => {
  let arms = 0;
  if (border(i, j - 1)) arms |= N;
  if (border(i + 1, j)) arms |= E;
  if (border(i, j + 1)) arms |= S;
  if (border(i - 1, j)) arms |= W;
  return arms;
};

// 矩形按边定向连臂：薄矩形里对边也是边框，不能当相邻格接出 ┬ / ┴ / ├ / ┤
const rectArms = (w: number, h: number, i: number, j: number): number => {
  let arms = 0;
  if (j === 0 || j === h - 1) {
    if (i > 0) arms |= W;
    if (i < w - 1) arms |= E;
  }
  if (i === 0 || i === w - 1) {
    if (j > 0) arms |= N;
    if (j < h - 1) arms |= S;
  }
  return arms;
};

const hasOutside8 = (mask: ShapeMask, i: number, j: number): boolean =>
  DIAGONALS.some(([dx, dy]) => !mask(i + dx, j + dy))
  || CROSS.some(([dx, dy]) => !mask(i + dx, j + dy));

interface Sink {
  cols: number;
  x: number;
  y: number;
  band: RowBand | null;
  cells: Record<string, CellStyle>;
}

const put = (sink: Sink, i: number, j: number, cell: CellStyle) => {
  const x = sink.x + i;
  const y = sink.y + j;
  if (x < 0 || x >= sink.cols) return;
  if (sink.band && (y < sink.band.y || y >= sink.band.y + sink.band.h)) return;
  sink.cells[cellKey(x, y)] = cell;
};

const fillRun = (
  sink: Sink,
  style: CellStyle,
  j: number,
  start: number,
  end: number,
  fontSize: number,
) => {
  if (end < start) return;
  // 宽字符按实测列宽步进，放不下的末列留空
  const step = charColumns(style.ch ?? ' ', fontSize);
  const from = Math.max(start, -sink.x);
  const to = Math.min(end, sink.cols - sink.x - 1);
  if (to < from) return;
  const first = start + Math.ceil((from - start) / step) * step;
  for (let i = first; i + step <= to + 1; i += step) put(sink, i, j, style);
};

const ranges = (count: number, from: number, to: number): [number, number] => {
  const start = Math.max(0, from);
  const end = Math.min(count, to);
  return [start, Math.max(start, end)];
};

const visibleColumns = (sink: Sink, width: number): [number, number] => [
  Math.max(0, -sink.x),
  Math.min(width, sink.cols - sink.x),
];

const buildRect = (layer: ShapeLayer, sink: Sink, j0: number, j1: number, fontSize: number) => {
  const { w, h, variant, frame, fill } = layer;
  const [i0, i1] = visibleColumns(sink, w);

  if (frame) {
    if (w === 1 && h === 1) {
      put(sink, 0, 0, { ...frame, ch: strokeGlyph(variant, 15) });
    } else if (w === 1) {
      for (let j = j0; j < j1; j += 1) put(sink, 0, j, { ...frame, ch: strokeGlyph(variant, 5) });
    } else if (h === 1) {
      for (let j = j0; j < j1; j += 1) {
        for (let i = i0; i < i1; i += 1) {
          const ch = i === 0 ? strokeGlyph(variant, 6) : i === w - 1 ? strokeGlyph(variant, 12) : strokeGlyph(variant, 10);
          put(sink, i, j, { ...frame, ch });
        }
      }
    } else {
      for (let j = j0; j < j1; j += 1) {
        for (let i = i0; i < i1; i += 1) {
          if (i > 0 && i < w - 1 && j > 0 && j < h - 1) continue;
          put(sink, i, j, { ...frame, ch: strokeGlyph(variant, rectArms(w, h, i, j)) });
        }
      }
    }
  }

  if (!fill) return;
  if (!frame) {
    for (let j = j0; j < j1; j += 1) fillRun(sink, fill, j, 0, w - 1, fontSize);
    return;
  }
  if (w <= 2 || h <= 2) return;
  for (let j = Math.max(j0, 1); j < Math.min(j1, h - 1); j += 1) {
    fillRun(sink, fill, j, 1, w - 2, fontSize);
  }
};

const buildEllipse = (layer: ShapeLayer, sink: Sink, j0: number, j1: number, fontSize: number) => {
  const { w, h, variant, frame, fill } = layer;
  const [i0, i1] = visibleColumns(sink, w);
  const mask = shapeMask('ellipse', w, h);
  const border = (i: number, j: number) => mask(i, j) && hasOutside8(mask, i, j);

  if (frame) {
    for (let j = j0; j < j1; j += 1) {
      for (let i = i0; i < i1; i += 1) {
        if (!border(i, j)) continue;
        let arms = armsOf(border, i, j);
        // 2 行 / 2 列时整圈都是边框，断开穿过内部的臂，退化为横向 / 竖向胶囊
        if (h === 2 && j === 0 && (arms & (E | W)) === (E | W)) arms &= ~S;
        if (h === 2 && j === h - 1 && (arms & (E | W)) === (E | W)) arms &= ~N;
        if (w === 2 && i === 0 && (arms & (N | S)) === (N | S)) arms &= ~E;
        if (w === 2 && i === w - 1 && (arms & (N | S)) === (N | S)) arms &= ~W;
        const ch = arms === 0 ? diagonalGlyph(mask, i, j, variant) : strokeGlyph(variant, arms);
        put(sink, i, j, { ...frame, ch });
      }
    }
  }

  if (!fill) return;
  for (let j = j0; j < j1; j += 1) {
    const canFill = (i: number) => i >= 0 && i < w && mask(i, j) && (!frame || !border(i, j));
    let runStart = -1;
    if (i0 < i1 && canFill(i0)) {
      if (i0 === 0 || !canFill(i0 - 1)) runStart = i0;
      else {
        let low = 0;
        let high = i0 - 1;
        while (low < high) {
          const mid = Math.floor((low + high) / 2);
          if (canFill(mid)) high = mid;
          else low = mid + 1;
        }
        runStart = low;
      }
    }
    for (let i = i0; i <= i1; i += 1) {
      const fillable = i < i1 && canFill(i);
      if (fillable && runStart < 0) runStart = i;
      if (!fillable && runStart >= 0) {
        fillRun(sink, fill, j, runStart, i - 1, fontSize);
        runStart = -1;
      }
    }
  }
};

const buildTriangle = (layer: ShapeLayer, sink: Sink, j0: number, j1: number, fontSize: number) => {
  const { w, h, variant, frame, fill } = layer;
  const ascii = variant === 'ascii';
  const [i0, i1] = visibleColumns(sink, w);

  if (frame) {
    for (let j = j0; j < j1; j += 1) {
      const [left, right] = triangleSpan(w, h, j);
      if (j === h - 1) {
        for (let i = Math.max(left, i0); i <= Math.min(right, i1 - 1); i += 1) {
          const ch = i === left ? (ascii ? '+' : '└') : i === right ? (ascii ? '+' : '┘') : (ascii ? '_' : '─');
          put(sink, i, j, { ...frame, ch });
        }
        continue;
      }
      if (left === right) {
        const ch = j === 0 ? (ascii ? '*' : '╳') : ascii ? '|' : '│';
        put(sink, left, j, { ...frame, ch });
        continue;
      }
      put(sink, left, j, { ...frame, ch: ascii ? '/' : '╱' });
      put(sink, right, j, { ...frame, ch: ascii ? '\\' : '╲' });
    }
  }

  if (!fill) return;
  for (let j = j0; j < j1; j += 1) {
    const [left, right] = triangleSpan(w, h, j);
    if (frame && j === h - 1) continue;
    const from = frame ? left + 1 : left;
    const to = frame ? right - 1 : right;
    if (to >= from) fillRun(sink, fill, j, from, to, fontSize);
  }
};

export const buildShapeCells = (
  layer: ShapeLayer,
  cols: number,
  fontSize: number,
  band?: RowBand,
): Record<string, CellStyle> => {
  const sink: Sink = {
    cols,
    x: layer.x,
    y: layer.y,
    band: band ?? null,
    cells: {},
  };
  const [j0, j1] = ranges(layer.h, band ? band.y - layer.y : 0, band ? band.y + band.h - layer.y : layer.h);
  if (j1 <= j0) return sink.cells;
  if (layer.kind === 'rect') buildRect(layer, sink, j0, j1, fontSize);
  else if (layer.kind === 'ellipse') buildEllipse(layer, sink, j0, j1, fontSize);
  else buildTriangle(layer, sink, j0, j1, fontSize);
  return sink.cells;
};
