import type {
  CanvasDoc,
  CellStyle,
  GroupLayer,
  Layer,
  LineLayer,
  RasterLayer,
  ShapeLayer,
  ShapeKind,
  StrokeVariant,
  TextLayer,
} from '../../../types';
import { cellKey, isBlankStyle, mergeStyle } from '../../../types';
import { clamp, unionRect } from '../../../core/geometry';
import { fitArtTextY } from '../../../core/artText';
import { layerBounds, rasterizeLayer } from '../../../core/composite';
import { LINE_FALLBACK_CHAR, LINE_KIND_LABEL, linePathCells, normalizeLinePoints } from '../../../core/line';
import { SHAPE_KIND_LABEL } from '../../../core/shape';
import {
  countGroups,
  findLocationInCanvas,
  isDescendantOf,
  isLocked,
  isVisible,
  normalizeGroups,
  paintIndex,
  removeLayers,
  topmostSelection,
} from '../../model/tree';
import { activeCanvasOf } from '../../store/selectors';
import { cloneWithNewIds, newGroup, newRaster, offsetLayer, uid } from '../../store/runtime';
import {
  DesignError,
  artTextOfInput,
  assertLimit,
  attrStyleOfInput,
  cellStyleOfInput,
  findLayerInProject,
  requireCanvas,
  requireLayer,
} from '../core';
import { defineMethod } from '../define';
import {
  layerCreateSchema,
  layerDeleteSchema,
  layerDuplicateSchema,
  layerGetSchema,
  layerGroupSchema,
  layerMergeSchema,
  layerMoveSchema,
  layerRasterizeSchema,
  layerTranslateSchema,
  layerUngroupSchema,
  layerUpdateSchema,
} from '../schema';
import type { LayerPatchInput, LayerSpecInput } from '../schema';
import { layerNode, projectLayerDetail } from '../serialize';
import { LIMITS } from '../types';
import type { CreatedLayer, IdBoundsResult, LayerDetail, LayerNode } from '../types';

interface LayerScope {
  layers: Layer[];
  parent: GroupLayer | null;
}

const scopeOf = (canvas: CanvasDoc, parentId: string | null): LayerScope => {
  if (parentId === null) return { layers: canvas.layers, parent: null };
  const found = findLocationInCanvas(canvas, parentId);
  if (!found || found.layer.type !== 'group') {
    throw new DesignError('parent-not-found', `父组 ${parentId} 不存在`);
  }
  return { layers: found.layer.children, parent: found.layer };
};

const assertParentWritable = (canvas: CanvasDoc, parent: GroupLayer | null) => {
  if (parent && isLocked(canvas, parent.id)) {
    throw new DesignError('parent-locked', `父组 ${parent.name} 已锁定`);
  }
};

const assertWritable = (canvas: CanvasDoc, layer: Layer) => {
  if (isLocked(canvas, layer.id)) {
    throw new DesignError('layer-locked', `图层 ${layer.name} 已锁定`);
  }
};

const assertPoint = (canvas: CanvasDoc, x: number, y: number) => {
  if (x < 0 || y < 0 || x >= canvas.cols || y >= canvas.rows) {
    throw new DesignError('out-of-bounds', `坐标 (${x}, ${y}) 超出画布 ${canvas.cols}×${canvas.rows}`);
  }
};

const defaultVariant = (kind: ShapeKind): StrokeVariant =>
  kind === 'ellipse' ? 'round' : 'single';

const nextName = (scope: LayerScope, type: Layer['type'], prefix: string): string => {
  const count = scope.layers.filter((layer) => layer.type === type).length + 1;
  return `${prefix} ${count}`;
};

