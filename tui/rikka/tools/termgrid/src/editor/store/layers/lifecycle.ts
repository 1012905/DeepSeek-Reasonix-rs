import type { CanvasDoc, CellStyle, Layer } from '../../../types';
import { attrsOf, isBlankStyle, mergeStyle } from '../../../types';
import { clamp } from '../../../core/geometry';
import { rasterizeLayer as bakeLayer } from '../../../core/composite';
import { SHAPE_KIND_LABEL } from '../../../core/shape';
import { LINE_FALLBACK_CHAR, LINE_KIND_LABEL, linePathCells, normalizeLinePoints } from '../../../core/line';
import { artFaceOf, fitArtTextY, newArtText } from '../../../core/artText';
import {
  commonPath, contextOf, countGroups, findLayer, findLocationInCanvas, groupSelectionPlan, isLocked,
  mergeSelectionPlan, normalizeGroups, paintIndex, prunePath, removeLayers, topmostSelection,
} from '../../model/tree';
import { activeCanvasOf, activeLayerOf, fontSizeOf } from '../selectors';
import { copyWithNewId, newGroup, newRaster, uid, type Runtime } from '../runtime';
import { resolveStyleRef } from '../presetStyles';
import type { EditorSlice } from '../types';
import type { LayerLifecycleKeys } from './keys';

const lastRootId = (canvas: CanvasDoc) => canvas.layers[canvas.layers.length - 1]?.id ?? null;

