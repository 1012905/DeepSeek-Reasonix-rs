import type { CanvasDoc, Layer, ProjectDoc, Rect } from '../../types';
import { layerBounds, layerHitBounds, layerPaintsCell } from '../../core/composite';
import { rectContains, rectsIntersect } from '../../core/geometry';
import { findLayer, isLocked, isVisible } from '../model/tree';
import type { TerminalMetrics } from '../../term/metrics';
import type { HandleId, HandlePoint, MoveHandlePoint } from '../model/handles';
import { handleCursor, handlePixel, HANDLE_SIZE, MOVE_HANDLE_SIZE } from '../model/handles';
import type { Point } from '../model/grid';

// 指针落点到单元格的换算与命中判定

export const cellAt = (
  overlay: HTMLCanvasElement | null,
  clientX: number,
  clientY: number,
  cellW: number,
  cellH: number,
  zoom: number,
): Point => {
  const rect = overlay?.getBoundingClientRect();
  if (!rect) return { x: 0, y: 0 };
  return {
    x: Math.floor((clientX - rect.left) / (cellW * zoom)),
    y: Math.floor((clientY - rect.top) / (cellH * zoom)),
  };
};

export const insideCanvas = (p: Point, cols: number, rows: number): boolean =>
  p.x >= 0 && p.y >= 0 && p.x < cols && p.y < rows;

// rev 取 store 的文档版本，整层命中缓存靠它失效；不随版本变的调用（测试、一次性快照）可省
export const topLayerAt = (
  canvas: CanvasDoc,
  fontSize: number,
  p: Point,
  context: Layer[] = canvas.layers,
  insideGroup = false,
  rev = 0,
): Layer | null => {
  for (let i = context.length - 1; i >= 0; i -= 1) {
    const layer = context[i];
    if (!isVisible(canvas, layer.id) || isLocked(canvas, layer.id)) continue;
    if (layer.type === 'raster') {
      if (layerPaintsCell(layer, canvas, fontSize, p.x, p.y, rev)) return layer;
      continue;
    }
    const bounds = layerBounds(layer, fontSize);
    if (bounds.w <= 0 || bounds.h <= 0) continue;
    // 组与组内成员只认真正画出的格；根层文本 / 图形 / 线仍按包围盒
    const contentHit = layer.type === 'group' || insideGroup;
    if (!contentHit) {
      if (rectContains(bounds, p.x, p.y)) return layer;
      continue;
    }
    // 宽字符右半格落在包围盒外一格时，按左格继续判内容
    const inBounds = rectContains(bounds, p.x, p.y);
    const leftEdge = p.x > 0 && rectContains(bounds, p.x - 1, p.y);
    if (!inBounds && !leftEdge) continue;
    if (layerPaintsCell(layer, canvas, fontSize, p.x, p.y, rev)) return layer;
  }
  return null;
};

// 选中对象的外扩命中：按屏幕像素外扩，换算到格后不随缩放变化
export const SELECT_SLOP = 8;

// 已选中的图层按可交互包围盒判定：锁定子树不算抓点，框内空白格同样可拖动
// 框外再放宽 SELECT_SLOP 像素；pos 用连续格坐标（不取整），pad 是每轴按当前缩放换算出的格数
export const selectedUnder = (
  project: ProjectDoc,
  ids: string[],
  pos: Point,
  pad: Point = { x: 0, y: 0 },
): Layer | null => {
  const canvas = project.canvases.find((c) => c.id === project.activeCanvasId) ?? project.canvases[0];
  for (let i = ids.length - 1; i >= 0; i -= 1) {
    const layer = findLayer(canvas.layers, ids[i]);
    if (!layer || isLocked(canvas, layer.id)) continue;
    const rect = layerHitBounds(layer, canvas.fontSize);
    if (
      rect && rect.w > 0 && rect.h > 0
      && pos.x >= rect.x - pad.x && pos.x < rect.x + rect.w + pad.x
      && pos.y >= rect.y - pad.y && pos.y < rect.y + rect.h + pad.y
    ) return layer;
  }
  return null;
};

export const handleAt = (
  handles: HandlePoint[] | null,
  box: DOMRect | null,
  clientX: number,
  clientY: number,
  metrics: TerminalMetrics,
  zoom: number,
): HandleId | null => {
  if (!handles || !box) return null;
  const px = clientX - box.left;
  const py = clientY - box.top;
  let best: { id: HandleId; dist: number } | null = null;
  for (const handle of handles) {
    const point = handlePixel(handle, metrics.cellW, metrics.cellH, zoom, box.width, box.height);
    if (Math.abs(px - point.x) > HANDLE_SIZE || Math.abs(py - point.y) > HANDLE_SIZE) continue;
    const dist = (px - point.x) ** 2 + (py - point.y) ** 2;
    if (!best || dist < best.dist) best = { id: handle.id, dist };
  }
  return best?.id ?? null;
};

// 悬挂移动手柄按箭头外缘再放宽几像素命中，按下即整块移动
export const moveHandleAt = (
  handle: MoveHandlePoint | null,
  box: DOMRect | null,
  clientX: number,
  clientY: number,
): boolean => {
  if (!handle || !box) return false;
  const reach = MOVE_HANDLE_SIZE / 2 + 4;
  return Math.abs(clientX - box.left - handle.x) <= reach
    && Math.abs(clientY - box.top - handle.y) <= reach;
};

export const countIntersect = (
  canvas: CanvasDoc,
  fontSize: number,
  rect: Rect,
  context: Layer[] = canvas.layers,
): number =>
  context.filter((layer) => {
    if (!isVisible(canvas, layer.id) || isLocked(canvas, layer.id)) return false;
    const bounds = layerHitBounds(layer, fontSize);
    return Boolean(bounds && bounds.w > 0 && bounds.h > 0 && rectsIntersect(bounds, rect));
  }).length;

export const stageCursor = (
  tool: string,
  inner: boolean,
  handle: HandleId | null,
  overMoveHandle: boolean,
  overSelected: boolean,
  overRegion: boolean,
): string => {
  if (tool === 'select') {
    if (handle) return handleCursor(handle);
    if (overMoveHandle) return 'move';
    if (inner && overSelected) return 'move';
    return 'default';
  }
  if (tool === 'region') {
    if (inner && overRegion) return 'move';
    return 'crosshair';
  }
  if (tool === 'text') return 'text';
  return 'crosshair';
};
