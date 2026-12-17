import type { CellStyle, Layer, RasterLayer, Rect } from '../../types';
import { cellKey, isBlankStyle } from '../../types';
import { clamp } from '../../core/geometry';
import { layerBounds } from '../../core/composite';
import {
  artOriginFloor, commonPath, contextOf, findLayer, findLocationInCanvas, isLocked, paintIndex, prunePath,
  topmostSelection,
} from '../model/tree';
import { activeCanvasOf, activeLayerOf, fontSizeOf } from './selectors';
import { validateClipboardPresets } from './presetSync';
import { clipboard, clone, copyWithNewId, offsetLayer, type Runtime } from './runtime';
import type { EditorSlice } from './types';

// 选区内容按相对格保存，空位不占条目；粘贴时整块覆盖目标
const regionCellsOf = (layer: RasterLayer, region: Rect): Record<string, CellStyle> => {
  const cells: Record<string, CellStyle> = {};
  for (let y = 0; y < region.h; y += 1) {
    for (let x = 0; x < region.w; x += 1) {
      const cell = layer.cells[cellKey(region.x + x, region.y + y)];
      if (cell && !isBlankStyle(cell)) cells[cellKey(x, y)] = clone(cell);
    }
  }
  return cells;
};

const hasCells = (cells: Record<string, CellStyle>) => Object.keys(cells).length > 0;

type SelectionKeys =
  | 'selectLayer'
  | 'setSelection'
  | 'toggleSelection'
  | 'selectAll'
  | 'clearSelection'
  | 'enterGroup'
  | 'exitGroup'
  | 'exitAllGroups'
  | 'setRegion'
  | 'copySelection'
  | 'cutSelection'
  | 'pasteClipboard';

