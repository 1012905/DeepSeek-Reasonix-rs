import { customAlphabet } from 'nanoid';
import type { StoreApi } from 'zustand';
import type {
  CanvasDoc,
  CellStyle,
  GroupLayer,
  Layer,
  ProjectDoc,
  RasterLayer,
  Rect,
} from '../../types';
import { cellKey, emptyPresetLibrary, parseKey } from '../../types';
import { unionRect } from '../../core/geometry';
import { findLayer } from '../model/tree';
import type { EditorStore } from './types';

// 每个 slice 共享的 store 句柄与副作用入口
export interface Runtime {
  set: StoreApi<EditorStore>['setState'];
  get: StoreApi<EditorStore>['getState'];
  mark: (area?: Rect) => void;
  takeRepaintArea: (project: ProjectDoc) => Rect | null;
  setStatus: (message: string) => void;
  scheduleSave: () => void;
  scheduleCommit: () => void;
}

export const uid = customAlphabet('0123456789abcdefghijklmnopqrstuvwxyz', 12);

export const clone = <T,>(value: T): T => structuredClone(value);

// 快照：图层树与每层的 cells 映射是新对象，格子样式直接共享
// 依赖的不变量：CellStyle 与其内的颜色引用、图层字段都只整体替换，从不原地改写
// 映射逐键复制，摊开写法（{ ...cells }）在 1.6 万格上要慢一倍，而这份成本压在每次落笔上
const copyCells = (cells: Record<string, CellStyle>) => {
  const out: Record<string, CellStyle> = {};
  for (const key of Object.keys(cells)) out[key] = cells[key];
  return out;
};

const snapshotLayer = (layer: Layer): Layer => {
  if (layer.type === 'group') return { ...layer, children: layer.children.map(snapshotLayer) };
  if (layer.type === 'raster') return { ...layer, cells: copyCells(layer.cells) };
  return { ...layer };
};

const snapshotGroup = (group: GroupLayer): GroupLayer => ({
  ...group,
  children: group.children.map(snapshotLayer),
});

export const snapshot = (project: ProjectDoc): ProjectDoc => ({
  ...project,
  canvases: project.canvases.map((canvas) => ({ ...canvas, layers: canvas.layers.map(snapshotLayer) })),
  components: project.components.map((def) => ({ ...def, group: snapshotGroup(def.group) })),
});

export const LAYER_TYPES = new Set(['raster', 'text', 'shape', 'line', 'group']);

export const newRaster = (name: string): RasterLayer => ({
  id: uid(),
  name,
  visible: true,
  locked: false,
  type: 'raster',
  cells: {},
});

export const newGroup = (name: string, children: Layer[]): GroupLayer => ({
  id: uid(),
  name,
  visible: true,
  locked: false,
  type: 'group',
  children,
});

export const newCanvas = (name: string): CanvasDoc => ({
  id: uid(),
  name,
  cols: 120,
  rows: 30,
  fontSize: 16,
  theme: 'xterm',
  layers: [],
});

export const newProject = (): ProjectDoc => {
  const canvas = newCanvas('画布 1');
  return {
    id: uid(),
    name: '未命名项目',
    createdAt: Date.now(),
    updatedAt: Date.now(),
    canvases: [canvas],
    components: [],
    presets: emptyPresetLibrary(),
    activeCanvasId: canvas.id,
  };
};

export const offsetLayer = (layer: Layer, dx: number, dy: number) => {
  if (!dx && !dy) return;
  if (layer.type === 'raster') {
    const cells: Record<string, CellStyle> = {};
    for (const [key, cell] of Object.entries(layer.cells)) {
      const [x, y] = parseKey(key);
      cells[cellKey(x + dx, y + dy)] = cell;
    }
    layer.cells = cells;
    return;
  }
  if (layer.type === 'group') {
    for (const child of layer.children) offsetLayer(child, dx, dy);
    return;
  }
  layer.x += dx;
  layer.y += dy;
};

