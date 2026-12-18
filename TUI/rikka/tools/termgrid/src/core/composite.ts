import type {
  CellStyle, CanvasDoc, Layer, Rect, RowBand, StyleRefResolver,
} from '../types';
import { cellKey, isBlankStyle, mergeStyle, parseKey } from '../types';
import { buildShapeCells } from './shape';
import { buildLineCells } from './line';
import { charColumns, unionRect } from './geometry';
import { layoutText, textLayerBounds } from './text';
import { artTextBounds, layoutArtText } from './artText';

export const fullBand = (canvas: CanvasDoc): RowBand => ({ y: 0, h: canvas.rows });

// 合成结果只对行带负责：带外的行不建、不写，局部重绘靠这一点省掉整幅分配
interface CompositeSink {
  grid: CellStyle[][];
  band: RowBand;
  cols: number;
  resolveRef?: StyleRefResolver;
}

const putCell = (sink: CompositeSink, x: number, y: number, cell: CellStyle) => {
  if (isBlankStyle(cell)) return;
  if (x < 0 || x >= sink.cols) return;
  if (y < sink.band.y || y >= sink.band.y + sink.band.h) return;
  const row = sink.grid[y];
  if (!row) return;
  // 稀疏 grid 里 row[x] 是洞，合并前先补空对象
  row[x] = mergeStyle(row[x] ?? {}, cell, sink.resolveRef);
};

const putCells = (sink: CompositeSink, cells: Record<string, CellStyle>) => {
  // for...in 不建键数组：整幅合成是热路径
  for (const key in cells) {
    const [x, y] = parseKey(key);
    putCell(sink, x, y, cells[key]);
  }
};

// 矩形内逐格查表：成本只看矩形大小，与来源格数无关；ox / oy 是来源坐标的原点
const putRect = (
  sink: CompositeSink,
  rect: Rect,
  cells: Record<string, CellStyle>,
  ox = 0,
  oy = 0,
) => {
  const bottom = Math.min(rect.y + rect.h, sink.band.y + sink.band.h);
  const y0 = Math.max(rect.y, sink.band.y);
  const right = Math.min(rect.x + rect.w, sink.cols);
  const x0 = Math.max(rect.x, 0);
  for (let y = y0; y < bottom; y += 1) {
    const row = sink.grid[y];
    if (!row) continue;
    for (let x = x0; x < right; x += 1) {
      const cell = cells[cellKey(x - ox, y - oy)];
      if (cell && !isBlankStyle(cell)) row[x] = mergeStyle(row[x] ?? {}, cell, sink.resolveRef);
    }
  }
};

const applyLayer = (
  sink: CompositeSink,
  layer: Layer,
  fontSize: number,
  forceVisible = false,
) => {
  if (!layer.visible && !forceVisible) return;
  const { cols, band } = sink;
  switch (layer.type) {
    case 'raster': {
      putRect(sink, { x: 0, y: band.y, w: cols, h: band.h }, layer.cells);
      break;
    }
    case 'text': {
      const rows = Math.min(sink.grid.length, sink.band.y + sink.band.h);
      putCells(sink, layer.art
        ? layoutArtText(layer, cols, rows).cells
        : layoutText(layer, cols, fontSize, rows).cells);
      break;
    }
    case 'shape': {
      putCells(sink, buildShapeCells(layer, cols, fontSize, band));
      break;
    }
    case 'line': {
      putCells(sink, buildLineCells(layer, cols, fontSize, band));
      break;
    }
    case 'group': {
      for (const child of layer.children) applyLayer(sink, child, fontSize);
      break;
    }
  }
};

export interface CompositeOptions {
  band?: RowBand;
  // 需要把合成结果落回文档时传入，按候选预设条目校正整份样式引用
  resolveRef?: StyleRefResolver;
}

export const compositeCanvas = (
  canvas: CanvasDoc,
  fontSize: number,
  options: CompositeOptions = {},
): CellStyle[][] => {
  const band = options.band ?? fullBand(canvas);
  // 只建带内的行，列上留洞：局部重绘不必为整幅分配 cols×rows 个空对象
  const grid: CellStyle[][] = new Array(canvas.rows);
  const bottom = Math.min(band.y + band.h, canvas.rows);
  for (let y = Math.max(0, band.y); y < bottom; y += 1) grid[y] = new Array(canvas.cols);
  const sink: CompositeSink = { grid, band, cols: canvas.cols, resolveRef: options.resolveRef };
  for (const layer of canvas.layers) applyLayer(sink, layer, fontSize);
  return grid;
};