// 图层生命周期与元信息：增删、复制、组合、栅格化、显隐锁定与重命名
export const createLayerLifecycle = (rt: Runtime): EditorSlice<LayerLifecycleKeys> => {
  const { set, get, mark, setStatus } = rt;

  return {
    addRasterLayer: () => {
      const canvas = activeCanvasOf(get().project);
      const scope = contextOf(canvas, get().groupPath);
      if (scope.group && isLocked(canvas, scope.group.id)) {
        setStatus('当前组已锁定');
        return null;
      }
      const layer = newRaster(`栅格 ${scope.layers.length + 1}`);
      get().begin();
      scope.layers.push(layer);
      set({
        selectedIds: [layer.id],
        activeLayerId: layer.id,
        groupPath: scope.path,
        region: null,
        editingTextId: null,
      });
      get().commit();
      mark();
      return layer;
    },

    ensureRaster: () => {
      const canvas = activeCanvasOf(get().project);
      const current = activeLayerOf(get().project, get().activeLayerId);
      if (current?.type === 'raster') return current;
      const scope = contextOf(canvas, get().groupPath);
      if (scope.group && isLocked(canvas, scope.group.id)) {
        setStatus('当前组已锁定');
        return null;
      }
      const layer = newRaster(`栅格 ${scope.layers.length + 1}`);
      scope.layers.push(layer);
      set({
        selectedIds: [layer.id],
        activeLayerId: layer.id,
        groupPath: scope.path,
        region: null,
      });
      mark();
      return layer;
    },

    deleteLayer: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      if (isLocked(canvas, id)) {
        setStatus('锁定的图层不能删除');
        return;
      }
      const fallback = location.siblings[location.index + 1]
        ?? location.siblings[location.index - 1]
        ?? null;
      get().begin();
      canvas.layers = normalizeGroups(removeLayers(canvas.layers, new Set([id])));
      const next = fallback && findLayer(canvas.layers, fallback.id) ? fallback.id : lastRootId(canvas);
      set({
        selectedIds: [],
        activeLayerId: next,
        groupPath: prunePath(canvas, get().groupPath),
        editingTextId: get().editingTextId === id ? null : get().editingTextId,
        region: null,
      });
      get().commit();
      mark();
    },

    deleteSelected: () => {
      const canvas = activeCanvasOf(get().project);
      const targets = topmostSelection(canvas, get().selectedIds);
      if (!targets.length) return;
      const deletable = targets.filter((location) => !isLocked(canvas, location.layer.id));
      if (!deletable.length) {
        setStatus('锁定的图层不能删除');
        return;
      }
      const ids = deletable.map((location) => location.layer.id);
      const anchor = deletable[0];
      const fallback = anchor.siblings[anchor.index + 1] ?? anchor.siblings[anchor.index - 1] ?? null;
      get().begin();
      canvas.layers = normalizeGroups(removeLayers(canvas.layers, new Set(ids)));
      const next = fallback && findLayer(canvas.layers, fallback.id) ? fallback.id : lastRootId(canvas);
      set({
        selectedIds: [],
        activeLayerId: next,
        groupPath: prunePath(canvas, get().groupPath),
        region: null,
        editingTextId: null,
      });
      get().commit();
      mark();
      setStatus(`已删除 ${ids.length} 个图层`);
    },

    // 合并选中图层：同一层级、未锁定的栅格图层；按叠放顺序叠合单元格，上层字段覆盖下层
    mergeLayers: () => {
      const canvas = activeCanvasOf(get().project);
      const plan = mergeSelectionPlan(canvas, get().selectedIds);
      if (!plan.ok) {
        setStatus(plan.reason);
        return;
      }
      const { targets } = plan;
      const order = paintIndex(canvas.layers);
      const sorted = [...targets].sort((a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0));
      const ids = new Set(sorted.map((location) => location.layer.id));
      const cells: Record<string, CellStyle> = {};
      for (const location of sorted) {
        for (const [key, cell] of Object.entries(location.layer.cells)) {
          if (isBlankStyle(cell)) continue;
          cells[key] = mergeStyle(
            cells[key] ?? {},
            cell,
            (style, candidates) => resolveStyleRef(style, candidates, get().project.presets.styles),
          );
        }
      }
      const top = sorted[sorted.length - 1];
      const siblings = top.siblings;
      const topId = top.layer.id;
      const merged = newRaster('合并图层');
      merged.cells = cells;
      merged.visible = sorted.some((location) => location.layer.visible);
      get().begin();
      const next: Layer[] = [];
      for (const layer of siblings) {
        if (ids.has(layer.id)) {
          if (layer.id === topId) next.push(merged);
          continue;
        }
        next.push(layer);
      }
      if (top.parent) top.parent.children = next;
      else canvas.layers = next;
      canvas.layers = normalizeGroups(canvas.layers);
      const location = findLocationInCanvas(canvas, merged.id);
      set({
        selectedIds: [merged.id],
        activeLayerId: merged.id,
        groupPath: location?.path ?? prunePath(canvas, get().groupPath),
        region: null,
        editingTextId: null,
      });
      get().commit();
      mark();
      setStatus(`已合并 ${ids.size} 个图层`);
    },

    groupSelection: () => {
      const canvas = activeCanvasOf(get().project);
      const plan = groupSelectionPlan(canvas, get().selectedIds);
      if (!plan.ok) {
        setStatus(plan.reason);
        return;
      }
      const { targets } = plan;
      const order = paintIndex(canvas.layers);
      const sorted = [...targets].sort((a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0));
      const ids = new Set(sorted.map((location) => location.layer.id));
      const lca = commonPath(sorted.map((location) => location.path));
      const top = sorted[sorted.length - 1];
      const parentLayers = lca.length
        ? (() => {
          const group = findLayer(canvas.layers, lca[lca.length - 1]);
          return group?.type === 'group' ? group.children : canvas.layers;
        })()
        : canvas.layers;
      const anchorId = top.path.length === lca.length ? top.layer.id : top.path[lca.length];
      const anchorIndex = parentLayers.findIndex((layer) => layer.id === anchorId);
      if (anchorIndex < 0) {
        setStatus('组合位置无效');
        return;
      }
      const removedBelow = parentLayers
        .slice(0, anchorIndex)
        .filter((layer) => ids.has(layer.id)).length;
      const group = newGroup(`组合 ${countGroups(canvas.layers) + 1}`, []);
      get().begin();
      canvas.layers = removeLayers(canvas.layers, ids);
      const container = lca.length
        ? (() => {
          const parent = findLayer(canvas.layers, lca[lca.length - 1]);
          return parent?.type === 'group' ? parent.children : null;
        })()
        : canvas.layers;
      if (!container) {
        get().revert();
        setStatus('组合位置已失效');
        return;
      }
      const insertAt = clamp(anchorIndex - removedBelow, 0, container.length);
      container.splice(insertAt, 0, group);
      group.children = sorted.map((location) => location.layer);
      canvas.layers = normalizeGroups(canvas.layers);
      const location = findLocationInCanvas(canvas, group.id);
      set({
        selectedIds: [group.id],
        activeLayerId: group.id,
        groupPath: location?.path ?? [],
        region: null,
        editingTextId: null,
        hoverLayerId: group.id,
        expandedGroupIds: Array.from(new Set([
          ...get().expandedGroupIds,
          ...(location?.path ?? []),
          group.id,
        ])),
      });
      get().commit();
      mark();
      setStatus(`已组合 ${ids.size} 个图层`);
    },

    ungroupSelected: () => {
      const canvas = activeCanvasOf(get().project);
      const targets = topmostSelection(canvas, get().selectedIds)
        .filter((location) => location.layer.type === 'group');
      if (!targets.length) {
        setStatus('先选中要解组的组合');
        return;
      }
      if (targets.some((location) => isLocked(canvas, location.layer.id))) {
        setStatus('锁定的组不能解组');
        return;
      }
      const groups = targets.map((location) => location.layer).filter((layer) => layer.type === 'group');
      const freed: string[] = [];
      get().begin();
      for (const group of groups) {
        const location = findLocationInCanvas(canvas, group.id);
        if (!location || group.type !== 'group') continue;
        location.siblings.splice(location.index, 1, ...group.children);
        freed.push(...group.children.map((child) => child.id));
      }
      canvas.layers = normalizeGroups(canvas.layers);
      const ids = freed.filter((id) => Boolean(findLayer(canvas.layers, id)));
      const active = ids[ids.length - 1] ?? null;
      const location = active ? findLocationInCanvas(canvas, active) : null;
      set({
        selectedIds: ids,
        activeLayerId: active,
        groupPath: location?.path ?? prunePath(canvas, get().groupPath),
        region: null,
        editingTextId: null,
      });
      get().commit();
      mark();
      setStatus(`已解散 ${groups.length} 个组合`);
    },

    duplicateLayer: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      get().begin();
      const copy = copyWithNewId(location.layer, 1);
      location.siblings.splice(location.index + 1, 0, copy);
      set({
        selectedIds: [copy.id],
        activeLayerId: copy.id,
        groupPath: location.path,
        region: null,
      });
      get().commit();
      mark();
    },

    duplicateSelection: () => {
      if (!get().selectedIds.length) {
        setStatus('先选中要复制的图层');
        return;
      }
      get().begin();
      const copies = get().duplicateSelectionLive();
      get().commit();
      mark();
      setStatus(`已复制 ${copies.length} 个图层`);
    },

    duplicateSelectionLive: () => {
      const canvas = activeCanvasOf(get().project);
      const targets = topmostSelection(canvas, get().selectedIds);
      const order = paintIndex(canvas.layers);
      const sorted = [...targets].sort((a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0));
      const copies: Layer[] = [];
      for (const target of sorted) {
        const location = findLocationInCanvas(canvas, target.layer.id);
        if (!location) continue;
        const copy = copyWithNewId(location.layer, 0);
        location.siblings.splice(location.index + 1, 0, copy);
        copies.push(copy);
      }
      const ids = copies.map((layer) => layer.id);
      const location = ids.length ? findLocationInCanvas(canvas, ids[ids.length - 1]) : null;
      set({
        selectedIds: ids,
        activeLayerId: ids[ids.length - 1] ?? null,
        groupPath: location?.path ?? prunePath(canvas, get().groupPath),
        region: null,
      });
      return copies;
    },

    toggleVisible: (id) => {
      const layer = findLayer(activeCanvasOf(get().project).layers, id);
      if (!layer) return;
      layer.visible = !layer.visible;
      mark();
    },

    toggleLock: (id) => {
      const layer = findLayer(activeCanvasOf(get().project).layers, id);
      if (!layer) return;
      layer.locked = !layer.locked;
      mark();
    },

    renameLayer: (id, name) => {
      const layer = findLayer(activeCanvasOf(get().project).layers, id);
      if (!layer) return;
      get().begin();
      layer.name = name || layer.name;
      get().commit();
      mark();
    },

    rasterizeLayer: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      if (location.layer.type === 'group') {
        setStatus('组不支持栅格化，请先解组');
        return;
      }
      if (isLocked(canvas, id) || location.layer.type === 'raster') return;
      get().begin();
      const cells = bakeLayer(
        location.layer,
        canvas,
        fontSizeOf(get().project),
        (style, candidates) => resolveStyleRef(style, candidates, get().project.presets.styles),
      );
      const raster = newRaster(location.layer.name);
      raster.id = location.layer.id;
      raster.visible = location.layer.visible;
      raster.locked = location.layer.locked;
      raster.cells = cells;
      location.siblings[location.index] = raster;
      set({
        selectedIds: [raster.id],
        activeLayerId: raster.id,
        groupPath: location.path,
        region: null,
      });
      get().commit();
      mark();
    },

    addLayerFromRect: (kind, rect) => {
      const canvas = activeCanvasOf(get().project);
      const scope = contextOf(canvas, get().groupPath);
      if (scope.group && isLocked(canvas, scope.group.id)) {
        setStatus('当前组已锁定');
        return;
      }
      const x = clamp(rect.x, 0, canvas.cols - 1);
      const y = clamp(rect.y, 0, canvas.rows - 1);
      const textFace = get().textFace;
      const isArt = kind === 'text' && textFace !== 'terminal';
      // 单击落自动宽度文本，拖出矩形落固定宽度文本；艺术字同规则
      const autoText = kind === 'text' && rect.w <= 1;
      const w = autoText ? 0 : clamp(rect.w, 1, canvas.cols - x);
      const h = clamp(rect.h, 1, canvas.rows - y);
      if (kind === 'shape' && (w < 2 || h < 2)) {
        setStatus('图形至少 2 × 2 格');
        return;
      }
      const brush = get().brush;
      const preset = get().textPreset;
      get().begin();
      let layer: Layer;
      if (kind === 'text') {
        layer = {
          id: uid(),
          name: isArt ? `艺术字 ${scope.layers.length + 1}` : `文本 ${scope.layers.length + 1}`,
          visible: true,
          locked: false,
          type: 'text',
          x,
          y,
          w,
          text: '',
          align: preset.align,
          wrap: autoText ? false : preset.wrap,
          style: attrsOf(brush),
          ...(isArt ? {
            art: {
              ...newArtText(artFaceOf(textFace)),
              scale: preset.scale,
              tracking: preset.tracking,
              lineGap: preset.lineGap,
              ...(preset.fill ? { fill: preset.fill } : {}),
            },
          } : {}),
        };
      } else {
        const shapeKind = get().shapeKind;
        layer = {
          id: uid(),
          name: `${SHAPE_KIND_LABEL[shapeKind]} ${scope.layers.length + 1}`,
          visible: true,
          locked: false,
          type: 'shape',
          kind: shapeKind,
          x,
          y,
          w,
          h,
          variant: get().shapeVariants[shapeKind],
          frame: get().shapeFrame ? { ...get().frameBrush } : null,
          fill: get().shapeFill ? { ...get().fillBrush } : null,
        };
      }
      if (layer.type === 'text' && layer.art) layer.y = fitArtTextY(layer, canvas.rows);
      scope.layers.push(layer);
      set({
        selectedIds: [layer.id],
        activeLayerId: layer.id,
        groupPath: scope.path,
        region: null,
        editingTextId: layer.type === 'text' && !layer.art ? layer.id : null,
        ...(kind === 'shape' ? { tool: 'select' as const, hoverLayerId: null } : {}),
      });
      // 文本的创建与首次输入共用一条历史，退出编辑时再 commit；艺术字创建即落一笔
      if (kind === 'shape' || isArt) get().commit();
      mark();
      if (isArt) get().focusTextContent(layer.id);
    },

    // 线由已定的格点落层：包围盒与相对点交给内核，样式取当前画笔快照
    addLineLayer: (kind, points) => {
      const canvas = activeCanvasOf(get().project);
      const scope = contextOf(canvas, get().groupPath);
      if (scope.group && isLocked(canvas, scope.group.id)) {
        setStatus('当前组已锁定');
        return false;
      }
      if (points.length < (kind === 'bezier' ? 3 : 2)) {
        setStatus(kind === 'bezier' ? '曲线需要起点、控制点与终点' : '线至少 2 格');
        return false;
      }
      const clamped = points.map((point) => ({
        x: clamp(Math.round(point.x), 0, canvas.cols - 1),
        y: clamp(Math.round(point.y), 0, canvas.rows - 1),
      }));
      let kept = clamped;
      if (kind === 'straight') {
        kept = [clamped[0], clamped[clamped.length - 1]];
      } else if (kind === 'bezier') {
        kept = clamped.slice(0, 3);
      } else {
        kept = clamped.filter((point, index) => (
          index === 0 || point.x !== clamped[index - 1].x || point.y !== clamped[index - 1].y
        ));
      }
      if (linePathCells(kind, kept).length < 2) {
        setStatus('线至少 2 格');
        return false;
      }
      const geometry = normalizeLinePoints(kept);
      const style: CellStyle = { ...get().brush };
      if (!style.ch) style.ch = LINE_FALLBACK_CHAR;

      get().begin();
      const layer: Layer = {
        id: uid(),
        name: `${LINE_KIND_LABEL[kind]} ${scope.layers.length + 1}`,
        visible: true,
        locked: false,
        type: 'line',
        kind,
        x: geometry.x,
        y: geometry.y,
        w: geometry.w,
        h: geometry.h,
        points: geometry.points,
        style,
      };
      scope.layers.push(layer);
      set({
        selectedIds: [layer.id],
        activeLayerId: layer.id,
        groupPath: scope.path,
        region: null,
        editingTextId: null,
        hoverLayerId: null,
        tool: 'select',
      });
      // 收录和落层同一笔提交，撤销时线和预设一起收回
      const attrs = attrsOf(style);
      if (!isBlankStyle(attrs)) get().recordStylePreset(attrs);
      get().commit();
      mark();
      return true;
    },
  };
};