// 选择集、组上下文、区域选区与剪贴板：只驱动选择状态，不改文档结构
export const createSelectionActions = (rt: Runtime): EditorSlice<SelectionKeys> => {
  const { set, get, mark, setStatus } = rt;

  const selectionOf = (canvas: ReturnType<typeof activeCanvasOf>, ids: string[], activeId?: string) => {
    const locations = topmostSelection(canvas, ids);
    const kept = locations.map((location) => location.layer.id);
    const path = commonPath(locations.map((location) => location.path));
    const active = activeId && kept.includes(activeId) ? activeId : kept[kept.length - 1] ?? null;
    return { ids: kept, active, path };
  };

  const selectedInPaintOrder = () => {
    const canvas = activeCanvasOf(get().project);
    const order = paintIndex(canvas.layers);
    return topmostSelection(canvas, get().selectedIds)
      .sort((a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0));
  };

  return {
    selectLayer: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      set({
        selectedIds: [id],
        activeLayerId: id,
        groupPath: location.path,
        region: null,
        hoverLayerId: id,
      });
    },

    setSelection: (ids, activeId) => {
      const canvas = activeCanvasOf(get().project);
      const selection = selectionOf(canvas, ids, activeId);
      set({
        selectedIds: selection.ids,
        activeLayerId: selection.active,
        groupPath: selection.ids.length ? selection.path : prunePath(canvas, get().groupPath),
        region: null,
      });
    },

    toggleSelection: (id) => {
      const canvas = activeCanvasOf(get().project);
      if (!findLayer(canvas.layers, id)) return;
      const selected = get().selectedIds;
      const next = selected.includes(id)
        ? selected.filter((item) => item !== id)
        : [...selected, id];
      const selection = selectionOf(canvas, next);
      set({
        selectedIds: selection.ids,
        activeLayerId: selection.active,
        groupPath: selection.ids.length ? selection.path : prunePath(canvas, get().groupPath),
        region: null,
      });
    },

    selectAll: () => {
      const canvas = activeCanvasOf(get().project);
      const scope = contextOf(canvas, get().groupPath);
      const ids = scope.layers.map((layer) => layer.id);
      set({
        selectedIds: ids,
        activeLayerId: ids[ids.length - 1] ?? null,
        groupPath: scope.path,
        region: null,
      });
    },

    clearSelection: () => set({
      selectedIds: [],
      activeLayerId: null,
      region: null,
      hoverLayerId: null,
    }),

    enterGroup: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location || location.layer.type !== 'group') return;
      if (isLocked(canvas, id)) {
        setStatus('锁定的组不能进入');
        return;
      }
      const children = location.layer.children.map((layer) => layer.id);
      const path = [...location.path, id];
      set({
        groupPath: path,
        selectedIds: children,
        activeLayerId: children[children.length - 1] ?? null,
        region: null,
        editingTextId: null,
        hoverLayerId: null,
        expandedGroupIds: Array.from(new Set([...get().expandedGroupIds, ...path])),
      });
    },

    exitGroup: () => {
      const path = get().groupPath;
      if (!path.length) return;
      const canvas = activeCanvasOf(get().project);
      const parentPath = path.slice(0, -1);
      const groupId = path[path.length - 1];
      const group = findLayer(canvas.layers, groupId);
      set({
        groupPath: prunePath(canvas, parentPath),
        selectedIds: group ? [group.id] : [],
        activeLayerId: group?.id ?? null,
        region: null,
        editingTextId: null,
        hoverLayerId: null,
      });
    },

    exitAllGroups: () => set({
      groupPath: [],
      selectedIds: [],
      activeLayerId: null,
      region: null,
      editingTextId: null,
      hoverLayerId: null,
    }),

    setRegion: (region) => set({
      region,
      selectedIds: region ? [] : get().selectedIds,
      editingTextId: null,
      hoverLayerId: null,
    }),

    copySelection: () => {
      const region = get().region;
      if (region) {
        const layer = activeLayerOf(get().project, get().activeLayerId);
        if (!layer || layer.type !== 'raster') {
          setStatus('选区内容只支持主选栅格图层');
          return false;
        }
        const cells = regionCellsOf(layer, region);
        if (!hasCells(cells)) {
          setStatus('选区没有内容');
          return false;
        }
        clipboard.region = { w: region.w, h: region.h, cells };
        clipboard.layers = [];
        clipboard.pastes = 0;
        setStatus(`已复制选区 ${region.w} × ${region.h}`);
        return true;
      }

      const locations = selectedInPaintOrder();
      if (!locations.length) {
        setStatus('先选中要复制的图层');
        return false;
      }
      clipboard.layers = locations.map((location) => clone(location.layer));
      clipboard.region = null;
      clipboard.pastes = 0;
      setStatus(`已复制 ${locations.length} 个图层`);
      return true;
    },

    cutSelection: () => {
      const region = get().region;
      if (region) {
        const layer = activeLayerOf(get().project, get().activeLayerId);
        if (!layer || layer.type !== 'raster') {
          setStatus('选区内容只支持主选栅格图层');
          return false;
        }
        if (isLocked(activeCanvasOf(get().project), layer.id)) {
          setStatus('图层已锁定');
          return false;
        }
        const cells = regionCellsOf(layer, region);
        if (!hasCells(cells)) {
          setStatus('选区没有内容');
          return false;
        }
        clipboard.region = { w: region.w, h: region.h, cells };
        clipboard.layers = [];
        clipboard.pastes = 0;
        get().begin();
        for (let y = region.y; y < region.y + region.h; y += 1) {
          for (let x = region.x; x < region.x + region.w; x += 1) {
            delete layer.cells[cellKey(x, y)];
          }
        }
        get().commit();
        mark();
        setStatus(`已剪切选区 ${region.w} × ${region.h}`);
        return true;
      }

      const canvas = activeCanvasOf(get().project);
      const locations = selectedInPaintOrder()
        .filter((location) => !isLocked(canvas, location.layer.id));
      if (!locations.length) {
        setStatus('没有可剪切的图层');
        return false;
      }
      clipboard.layers = locations.map((location) => clone(location.layer));
      clipboard.region = null;
      clipboard.pastes = 0;
      get().deleteSelected();
      return true;
    },

    pasteClipboard: () => {
      validateClipboardPresets(get().project);
      const clip = clipboard.region;
      if (clip) {
        const region = get().region;
        if (!region) {
          setStatus('先框选粘贴位置');
          return;
        }
        const layer = activeLayerOf(get().project, get().activeLayerId);
        if (!layer || layer.type !== 'raster') {
          setStatus('选区内容只能粘贴到栅格图层');
          return;
        }
        if (isLocked(activeCanvasOf(get().project), layer.id)) {
          setStatus('图层已锁定');
          return;
        }

        const canvas = activeCanvasOf(get().project);
        const x = clamp(region.x, 0, canvas.cols - 1);
        const y = clamp(region.y, 0, canvas.rows - 1);
        const w = Math.min(clip.w, canvas.cols - x);
        const h = Math.min(clip.h, canvas.rows - y);
        get().begin();
        for (let ty = 0; ty < h; ty += 1) {
          for (let tx = 0; tx < w; tx += 1) {
            const key = cellKey(x + tx, y + ty);
            delete layer.cells[key];
            const cell = clip.cells[cellKey(tx, ty)];
            if (cell) layer.cells[key] = clone(cell);
          }
        }
        get().commit();
        mark();
        set({ region: { x, y, w, h } });
        setStatus(`已粘贴选区 ${w} × ${h}`);
        return;
      }

      if (!clipboard.layers.length) {
        setStatus('剪贴板为空');
        return;
      }
      const canvas = activeCanvasOf(get().project);
      const scope = contextOf(canvas, get().groupPath);
      if (scope.group && isLocked(canvas, scope.group.id)) {
        setStatus('当前组已锁定');
        return;
      }
      clipboard.pastes += 1;
      get().begin();
      const copies: Layer[] = [];
      for (const layer of clipboard.layers) {
        const copy = copyWithNewId(layer, clipboard.pastes);
        const bounds = layerBounds(copy, fontSizeOf(get().project));
        if (bounds.w > 0 && bounds.h > 0) {
          const floor = artOriginFloor([copy]);
          const minX = floor ? Math.max(0, Math.round(bounds.x - floor.x)) : 0;
          const minY = floor ? Math.max(0, Math.round(bounds.y - floor.y)) : 0;
          const x = clamp(bounds.x, minX, Math.max(minX, canvas.cols - bounds.w));
          const y = clamp(bounds.y, minY, Math.max(minY, canvas.rows - bounds.h));
          offsetLayer(copy, x - bounds.x, y - bounds.y);
        }
        scope.layers.push(copy);
        copies.push(copy);
      }
      const ids = copies.map((layer) => layer.id);
      set({
        selectedIds: ids,
        activeLayerId: ids[ids.length - 1] ?? null,
        groupPath: scope.path,
        region: null,
        tool: 'select',
      });
      get().commit();
      mark();
      setStatus(`已粘贴 ${copies.length} 个图层`);
    },
  };
};