export const layerBounds = (layer: Layer, fontSize: number): Rect => {
  switch (layer.type) {
    case 'shape':
    case 'line':
      return { x: layer.x, y: layer.y, w: layer.w, h: layer.h };
    case 'text':
      return layer.art ? artTextBounds(layer) : textLayerBounds(layer, fontSize);
    case 'group':
      return unionRect(layer.children.map((child) => layerBounds(child, fontSize)))
        ?? { x: 0, y: 0, w: 0, h: 0 };
    case 'raster': {
      let minX = Infinity;
      let minY = Infinity;
      let maxX = -Infinity;
      let maxY = -Infinity;
      for (const key in layer.cells) {
        if (isBlankStyle(layer.cells[key])) continue;
        const [x, y] = parseKey(key);
        minX = Math.min(minX, x);
        minY = Math.min(minY, y);
        maxX = Math.max(maxX, x);
        maxY = Math.max(maxY, y);
      }
      if (!Number.isFinite(minX)) return { x: 0, y: 0, w: 0, h: 0 };
      return { x: minX, y: minY, w: maxX - minX + 1, h: maxY - minY + 1 };
    }
  }
};

// 可交互包围盒：只取未锁定可见成员的并集，锁定子树对指针透明；整块都透明时返回 null
export const layerHitBounds = (layer: Layer, fontSize: number): Rect | null => {
  if (!layer.visible || layer.locked) return null;
  if (layer.type !== 'group') return layerBounds(layer, fontSize);
  return unionRect(
    layer.children
      .map((child) => layerHitBounds(child, fontSize))
      .filter((rect): rect is Rect => rect !== null),
  );
};

export const rasterizeLayer = (
  layer: Layer,
  canvas: CanvasDoc,
  fontSize: number,
  resolveRef?: StyleRefResolver,
): Record<string, CellStyle> => {
  const grid: CellStyle[][] = Array.from({ length: canvas.rows }, () => new Array(canvas.cols));
  // 栅格化按内容烘，不受当前显隐影响；结果图层的 visible 由调用方保留
  applyLayer(
    { grid, band: fullBand(canvas), cols: canvas.cols, resolveRef },
    layer, fontSize, true,
  );
  const cells: Record<string, CellStyle> = {};
  for (let y = 0; y < grid.length; y += 1) {
    const row = grid[y];
    if (!row) continue;
    for (let x = 0; x < row.length; x += 1) {
      const cell = row[x];
      if (cell && !isBlankStyle(cell)) cells[cellKey(x, y)] = cell;
    }
  }
  return cells;
};

// 命中口径：格子里真的画出东西（字符、反显或非默认底色），与未选中栅格的命中一致
const cellPaints = (cell: CellStyle | undefined): boolean => Boolean(
  cell && (cell.ch || cell.inverse === true || (cell.bg !== undefined && cell.bg !== 'default')),
);

// 宽字符右半格：左格是宽字时，右格同样算命中
const paintedAt = (cells: Record<string, CellStyle>, x: number, y: number, fontSize: number): boolean => {
  if (cellPaints(cells[cellKey(x, y)])) return true;
  if (x <= 0) return false;
  const left = cells[cellKey(x - 1, y)];
  return Boolean(left?.ch && charColumns(left.ch, fontSize) > 1);
};

// 命中用的整层 cells：同一文档版本里反复查格不再重排，图层对象换了或版本 / 画布参数变了才重算
interface HitCells {
  rev: number;
  cols: number;
  rows: number;
  fontSize: number;
  cells: Record<string, CellStyle>;
}

const hitCellsCache = new WeakMap<Layer, HitCells>();

const hitCellsOf = (layer: Layer, canvas: CanvasDoc, fontSize: number, rev: number): Record<string, CellStyle> => {
  const cached = hitCellsCache.get(layer);
  if (
    cached
    && cached.rev === rev
    && cached.cols === canvas.cols
    && cached.rows === canvas.rows
    && cached.fontSize === fontSize
  ) return cached.cells;

  let cells: Record<string, CellStyle> = {};
  switch (layer.type) {
    case 'text':
      cells = (layer.art
        ? layoutArtText(layer, canvas.cols, canvas.rows)
        : layoutText(layer, canvas.cols, fontSize, canvas.rows)).cells;
      break;
    case 'shape':
      cells = buildShapeCells(layer, canvas.cols, fontSize);
      break;
    case 'line':
      cells = buildLineCells(layer, canvas.cols, fontSize);
      break;
    default:
      break;
  }
  hitCellsCache.set(layer, { rev, cols: canvas.cols, rows: canvas.rows, fontSize, cells });
  return cells;
};

// 图层在某一格是否画出内容：文本 / 图形 / 线的空白格不算，组递归到可见且未锁定的成员
// 锁定子树只关闭指针命中，不影响渲染；rev 取 store 的文档版本，用来失效整层缓存
export const layerPaintsCell = (
  layer: Layer,
  canvas: CanvasDoc,
  fontSize: number,
  x: number,
  y: number,
  rev: number,
): boolean => {
  if (!layer.visible || layer.locked) return false;
  switch (layer.type) {
    case 'raster':
      return paintedAt(layer.cells, x, y, fontSize);
    case 'group':
      return layer.children.some((child) => layerPaintsCell(child, canvas, fontSize, x, y, rev));
    default:
      return paintedAt(hitCellsOf(layer, canvas, fontSize, rev), x, y, fontSize);
  }
};
