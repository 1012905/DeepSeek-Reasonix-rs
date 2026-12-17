import { clamp, unionRect } from '../../core/geometry';
import { layerBounds } from '../../core/composite';
import { scaleLinePoints } from '../../core/line';
import { artOriginFloor, findLayer, isLocked, topmostSelection } from '../model/tree';
import { clampMoveDelta } from '../model/handles';
import { activeCanvasOf, fontSizeOf, layerMinSize } from './selectors';
import { offsetFromBase, offsetLayer, type Runtime } from './runtime';
import type { EditorSlice } from './types';

type TransformKeys =
  | 'setLayerPosition'
  | 'setLayerSize'
  | 'moveSelectionBy'
  | 'applyLayerMove'
  | 'applyLayerRect';

// 线点缩放后的紧致包围盒：极值点仍是最后一行 / 列，单格轴不会被矩形拉松
const spanOf = (points: { x: number; y: number }[]) => ({
  w: Math.max(1, points.reduce((max, point) => Math.max(max, point.x), 0) + 1),
  h: Math.max(1, points.reduce((max, point) => Math.max(max, point.y), 0) + 1),
});

// 图层几何：位置尺寸输入、拖拽落点与方向键微调
export const createTransformActions = (rt: Runtime): EditorSlice<TransformKeys> => {
  const { get, mark } = rt;
  return {
    setLayerPosition: (id, axis, value) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || isLocked(canvas, id)) return;
      const bounds = layerBounds(layer, fontSizeOf(get().project));
      if (!bounds.w || !bounds.h) return;
      const max = axis === 'x'
        ? canvas.cols - bounds.w
        : canvas.rows - bounds.h;
      const floor = artOriginFloor([layer]);
      const min = floor
        ? Math.max(0, Math.round((axis === 'x' ? bounds.x - floor.x : bounds.y - floor.y)))
        : 0;
      const target = clamp(Math.round(value), min, Math.max(min, max));
      offsetLayer(
        layer,
        axis === 'x' ? target - bounds.x : 0,
        axis === 'y' ? target - bounds.y : 0,
      );
      mark();
    },

    setLayerSize: (id, key, value) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || isLocked(canvas, id) || layer.type === 'raster' || layer.type === 'group') return;
      if (layer.type === 'text' && key === 'h') return;
      if (layer.type === 'line') {
        // 宽高输入以 begin 快照为基准：连续击键不叠加缩放，单格轴也不看输入途中的瞬时包围盒
        const pending = get().pending;
        const base = pending ? findLayer(activeCanvasOf(pending).layers, id) : null;
        const from = base?.type === 'line' ? base : layer;
        if ((key === 'w' && from.w <= 1) || (key === 'h' && from.h <= 1)) return;
        const max = key === 'w' ? canvas.cols - layer.x : canvas.rows - layer.y;
        const min = layerMinSize(from, key);
        const next = clamp(Math.round(value), min, Math.max(min, max));
        const to = key === 'w' ? { ...from, w: next } : { ...from, h: next };
        layer.points = scaleLinePoints(from.points, from, to);
        const span = spanOf(layer.points);
        layer.w = span.w;
        layer.h = span.h;
        mark();
        return;
      }
      const min = layerMinSize(layer, key);
      const max = key === 'w' ? canvas.cols - layer.x : canvas.rows - layer.y;
      const next = clamp(Math.round(value), min, Math.max(min, max));
      const wasAuto = layer.type === 'text' && layer.w <= 0;
      if (layer.type === 'text') {
        layer.w = next;
        if (wasAuto) layer.wrap = true;
      } else if (key === 'w') {
        layer.w = next;
      } else {
        layer.h = next;
      }
      mark();
    },

    moveSelectionBy: (dx, dy) => {
      const canvas = activeCanvasOf(get().project);
      const targets = topmostSelection(canvas, get().selectedIds)
        .filter((location) => !isLocked(canvas, location.layer.id));
      if (!targets.length) return;
      const bounds = unionRect(targets.map((location) => layerBounds(location.layer, fontSizeOf(get().project))));
      if (!bounds) return;
      const delta = clampMoveDelta(
        bounds,
        dx,
        dy,
        canvas.cols,
        canvas.rows,
        artOriginFloor(targets.map((location) => location.layer)),
      );
      if (!delta.dx && !delta.dy) return;
      get().begin();
      for (const location of targets) offsetLayer(location.layer, delta.dx, delta.dy);
      get().commit();
      mark();
    },

    applyLayerMove: (base, dx, dy) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, base.id);
      if (!layer || isLocked(canvas, base.id)) return;
      offsetFromBase(layer, base, dx, dy);
      mark();
    },

    applyLayerRect: (base, rect) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, base.id);
      if (!layer || isLocked(canvas, base.id) || layer.type === 'raster' || layer.type === 'group') return;
      if (layer.type === 'line') {
        if (base.type !== 'line') return;
        layer.points = scaleLinePoints(base.points, base, rect);
        const span = spanOf(layer.points);
        layer.x = rect.x;
        layer.y = rect.y;
        layer.w = span.w;
        layer.h = span.h;
        mark();
        return;
      }
      layer.x = rect.x;
      layer.y = rect.y;
      if (layer.type === 'text') {
        const wasAuto = base.type === 'text' && base.w <= 0;
        layer.w = Math.max(1, rect.w);
        if (wasAuto) layer.wrap = true;
      } else {
        layer.w = Math.max(layer.type === 'shape' ? 2 : 1, rect.w);
        layer.h = Math.max(layer.type === 'shape' ? 2 : 1, rect.h);
      }
      mark();
    },
  };
};
