import { applyStyle, attrsOf, isBlankStyle } from '../../../types';
import { aggregateRasterStyle } from '../../model/regionStyle';
import { findLayer, isLocked } from '../../model/tree';
import { activeCanvasOf } from '../selectors';
import type { Runtime } from '../runtime';
import type { EditorSlice } from '../types';
import type { LayerStyleKeys } from './keys';

// 图层字段与样式补丁：文本 / 线 / 图形逐属性改，栅格按聚合样式改
export const createLayerStyle = (rt: Runtime): EditorSlice<LayerStyleKeys> => {
  const { get, mark, scheduleCommit } = rt;

  return {
    patchStyle: (id, target, patch) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || isLocked(canvas, id)) return;
      if (!get().pending) get().begin();
      if (target === 'style') {
        if (layer.type === 'text' || layer.type === 'line') {
          layer.style = applyStyle(layer.style, patch);
        }
      } else if (layer.type === 'shape') {
        if (target === 'frame' && layer.frame) layer.frame = applyStyle(layer.frame, patch);
        if (target === 'fill' && layer.fill) layer.fill = applyStyle(layer.fill, patch);
      }
      // 边框 / 填充在浮层里逐次编辑，等用户关掉浮层再收录，避免每选一个颜色就多一条预设
      if (target === 'style') {
        get().recordStyleSoon(`layer:${id}:style`, () => {
          const current = findLayer(activeCanvasOf(get().project).layers, id);
          return current?.type === 'text' || current?.type === 'line' ? attrsOf(current.style) : null;
        });
      }
      mark();
      scheduleCommit();
    },

    patchRasterStyle: (id, patch) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || layer.type !== 'raster' || isLocked(canvas, id)) return;
      if (!get().pending) get().begin();
      for (const key of Object.keys(layer.cells)) {
        const cell = layer.cells[key];
        if (!cell || isBlankStyle(cell)) {
          delete layer.cells[key];
          continue;
        }
        const next = applyStyle(cell, patch);
        if (!isBlankStyle(next)) layer.cells[key] = next;
        else delete layer.cells[key];
      }
      get().recordStyleSoon(`layer:${id}:raster`, () => {
        const current = findLayer(activeCanvasOf(get().project).layers, id);
        if (!current || current.type !== 'raster') return null;
        const aggregate = aggregateRasterStyle(current);
        if ([...aggregate.mixed].some((field) => field !== 'ch')) return null;
        return attrsOf(aggregate.value);
      });
      mark();
      scheduleCommit();
    },

    patchLayer: (id, patch) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || isLocked(canvas, id)) return;
      get().begin();
      Object.assign(layer, patch);
      get().commit();
      mark();
    },

    patchLayerLive: (id, patch) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || isLocked(canvas, id)) return;
      Object.assign(layer, patch);
      mark();
    },
  };
};
