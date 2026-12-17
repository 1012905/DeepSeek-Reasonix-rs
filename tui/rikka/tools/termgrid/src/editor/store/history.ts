import type { Layer, ProjectDoc } from '../../types';
import { clamp } from '../../core/geometry';
import { activeCanvasOf } from './selectors';
import { prunePath } from '../model/tree';
import { saveDocs } from './persistence';
import { snapshot, validSelection, type Runtime } from './runtime';
import { resyncEditorPresets } from './presetSync';
import { cancelStyleRecords } from './presets';
import type { EditorSlice } from './types';

const HISTORY_LIMIT = 50;
// 撤销栈常驻规模的格子数上界，约 150 MB 量级
const HISTORY_CELL_BUDGET = 3_000_000;

const rasterCount = (layers: Layer[]): number => layers.reduce(
  (sum, layer) => sum + (layer.type === 'raster'
    ? 1
    : layer.type === 'group' ? rasterCount(layer.children) : 0),
  0,
);

const rasterCells = (layers: Layer[]): number => layers.reduce(
  (sum, layer) => sum + (layer.type === 'raster'
    ? Object.keys(layer.cells).length
    : layer.type === 'group' ? rasterCells(layer.children) : 0),
  0,
);

// 一步快照的常驻 ≈ 画布容量 × 栅格层数 + 组件内栅格的实际格子数
const historyLimit = (project: ProjectDoc): number => {
  let cells = 0;
  for (const canvas of project.canvases) cells += canvas.cols * canvas.rows * rasterCount(canvas.layers);
  for (const def of project.components) cells += rasterCells([def.group]);
  return clamp(Math.floor(HISTORY_CELL_BUDGET / Math.max(1, cells)), 1, HISTORY_LIMIT);
};

type HistoryKeys = 'begin' | 'commit' | 'abort' | 'revert' | 'undo' | 'redo' | 'save';

const sameValue = (a: unknown, b: unknown): boolean => {
  if (a === b) return true;
  if (Array.isArray(a) || Array.isArray(b)) {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) return false;
    return a.every((value, index) => sameValue(value, b[index]));
  }
  if (!a || !b || typeof a !== 'object' || typeof b !== 'object') return false;
  const left = a as Record<string, unknown>;
  const right = b as Record<string, unknown>;
  const keys = Object.keys(left);
  if (keys.length !== Object.keys(right).length) return false;
  return keys.every((key) => Object.prototype.hasOwnProperty.call(right, key) && sameValue(left[key], right[key]));
};

// 历史只关心内容；mark 每笔都会刷新 updatedAt，不能把时间戳算成改动
const sameProject = (a: ProjectDoc, b: ProjectDoc) =>
  sameValue({ ...a, updatedAt: 0 }, { ...b, updatedAt: 0 });

// 撤销栈：begin 拍快照，commit 入栈，revert 回滚未提交的改动
export const createHistoryActions = (rt: Runtime): EditorSlice<HistoryKeys> => {
  const { set, get, mark, scheduleSave } = rt;

  // 偏好与剪贴板不在项目快照里：撤销或重做后按项目当前预设重新对齐
  const resync = () => {
    const patch = resyncEditorPresets(get().project, get());
    if (Object.keys(patch).length) set(patch);
  };

  return {
    begin: () => {
      if (get().pending) return;
      set({ pending: snapshot(get().project) });
    },

    commit: () => {
      const pending = get().pending;
      if (!pending) return;
      if (sameProject(pending, get().project)) {
        set({ pending: null });
        return;
      }
      set((s) => ({
        past: [...s.past, pending].slice(-historyLimit(pending)),
        future: [],
        pending: null,
      }));
      scheduleSave();
    },

    abort: () => {
      set({ pending: null });
    },

    revert: () => {
      const pending = get().pending;
      if (!pending) return;
      cancelStyleRecords();
      const canvas = activeCanvasOf(pending);
      const selection = validSelection(canvas, get().selectedIds, canvas.layers[canvas.layers.length - 1]?.id ?? null);
      set({
        project: pending,
        pending: null,
        selectedIds: selection.ids,
        activeLayerId: selection.active,
        groupPath: prunePath(canvas, get().groupPath),
        region: get().region,
        editingTextId: null,
      });
      resync();
      mark();
    },

    undo: () => {
      get().commit();
      const { past, future, project } = get();
      if (!past.length) return;
      cancelStyleRecords();
      const previous = past[past.length - 1];
      const canvas = activeCanvasOf(previous);
      const selection = validSelection(canvas, get().selectedIds, canvas.layers[canvas.layers.length - 1]?.id ?? null);
      set({
        project: previous,
        past: past.slice(0, -1),
        future: [snapshot(project), ...future].slice(0, historyLimit(project)),
        selectedIds: selection.ids,
        activeLayerId: selection.active,
        groupPath: prunePath(canvas, get().groupPath),
        region: null,
        editingTextId: null,
        hoverLayerId: null,
        pending: null,
      });
      resync();
      scheduleSave();
    },

    redo: () => {
      get().commit();
      const { past, future, project } = get();
      if (!future.length) return;
      cancelStyleRecords();
      const next = future[0];
      const canvas = activeCanvasOf(next);
      const selection = validSelection(canvas, get().selectedIds, canvas.layers[canvas.layers.length - 1]?.id ?? null);
      set({
        project: next,
        past: [...past, snapshot(project)].slice(-historyLimit(project)),
        future: future.slice(1),
        selectedIds: selection.ids,
        activeLayerId: selection.active,
        groupPath: prunePath(canvas, get().groupPath),
        region: null,
        editingTextId: null,
        hoverLayerId: null,
        pending: null,
      });
      resync();
      scheduleSave();
    },

    save: () => {
      // 存档损坏时等用户处理，临时项目不能把原始内容盖掉
      if (get().storageCorrupt !== null) return;
      // 成败由平台落盘通知统一反映到状态栏，这里只负责递出当前文档
      saveDocs(get().project);
    },
  };
};