const buildLayer = (spec: LayerSpecInput, canvas: CanvasDoc, scope: LayerScope): Layer => {
  switch (spec.type) {
    case 'raster': {
      const cells: Record<string, CellStyle> = {};
      const input = spec.cells ?? [];
      if (input.length > LIMITS.paintCells) {
        throw new DesignError('limit-exceeded', `单次最多写入 ${LIMITS.paintCells} 格`);
      }
      for (const cell of input) {
        assertPoint(canvas, cell.x, cell.y);
        const style = cellStyleOfInput(cell.value);
        if (isBlankStyle(style)) continue;
        cells[cellKey(cell.x, cell.y)] = style;
      }
      return {
        id: uid(),
        name: spec.name ?? nextName(scope, 'raster', '栅格'),
        visible: true,
        locked: false,
        type: 'raster',
        cells,
      };
    }
    case 'text': {
      assertPoint(canvas, spec.x, spec.y);
      const w = spec.w ?? 0;
      const art = spec.art ? artTextOfInput(spec.art) : undefined;
      const layer: TextLayer = {
        id: uid(),
        name: spec.name ?? nextName(scope, 'text', art ? '艺术字' : '文本'),
        visible: true,
        locked: false,
        type: 'text',
        x: spec.x,
        y: spec.y,
        w,
        text: spec.text,
        align: spec.align ?? 'left',
        wrap: spec.wrap ?? w > 0,
        style: spec.style ? attrStyleOfInput(spec.style) : {},
        ...(art ? { art } : {}),
      };
      if (art) layer.y = fitArtTextY(layer, canvas.rows);
      return layer;
    }
    case 'shape': {
      const kind = spec.kind ?? 'rect';
      const variant = spec.variant ?? defaultVariant(kind);
      if (spec.w < 2 || spec.h < 2) {
        throw new DesignError('invalid-argument', '图形最小 2×2 格');
      }
      if (kind === 'triangle' && variant !== 'single' && variant !== 'ascii') {
        throw new DesignError('invalid-argument', '三角形只支持 single 或 ascii 描边');
      }
      assertPoint(canvas, spec.x, spec.y);
      if (spec.x + spec.w > canvas.cols || spec.y + spec.h > canvas.rows) {
        throw new DesignError('out-of-bounds', '图形超出画布');
      }
      const shape: ShapeLayer = {
        id: uid(),
        name: spec.name ?? nextName(scope, 'shape', SHAPE_KIND_LABEL[kind]),
        visible: true,
        locked: false,
        type: 'shape',
        kind,
        x: spec.x,
        y: spec.y,
        w: spec.w,
        h: spec.h,
        variant,
        frame: spec.frame === undefined
          ? {}
          : spec.frame === null ? null : attrStyleOfInput(spec.frame),
        fill: spec.fill === undefined || spec.fill === null
          ? null
          : cellStyleOfInput(spec.fill),
      };
      return shape;
    }
    case 'line': {
      if (spec.kind === 'bezier' && spec.points.length !== 3) {
        throw new DesignError('invalid-argument', '贝塞尔曲线必须提供起点、控制点与终点');
      }
      for (const point of spec.points) assertPoint(canvas, point.x, point.y);
      const geometry = normalizeLinePoints(spec.points);
      if (linePathCells(spec.kind, geometry.points).length < 2) {
        throw new DesignError('invalid-argument', '线至少需要 2 格');
      }
      const style = spec.style ? cellStyleOfInput(spec.style) : { ch: LINE_FALLBACK_CHAR };
      if (!style.ch) style.ch = LINE_FALLBACK_CHAR;
      const line: LineLayer = {
        id: uid(),
        name: spec.name ?? nextName(scope, 'line', LINE_KIND_LABEL[spec.kind]),
        visible: true,
        locked: false,
        type: 'line',
        kind: spec.kind,
        x: geometry.x,
        y: geometry.y,
        w: geometry.w,
        h: geometry.h,
        points: geometry.points,
        style,
      };
      return line;
    }
  }
};

type PatchKey = keyof LayerPatchInput;

const rejectFields = (patch: LayerPatchInput, keys: PatchKey[], label: string) => {
  const bad = keys.filter((key) => patch[key] !== undefined);
  if (bad.length) {
    throw new DesignError('layer-type', `${label}图层不接受字段 ${bad.join(', ')}`);
  }
};

const applyTextPatch = (layer: TextLayer, patch: LayerPatchInput, canvas: CanvasDoc) => {
  rejectFields(patch, ['h', 'kind', 'variant', 'frame', 'fill', 'points'], '文本');
  if (patch.x !== undefined || patch.y !== undefined) {
    const x = patch.x ?? layer.x;
    const y = patch.y ?? layer.y;
    assertPoint(canvas, x, y);
    layer.x = x;
    layer.y = y;
  }
  if (patch.w !== undefined) layer.w = patch.w;
  if (patch.text !== undefined) layer.text = patch.text;
  if (patch.align !== undefined) layer.align = patch.align;
  if (patch.wrap !== undefined) layer.wrap = patch.wrap;
  if (patch.style !== undefined) {
    const style = cellStyleOfInput(patch.style);
    delete style.ch;
    layer.style = style;
  }
  if (patch.art !== undefined) {
    if (patch.art === null) delete layer.art;
    else layer.art = artTextOfInput(patch.art);
  }
};

