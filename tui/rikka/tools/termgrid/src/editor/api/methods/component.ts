import type { ComponentDef, GroupLayer } from '../../../types';
import { clamp } from '../../../core/geometry';
import { layerBounds } from '../../../core/composite';
import { findLocationInCanvas, isLocked, paintIndex, topmostSelection } from '../../model/tree';
import { activeCanvasOf } from '../../store/selectors';
import { cloneWithNewIds, newGroup, offsetLayer, uid } from '../../store/runtime';
import { DesignError, assertLimit, requireCanvas } from '../core';
import { defineMethod } from '../define';
import {
  componentIdSchema,
  componentInsertSchema,
  componentSaveSchema,
  emptySchema,
} from '../schema';
import { componentSummary } from '../serialize';
import { LIMITS } from '../types';
import type { ComponentSummary, IdBoundsResult } from '../types';

export const componentMethods = [
  defineMethod(
    'component.list',
    '列出项目组件库',
    emptySchema,
    (ctx): ComponentSummary[] => {
      const project = ctx.project();
      const canvas = activeCanvasOf(project);
      return project.components.map((def) => componentSummary(def, canvas.fontSize));
    },
  ),

  defineMethod(
    'component.save',
    '把画布上的图层存成项目级组件；保存深拷贝，源图层不变',
    componentSaveSchema,
    (ctx, input): ComponentSummary => {
      assertLimit(input.layerIds.length, LIMITS.componentLayers, 'component.save');
      const project = ctx.project();
      const canvas = requireCanvas(project, input.canvasId ?? activeCanvasOf(project).id);
      for (const id of input.layerIds) {
        if (!findLocationInCanvas(canvas, id)) {
          throw new DesignError('layer-not-found', `图层 ${id} 不在该画布内`);
        }
      }
      const targets = topmostSelection(canvas, input.layerIds);
      if (!targets.length) {
        throw new DesignError('layer-not-found', '没有可保存的图层');
      }
      const order = paintIndex(canvas.layers);
      const selected = targets
        .sort((a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0))
        .map((location) => location.layer);
      const label = input.name ?? `组件 ${project.components.length + 1}`;
      const group: GroupLayer = selected.length === 1 && selected[0].type === 'group'
        ? cloneWithNewIds(selected[0])
        : newGroup(label, selected.map((layer) => cloneWithNewIds(layer)));
      group.name = label;
      group.visible = true;
      group.locked = false;
      if (!group.children.length) {
        throw new DesignError('invalid-argument', '组件不能为空');
      }
      const def: ComponentDef = { id: uid(), name: label, group };
      ctx.write((draft) => {
        draft.components.push(def);
      });
      return componentSummary(def, canvas.fontSize);
    },
  ),

  defineMethod(
    'component.insert',
    '插入组件为普通组；缺省在目标容器居中，不激活画布',
    componentInsertSchema,
    (ctx, input): IdBoundsResult => {
      const project = ctx.project();
      const def = project.components.find((item) => item.id === input.id);
      if (!def) throw new DesignError('component-not-found', `组件 ${input.id} 不存在`);
      const canvas = requireCanvas(project, input.canvasId ?? activeCanvasOf(project).id);
      const parentId = input.parentId ?? null;
      let parent: GroupLayer | null = null;
      if (parentId !== null) {
        const found = findLocationInCanvas(canvas, parentId);
        if (!found || found.layer.type !== 'group') {
          throw new DesignError('parent-not-found', `父组 ${parentId} 不存在`);
        }
        if (isLocked(canvas, parentId)) {
          throw new DesignError('parent-locked', `父组 ${found.layer.name} 已锁定`);
        }
        parent = found.layer;
      }
      const bounds = layerBounds(def.group, canvas.fontSize);
      const area = parent
        ? layerBounds(parent, canvas.fontSize)
        : { x: 0, y: 0, w: canvas.cols, h: canvas.rows };
      const maxX = Math.max(0, canvas.cols - bounds.w);
      const maxY = Math.max(0, canvas.rows - bounds.h);
      const x = clamp(
        input.x ?? Math.round(area.x + (area.w - bounds.w) / 2),
        0,
        maxX,
      );
      const y = clamp(
        input.y ?? Math.round(area.y + (area.h - bounds.h) / 2),
        0,
        maxY,
      );
      const group = cloneWithNewIds(def.group);
      group.name = def.name;
      group.visible = true;
      group.locked = false;
      offsetLayer(group, x - bounds.x, y - bounds.y);
      ctx.write((draft) => {
        const draftCanvas = requireCanvas(draft, canvas.id);
        if (parentId === null) {
          draftCanvas.layers.push(group);
          return;
        }
        const found = findLocationInCanvas(draftCanvas, parentId);
        if (found && found.layer.type === 'group') found.layer.children.push(group);
      });
      return { id: group.id, bounds: layerBounds(group, canvas.fontSize) };
    },
  ),

  defineMethod(
    'component.delete',
    '删除组件定义；已插入的组不受影响',
    componentIdSchema,
    (ctx, input): void => {
      const exists = ctx.project().components.some((item) => item.id === input.id);
      if (!exists) throw new DesignError('component-not-found', `组件 ${input.id} 不存在`);
      ctx.write((draft) => {
        draft.components = draft.components.filter((item) => item.id !== input.id);
      });
    },
  ),
];
