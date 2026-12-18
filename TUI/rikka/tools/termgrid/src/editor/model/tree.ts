import type { CanvasDoc, GroupLayer, Layer, RasterLayer } from '../../types';

// 图层树：组是容器，子层坐标仍是画布绝对坐标，移动组时递归平移
export interface LayerLocation {
  layer: Layer;
  parent: GroupLayer | null;
  siblings: Layer[];
  index: number;
  path: string[];
}

const walkLocation = (
  layers: Layer[],
  id: string,
  parent: GroupLayer | null,
  path: string[],
): LayerLocation | null => {
  for (let index = 0; index < layers.length; index += 1) {
    const layer = layers[index];
    if (layer.id === id) return { layer, parent, siblings: layers, index, path };
    if (layer.type === 'group') {
      const found = walkLocation(layer.children, id, layer, [...path, layer.id]);
      if (found) return found;
    }
  }
  return null;
};

export const findLayer = (layers: Layer[], id: string): Layer | null => {
  for (const layer of layers) {
    if (layer.id === id) return layer;
    if (layer.type === 'group') {
      const found = findLayer(layer.children, id);
      if (found) return found;
    }
  }
  return null;
};

export const findLocation = (layers: Layer[], id: string): LayerLocation | null =>
  walkLocation(layers, id, null, []);

export const findLocationInCanvas = (canvas: CanvasDoc, id: string): LayerLocation | null =>
  findLocation(canvas.layers, id);

// 进入组链：返回当前上下文的直接子层与最内层组，路径无效时落回根层
export const contextOf = (canvas: CanvasDoc, path: string[]) => {
  let layers = canvas.layers;
  let group: GroupLayer | null = null;
  const validPath: string[] = [];
  for (const id of path) {
    const found = layers.find((layer) => layer.id === id && layer.type === 'group');
    if (!found || found.type !== 'group') break;
    validPath.push(id);
    group = found;
    layers = found.children;
  }
  return { layers, group, path: validPath };
};

export const prunePath = (canvas: CanvasDoc, path: string[]): string[] =>
  contextOf(canvas, path).path;

// 图层树的层序：组占住自己子树的整段位置，入口按子树底部计，用于比较叠放先后
export const paintOrder = (layers: Layer[]): string[] => {
  const ids: string[] = [];
  for (const layer of layers) {
    ids.push(layer.id);
    if (layer.type === 'group') ids.push(...paintOrder(layer.children));
  }
  return ids;
};

export const paintIndex = (layers: Layer[]): Map<string, number> => {
  const order = paintOrder(layers);
  return new Map(order.map((id, index) => [id, index]));
};

export const isDescendantOf = (layer: Layer, id: string): boolean => {
  if (layer.type !== 'group') return false;
  for (const child of layer.children) {
    if (child.id === id || isDescendantOf(child, id)) return true;
  }
  return false;
};

export interface ArtOriginFloor {
  x: number;
  y: number;
}

// 艺术字按墨迹包围盒显示 X/Y，实际排版原点仍是 layer.x/y；
// 收集子树里最小的艺术字原点，移动时保证原点不被推到画布外
export const artOriginFloor = (layers: Layer[]): ArtOriginFloor | null => {
  let x = Infinity;
  let y = Infinity;
  const visit = (layer: Layer) => {
    if (layer.type === 'text' && layer.art) {
      x = Math.min(x, layer.x);
      y = Math.min(y, layer.y);
    } else if (layer.type === 'group') {
      for (const child of layer.children) visit(child);
    }
  };
  for (const layer of layers) visit(layer);
  return Number.isFinite(x) ? { x, y } : null;
};

export const selectionFlags = (canvas: CanvasDoc, id: string) => {
  const location = findLocationInCanvas(canvas, id);
  if (!location) return { visible: false, locked: true, location: null };
  let visible = location.layer.visible;
  let locked = location.layer.locked;
  for (const groupId of location.path) {
    const group = findLayer(canvas.layers, groupId);
    if (!group || group.type !== 'group') {
      visible = false;
      locked = true;
      break;
    }
    visible = visible && group.visible;
    locked = locked || group.locked;
  }
  return { visible, locked, location };
};

export const isVisible = (canvas: CanvasDoc, id: string): boolean =>
  selectionFlags(canvas, id).visible;

export const isLocked = (canvas: CanvasDoc, id: string): boolean =>
  selectionFlags(canvas, id).locked;