const applyShapePatch = (layer: ShapeLayer, patch: LayerPatchInput, canvas: CanvasDoc) => {
  rejectFields(patch, ['text', 'align', 'wrap', 'style', 'art', 'points'], '图形');
  const hasGeometry = patch.x !== undefined
    || patch.y !== undefined
    || patch.w !== undefined
    || patch.h !== undefined;
  if (hasGeometry) {
    const x = patch.x ?? layer.x;
    const y = patch.y ?? layer.y;
    const w = patch.w ?? layer.w;
    const h = patch.h ?? layer.h;
    if (w < 2 || h < 2) throw new DesignError('invalid-argument', '图形最小 2×2 格');
    if (x < 0 || y < 0 || x + w > canvas.cols || y + h > canvas.rows) {
      throw new DesignError('out-of-bounds', '图形超出画布');
    }
    layer.x = x;
    layer.y = y;
    layer.w = w;
    layer.h = h;
  }
  const kind = patch.kind ?? layer.kind;
  const variant = patch.variant ?? layer.variant;
  if (kind === 'triangle' && variant !== 'single' && variant !== 'ascii') {
    throw new DesignError('invalid-argument', '三角形只支持 single 或 ascii 描边');
  }
  layer.kind = kind;
  layer.variant = variant;
  if (patch.frame !== undefined) {
    layer.frame = patch.frame === null ? null : attrStyleOfInput(patch.frame);
  }
  if (patch.fill !== undefined) {
    layer.fill = patch.fill === null ? null : cellStyleOfInput(patch.fill);
  }
};

const applyLinePatch = (layer: LineLayer, patch: LayerPatchInput, canvas: CanvasDoc) => {
  rejectFields(
    patch,
    ['x', 'y', 'w', 'h', 'text', 'align', 'wrap', 'art', 'kind', 'variant', 'frame', 'fill'],
    '线',
  );
  if (patch.points !== undefined) {
    if (layer.kind === 'bezier' && patch.points.length !== 3) {
      throw new DesignError('invalid-argument', '贝塞尔曲线必须提供起点、控制点与终点');
    }
    for (const point of patch.points) assertPoint(canvas, point.x, point.y);
    const geometry = normalizeLinePoints(patch.points);
    if (linePathCells(layer.kind, geometry.points).length < 2) {
      throw new DesignError('invalid-argument', '线至少需要 2 格');
    }
    layer.x = geometry.x;
    layer.y = geometry.y;
    layer.w = geometry.w;
    layer.h = geometry.h;
    layer.points = geometry.points;
  }
  if (patch.style !== undefined) {
    const style = cellStyleOfInput(patch.style);
    if (!style.ch) style.ch = LINE_FALLBACK_CHAR;
    layer.style = style;
  }
};

const applyPatch = (layer: Layer, patch: LayerPatchInput, canvas: CanvasDoc) => {
  if (patch.name !== undefined) layer.name = patch.name;
  if (patch.visible !== undefined) layer.visible = patch.visible;
  if (patch.locked !== undefined) layer.locked = patch.locked;

  switch (layer.type) {
    case 'raster':
      rejectFields(
        patch,
        ['x', 'y', 'w', 'h', 'text', 'align', 'wrap', 'style', 'art', 'kind', 'variant', 'frame', 'fill', 'points'],
        '栅格',
      );
      break;
    case 'group':
      rejectFields(
        patch,
        ['x', 'y', 'w', 'h', 'text', 'align', 'wrap', 'style', 'art', 'kind', 'variant', 'frame', 'fill', 'points'],
        '组',
      );
      break;
    case 'text':
      applyTextPatch(layer, patch, canvas);
      break;
    case 'shape':
      applyShapePatch(layer, patch, canvas);
      break;
    case 'line':
      applyLinePatch(layer, patch, canvas);
      break;
  }
};

const groupParentLayers = (canvas: CanvasDoc, parentId: string | null): Layer[] =>
  scopeOf(canvas, parentId).layers;