export const offsetFromBase = (layer: Layer, base: Layer, dx: number, dy: number) => {
  if (layer.type === 'raster' && base.type === 'raster') {
    const cells: Record<string, CellStyle> = {};
    for (const [key, cell] of Object.entries(base.cells)) {
      const [x, y] = parseKey(key);
      cells[cellKey(x + dx, y + dy)] = cell;
    }
    layer.cells = cells;
  } else if (layer.type === 'group' && base.type === 'group') {
    for (const child of layer.children) {
      const origin = base.children.find((item) => item.id === child.id);
      if (origin) offsetFromBase(child, origin, dx, dy);
    }
  } else if (layer.type !== 'raster' && layer.type !== 'group'
    && base.type !== 'raster' && base.type !== 'group') {
    layer.x = base.x + dx;
    layer.y = base.y + dy;
  }
};

const regenerateIds = (layer: Layer) => {
  layer.id = uid();
  if (layer.type === 'group') {
    for (const child of layer.children) regenerateIds(child);
  }
};

export const cloneWithNewIds = <T extends Layer>(layer: T): T => {
  const copy = clone(layer);
  regenerateIds(copy);
  return copy;
};

export const copyWithNewId = (layer: Layer, offset: number): Layer => {
  const copy = cloneWithNewIds(layer);
  copy.name = `${layer.name} 副本`;
  offsetLayer(copy, offset, offset);
  return copy;
};

export const validSelection = (canvas: CanvasDoc, ids: string[], fallback: string | null = null) => {
  const keep = ids.filter((id) => Boolean(findLayer(canvas.layers, id)));
  const active = keep[keep.length - 1] ?? fallback ?? null;
  return { ids: keep, active };
};

// 选区剪贴板：按相对格保存，粘贴时覆盖目标块
export interface RegionClipboard {
  w: number;
  h: number;
  cells: Record<string, CellStyle>;
}

// 进程内剪贴板：图层与选区二选一，粘贴次数决定图层落点的偏移
export const clipboard = {
  layers: [] as Layer[],
  region: null as RegionClipboard | null,
  pastes: 0,
};

export const createRuntime = (
  set: StoreApi<EditorStore>['setState'],
  get: StoreApi<EditorStore>['getState'],
): Runtime => {
  let saveTimer: number | undefined;
  let statusTimer: number | undefined;
  let styleTimer: number | undefined;

  const scheduleSave = () => {
    window.clearTimeout(saveTimer);
    saveTimer = window.setTimeout(() => get().save(), 500);
  };

  // 连续调同一份样式只在停手后记一次撤销
  const scheduleCommit = () => {
    window.clearTimeout(styleTimer);
    styleTimer = window.setTimeout(() => {
      if (get().pending) get().commit();
    }, 600);
  };

  // 待画区域走闭包，不进 React 状态：否则每落一笔都多一轮渲染
  // area 为空表示整幅；project 是记录时的那份文档，文档被整体换掉就不再认这块钱
  let repaint: { project: ProjectDoc; area: Rect | null } | null = null;

  const mark = (area?: Rect) => {
    const state = get();
    const project = { ...state.project, updatedAt: Date.now() };
    if (repaint && repaint.project !== state.project) {
      // 文档在新旧之间换过（撤销 / 导入 / 换画布），旧脏区对不上这块画布，只能整幅
      repaint = { project, area: null };
    } else if (!area) {
      repaint = { project, area: null };
    } else {
      // 同一批里连续几笔取并集，一次 effect 画掉
      const prev = repaint?.area;
      repaint = { project, area: prev ? unionRect([prev, area]) : area };
    }
    set({ project, rev: state.rev + 1 });
    scheduleSave();
  };

  // 取走待画区域：没有、整幅、或不属于当前文档时返回 null（调用方按整幅处理）
  const takeRepaintArea = (project: ProjectDoc): Rect | null => {
    const pending = repaint;
    repaint = null;
    return pending && pending.project === project ? pending.area : null;
  };

  const setStatus = (message: string) => {
    set({ status: message });
    window.clearTimeout(statusTimer);
    statusTimer = window.setTimeout(() => set({ status: '' }), 2800);
  };

  return { set, get, mark, takeRepaintArea, setStatus, scheduleSave, scheduleCommit };
};