export const commonPath = (paths: string[][]): string[] => {
  if (!paths.length) return [];
  let prefix = paths[0];
  for (const path of paths.slice(1)) {
    let index = 0;
    while (index < prefix.length && index < path.length && prefix[index] === path[index]) index += 1;
    prefix = prefix.slice(0, index);
  }
  return prefix;
};

// 同时选中祖先与后代时只保留最外层，避免组合出循环结构
export const topmostSelection = (canvas: CanvasDoc, ids: string[]): LayerLocation[] => {
  const unique = [...new Set(ids)];
  const locations = unique
    .map((id) => findLocationInCanvas(canvas, id))
    .filter((location): location is LayerLocation => Boolean(location));
  return locations.filter((location) => !locations.some((other) => (
    other.layer.id !== location.layer.id && isDescendantOf(other.layer, location.layer.id)
  )));
};

export type RasterLocation = LayerLocation & { layer: RasterLayer };

export type MergePlan =
  | { ok: true; targets: RasterLocation[] }
  | { ok: false; reason: string };

// 合并条件：至少两个、同一父容器、可见且没有继承锁定的栅格图层；文本 / 图形 / 线 / 组不参与，需要时先栅格化再合并
export const mergeSelectionPlan = (canvas: CanvasDoc, ids: string[]): MergePlan => {
  const targets = topmostSelection(canvas, ids);
  if (targets.length < 2) return { ok: false, reason: '合并至少需要两个图层' };
  if (targets.some((location) => location.layer.type !== 'raster')) {
    return { ok: false, reason: '只有栅格图层可以合并' };
  }
  const rasters = targets.filter((location): location is RasterLocation => location.layer.type === 'raster');
  if (rasters.some((location) => isLocked(canvas, location.layer.id))) {
    return { ok: false, reason: '锁定的图层不能合并' };
  }
  if (rasters.some((location) => !isVisible(canvas, location.layer.id))) {
    return { ok: false, reason: '隐藏的图层不能合并' };
  }
  const parentId = rasters[0].parent?.id ?? null;
  if (rasters.some((location) => (location.parent?.id ?? null) !== parentId)) {
    return { ok: false, reason: '合并要求同一层级' };
  }
  return { ok: true, targets: rasters };
};

export type GroupPlan =
  | { ok: true; targets: LayerLocation[] }
  | { ok: false; reason: string };

// 组合条件：至少两个目标；目标自身锁定可以组合，但锁定组里的成员不能摘出来改结构
export const groupSelectionPlan = (canvas: CanvasDoc, ids: string[]): GroupPlan => {
  const targets = topmostSelection(canvas, ids);
  if (targets.length < 2) return { ok: false, reason: '组合至少需要两个图层' };
  if (targets.some((location) => location.path.some((groupId) => isLocked(canvas, groupId)))) {
    return { ok: false, reason: '锁定组内的图层不能组合' };
  }
  return { ok: true, targets };
};

export const removeLayers = (layers: Layer[], ids: Set<string>): Layer[] => {
  const out: Layer[] = [];
  for (const layer of layers) {
    if (ids.has(layer.id)) continue;
    if (layer.type === 'group') layer.children = removeLayers(layer.children, ids);
    out.push(layer);
  }
  return out;
};

// 空组删除，可见且未锁定的单子组自动解组，向上级联
export const normalizeGroups = (layers: Layer[]): Layer[] => {
  const out: Layer[] = [];
  for (const layer of layers) {
    if (layer.type !== 'group') {
      out.push(layer);
      continue;
    }
    const children = normalizeGroups(layer.children);
    if (children.length === 0) continue;
    if (children.length === 1 && layer.visible && !layer.locked) {
      out.push(children[0]);
      continue;
    }
    layer.children = children;
    out.push(layer);
  }
  return out;
};

export const countGroups = (layers: Layer[]): number => layers.reduce(
  (count, layer) => count + (layer.type === 'group' ? 1 + countGroups(layer.children) : 0),
  0,
);

export interface TreeRow {
  layer: Layer;
  depth: number;
  parentId: string | null;
}

// 自上而下：数组末尾是顶层，组内同样反序
export const flattenTree = (
  layers: Layer[],
  expanded: Set<string>,
  depth = 0,
  parentId: string | null = null,
): TreeRow[] => {
  const rows: TreeRow[] = [];
  for (let index = layers.length - 1; index >= 0; index -= 1) {
    const layer = layers[index];
    rows.push({ layer, depth, parentId });
    if (layer.type === 'group' && expanded.has(layer.id)) {
      rows.push(...flattenTree(layer.children, expanded, depth + 1, layer.id));
    }
  }
  return rows;
};