export const layerMethods = [
  defineMethod(
    'layer.get',
    '读取单个图层的完整信息：全项目按 id 查找，线的 points 为绝对坐标',
    layerGetSchema,
    (ctx, input): LayerDetail => projectLayerDetail(requireLayer(ctx.project(), input.id)),
  ),

  defineMethod(
    'layer.create',
    '批量创建图层；canvasId 传 null 取活动画布，不切换画布',
    layerCreateSchema,
    (ctx, input): CreatedLayer[] => {
      assertLimit(input.specs.length, LIMITS.createLayers, 'layer.create');
      const project = ctx.project();
      const canvas = requireCanvas(project, input.canvasId ?? activeCanvasOf(project).id);
      const created: CreatedLayer[] = [];
      ctx.write((draft) => {
        const draftCanvas = requireCanvas(draft, canvas.id);
        for (const spec of input.specs) {
          const scope = scopeOf(draftCanvas, spec.parentId ?? null);
          assertParentWritable(draftCanvas, scope.parent);
          const layer = buildLayer(spec, draftCanvas, scope);
          scope.layers.push(layer);
          created.push({
            id: layer.id,
            type: layer.type,
            name: layer.name,
            bounds: layerBounds(layer, draftCanvas.fontSize),
          });
        }
      });
      return created;
    },
  ),

  defineMethod(
    'layer.update',
    '批量修改图层；样式、边框与填充按整份替换，art 传 null 转回终端字',
    layerUpdateSchema,
    (ctx, input): LayerDetail[] => {
      assertLimit(input.patches.length, LIMITS.updateLayers, 'layer.update');
      ctx.write((draft) => {
        for (const patch of input.patches) {
          const found = requireLayer(draft, patch.id);
          assertWritable(found.canvas, found.location.layer);
          applyPatch(found.location.layer, patch, found.canvas);
        }
      });
      return input.patches.map((patch) => projectLayerDetail(requireLayer(ctx.project(), patch.id)));
    },
  ),

  defineMethod(
    'layer.delete',
    '批量删除图层；删组会删整个子树，空组与单子组按现有规则清理',
    layerDeleteSchema,
    (ctx, input): void => {
      assertLimit(input.ids.length, LIMITS.updateLayers, 'layer.delete');
      ctx.write((draft) => {
        for (const id of input.ids) {
          const found = requireLayer(draft, id);
          assertWritable(found.canvas, found.location.layer);
        }
        for (const canvas of draft.canvases) {
          const ids = new Set(input.ids.filter((id) => findLocationInCanvas(canvas, id)));
          if (ids.size) canvas.layers = normalizeGroups(removeLayers(canvas.layers, ids));
        }
      });
    },
  ),

  defineMethod(
    'layer.move',
    '移动图层到指定父容器与位置；index 从 0 起，缺省追加到顶层',
    layerMoveSchema,
    (ctx, input): void => {
      const found = requireLayer(ctx.project(), input.id);
      assertWritable(found.canvas, found.location.layer);
      const { parentId } = input.target;
      if (parentId !== null) {
        if (parentId === input.id) {
          throw new DesignError('group-cycle', '不能把组移进自己');
        }
        if (found.location.layer.type === 'group'
          && isDescendantOf(found.location.layer, parentId)) {
          throw new DesignError('group-cycle', '不能把组移进自己的子树');
        }
      }
      ctx.write((draft) => {
        const target = requireLayer(draft, input.id);
        const canvas = target.canvas;
        const scope = scopeOf(canvas, parentId);
        assertParentWritable(canvas, scope.parent);
        target.location.siblings.splice(target.location.index, 1);
        const index = input.target.index === undefined
          ? scope.layers.length
          : clamp(input.target.index, 0, scope.layers.length);
        scope.layers.splice(index, 0, target.location.layer);
      });
    },
  ),

  defineMethod(
    'layer.translate',
    '平移图层或其子树，结果夹在画布内',
    layerTranslateSchema,
    (ctx, input): void => {
      const ids = [...new Set(input.ids)];
      assertLimit(ids.length, LIMITS.updateLayers, 'layer.translate');
      const project = ctx.project();
      const groups = new Map<string, { canvas: CanvasDoc; ids: string[] }>();
      for (const id of ids) {
        const found = requireLayer(project, id);
        assertWritable(found.canvas, found.location.layer);
        const group = groups.get(found.canvas.id) ?? { canvas: found.canvas, ids: [] };
        group.ids.push(id);
        groups.set(found.canvas.id, group);
      }
      ctx.write((draft) => {
        for (const group of groups.values()) {
          const canvas = requireCanvas(draft, group.canvas.id);
          const layers = topmostSelection(canvas, group.ids).map((location) => location.layer);
          const bounds = unionRect(layers.map((layer) => layerBounds(layer, canvas.fontSize)));
          if (!bounds) continue;
          const dx = clamp(input.dx, -bounds.x, canvas.cols - (bounds.x + bounds.w));
          const dy = clamp(input.dy, -bounds.y, canvas.rows - (bounds.y + bounds.h));
          if (!dx && !dy) continue;
          for (const layer of layers) offsetLayer(layer, dx, dy);
        }
      });
    },
  ),

  defineMethod(
    'layer.group',
    '把同一父容器下的多个图层合成组，至少 2 层；锁定图层也可组合',
    layerGroupSchema,
    (ctx, input): LayerNode => {
      const ids = [...new Set(input.ids)];
      if (ids.length < 2) {
        throw new DesignError('invalid-argument', '组合至少需要两个图层');
      }
      assertLimit(ids.length, LIMITS.updateLayers, 'layer.group');
      const project = ctx.project();
      const founds = ids.map((id) => requireLayer(project, id));
      const canvasId = founds[0].canvas.id;
      if (founds.some((found) => found.canvas.id !== canvasId)) {
        throw new DesignError('invalid-argument', '组合的图层必须在同一画布');
      }
      const parentIds = new Set(founds.map((found) => found.location.parent?.id ?? null));
      if (parentIds.size !== 1) {
        throw new DesignError('invalid-argument', '组合的图层必须同一父容器');
      }
      const canvas = founds[0].canvas;
      const parentId = founds[0].location.parent?.id ?? null;
      assertParentWritable(canvas, founds[0].location.parent);
      const order = paintIndex(canvas.layers);
      const sorted = [...founds].sort(
        (a, b) => (order.get(a.location.layer.id) ?? 0) - (order.get(b.location.layer.id) ?? 0),
      );
      const name = input.name ?? `组合 ${countGroups(canvas.layers) + 1}`;
      const group = newGroup(name, []);
      ctx.write((draft) => {
        const draftCanvas = requireCanvas(draft, canvasId);
        const parentLayers = groupParentLayers(draftCanvas, parentId);
        const layers = sorted.map((found) => requireLayer(draft, found.location.layer.id).location.layer);
        const ids = new Set(layers.map((layer) => layer.id));
        const topIndex = parentLayers.findIndex((layer) => layer.id === layers[layers.length - 1].id);
        const removedBelow = parentLayers
          .slice(0, Math.max(0, topIndex))
          .filter((layer) => ids.has(layer.id)).length;
        const insertAt = Math.max(0, topIndex - removedBelow);
        const kept = parentLayers.filter((layer) => !ids.has(layer.id));
        parentLayers.length = 0;
        parentLayers.push(...kept);
        group.children = layers;
        parentLayers.splice(Math.min(insertAt, parentLayers.length), 0, group);
      });
      return layerNode(group, canvas.fontSize, parentId);
    },
  ),

  defineMethod(
    'layer.ungroup',
    '解散组，子层回到原位置并保持顺序',
    layerUngroupSchema,
    (ctx, input): string[] => {
      const found = requireLayer(ctx.project(), input.id);
      if (found.location.layer.type !== 'group') {
        throw new DesignError('layer-type', '该图层不是组');
      }
      assertWritable(found.canvas, found.location.layer);
      const childIds = found.location.layer.children.map((child) => child.id);
      ctx.write((draft) => {
        const target = requireLayer(draft, input.id);
        const group = target.location.layer;
        if (group.type !== 'group') return;
        target.location.siblings.splice(target.location.index, 1, ...group.children);
        target.canvas.layers = normalizeGroups(target.canvas.layers);
      });
      return childIds.filter((id) => Boolean(findLayerInProject(ctx.project(), id)));
    },
  ),

  defineMethod(
    'layer.duplicate',
    '深拷贝图层并换新 id；offset 缺省 (1,1)',
    layerDuplicateSchema,
    (ctx, input): IdBoundsResult => {
      const found = requireLayer(ctx.project(), input.id);
      assertWritable(found.canvas, found.location.layer);
      const offset = input.offset ?? { x: 1, y: 1 };
      let id = '';
      ctx.write((draft) => {
        const target = requireLayer(draft, input.id);
        const copy = cloneWithNewIds(target.location.layer);
        copy.name = `${target.location.layer.name} 副本`;
        offsetLayer(copy, offset.x, offset.y);
        target.location.siblings.splice(target.location.index + 1, 0, copy);
        id = copy.id;
      });
      const created = requireLayer(ctx.project(), id);
      return {
        id,
        bounds: layerBounds(created.location.layer, created.canvas.fontSize),
      };
    },
  ),

  defineMethod(
    'layer.rasterize',
    '把文本、图形或线烘焙成栅格图层；组不支持，需先解组',
    layerRasterizeSchema,
    (ctx, input): IdBoundsResult => {
      const found = requireLayer(ctx.project(), input.id);
      const layer = found.location.layer;
      if (layer.type === 'group') {
        throw new DesignError('layer-type', '组不支持栅格化，请先解组');
      }
      if (layer.type === 'raster') {
        return { id: layer.id, bounds: layerBounds(layer, found.canvas.fontSize) };
      }
      assertWritable(found.canvas, layer);
      ctx.write((draft) => {
        const target = requireLayer(draft, input.id);
        const source = target.location.layer;
        if (source.type === 'group' || source.type === 'raster') return;
        const raster: RasterLayer = {
          id: source.id,
          name: source.name,
          visible: source.visible,
          locked: source.locked,
          type: 'raster',
          cells: rasterizeLayer(source, target.canvas, target.canvas.fontSize),
        };
        target.location.siblings[target.location.index] = raster;
      });
      const baked = requireLayer(ctx.project(), input.id);
      return {
        id: input.id,
        bounds: layerBounds(baked.location.layer, baked.canvas.fontSize),
      };
    },
  ),

  defineMethod(
    'layer.merge',
    '合并同一父容器下可见、未锁定的栅格图层，至少 2 层',
    layerMergeSchema,
    (ctx, input): IdBoundsResult => {
      assertLimit(input.ids.length, LIMITS.updateLayers, 'layer.merge');
      const project = ctx.project();
      const founds = input.ids.map((id) => requireLayer(project, id));
      const canvasId = founds[0].canvas.id;
      const parentId = founds[0].location.parent?.id ?? null;
      for (const found of founds) {
        if (found.canvas.id !== canvasId) {
          throw new DesignError('invalid-argument', '合并的图层必须在同一画布');
        }
        if ((found.location.parent?.id ?? null) !== parentId) {
          throw new DesignError('invalid-argument', '合并要求同一层级');
        }
        if (found.location.layer.type !== 'raster') {
          throw new DesignError('layer-type', '只有栅格图层可以合并');
        }
        assertWritable(found.canvas, found.location.layer);
        if (!isVisible(found.canvas, found.location.layer.id)) {
          throw new DesignError('invalid-argument', '隐藏的图层不能合并');
        }
      }
      const merged = newRaster('合并图层');
      ctx.write((draft) => {
        const draftCanvas = requireCanvas(draft, canvasId);
        const layers = founds.map((found) => {
          const target = requireLayer(draft, found.location.layer.id);
          return target.location;
        });
        const order = paintIndex(draftCanvas.layers);
        const sorted = [...layers].sort(
          (a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0),
        );
        const cells: Record<string, CellStyle> = {};
        for (const location of sorted) {
          if (location.layer.type !== 'raster') continue;
          for (const [key, cell] of Object.entries(location.layer.cells)) {
            if (isBlankStyle(cell)) continue;
            cells[key] = mergeStyle(cells[key] ?? {}, cell);
          }
        }
        merged.cells = cells;
        merged.visible = sorted.some((location) => location.layer.visible);
        const parentLayers = groupParentLayers(draftCanvas, parentId);
        const removeSet = new Set(input.ids);
        const top = sorted[sorted.length - 1];
        const topIndex = parentLayers.findIndex((layer) => layer.id === top.layer.id);
        const removedBelow = parentLayers
          .slice(0, Math.max(0, topIndex))
          .filter((layer) => removeSet.has(layer.id)).length;
        const insertAt = Math.max(0, topIndex - removedBelow);
        const kept = parentLayers.filter((layer) => !removeSet.has(layer.id));
        parentLayers.length = 0;
        parentLayers.push(...kept);
        parentLayers.splice(Math.min(insertAt, parentLayers.length), 0, merged);
      });
      return {
        id: merged.id,
        bounds: layerBounds(merged, requireCanvas(ctx.project(), canvasId).fontSize),
      };
    },
  ),
];
