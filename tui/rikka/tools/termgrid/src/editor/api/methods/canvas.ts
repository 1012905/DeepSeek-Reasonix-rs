import type { CanvasDoc, ColorRef } from '../../../types';
import { clamp } from '../../../core/geometry';
import { THEMES } from '../../../themes';
import { uid } from '../../store/runtime';
import { activeCanvasOf } from '../../store/selectors';
import { DesignError, colorRefOfInput, requireCanvas } from '../core';
import { defineMethod } from '../define';
import {
  canvasCreateSchema,
  canvasGetSchema,
  canvasIdSchema,
  canvasUpdateSchema,
  emptySchema,
} from '../schema';
import { canvasDetail, canvasSummary } from '../serialize';
import { LIMITS } from '../types';
import type { CanvasDetail, CanvasSummary } from '../types';

const requireTheme = (id: string) => {
  if (!THEMES.some((theme) => theme.id === id)) {
    throw new DesignError('theme-not-found', `主题 ${id} 不存在`);
  }
  return id;
};

const defaultFgOf = (input: { defaultFg?: ReturnType<typeof colorRefOfInput> | null }): ColorRef | undefined => {
  if (input.defaultFg === null) return undefined;
  return input.defaultFg;
};

export const canvasMethods = [
  defineMethod(
    'canvas.list',
    '列出所有画布的摘要',
    emptySchema,
    (ctx): CanvasSummary[] => ctx.project().canvases.map(canvasSummary),
  ),

  defineMethod(
    'canvas.get',
    '读取画布详情；不传 id 时取活动画布，含图层树摘要',
    canvasGetSchema,
    (ctx, input): CanvasDetail => {
      const project = ctx.project();
      const canvas = requireCanvas(project, input.id ?? activeCanvasOf(project).id);
      return canvasDetail(canvas);
    },
  ),

  defineMethod(
    'canvas.create',
    '新建画布；尺寸与字号超出范围时夹到边界，主题与默认前景缺省继承活动画布',
    canvasCreateSchema,
    (ctx, input): CanvasSummary => {
      const project = ctx.project();
      const source = activeCanvasOf(project);
      const theme = requireTheme(input.theme ?? source.theme);
      const canvas: CanvasDoc = {
        id: uid(),
        name: input.name ?? `画布 ${project.canvases.length + 1}`,
        cols: clamp(input.cols ?? 120, ...LIMITS.cols),
        rows: clamp(input.rows ?? 30, ...LIMITS.rows),
        fontSize: clamp(input.fontSize ?? 16, ...LIMITS.fontSize),
        theme,
        layers: [],
      };
      if (input.defaultFg !== undefined) canvas.defaultFg = colorRefOfInput(input.defaultFg);
      else if (source.defaultFg) canvas.defaultFg = source.defaultFg;

      const activate = input.activate ?? true;
      ctx.write((draft) => {
        draft.canvases.push(canvas);
        if (activate) draft.activeCanvasId = canvas.id;
      });
      if (activate) {
        ctx.host.setSelection({
          canvasId: canvas.id,
          layerIds: [],
          activeLayerId: null,
          region: null,
          groupPath: [],
        });
      }
      return canvasSummary(canvas);
    },
  ),

  defineMethod(
    'canvas.update',
    '修改画布名称、尺寸、字号、主题或默认前景；defaultFg 传 null 清除覆盖',
    canvasUpdateSchema,
    (ctx, input): CanvasSummary => {
      const project = ctx.project();
      const canvas = requireCanvas(project, input.id);
      const theme = input.theme === undefined ? canvas.theme : requireTheme(input.theme);
      const defaultFg = defaultFgOf(
        input.defaultFg === undefined
          ? { defaultFg: canvas.defaultFg }
          : { defaultFg: input.defaultFg === null ? null : colorRefOfInput(input.defaultFg) },
      );
      const wasActive = project.activeCanvasId === input.id;
      ctx.write((draft) => {
        const target = requireCanvas(draft, input.id);
        if (input.name !== undefined) target.name = input.name;
        if (input.cols !== undefined) target.cols = clamp(input.cols, ...LIMITS.cols);
        if (input.rows !== undefined) target.rows = clamp(input.rows, ...LIMITS.rows);
        if (input.fontSize !== undefined) target.fontSize = clamp(input.fontSize, ...LIMITS.fontSize);
        if (input.theme !== undefined) target.theme = theme;
        if (input.defaultFg !== undefined) {
          if (defaultFg) target.defaultFg = defaultFg;
          else delete target.defaultFg;
        }
      });
      if (wasActive) {
        const state = ctx.host.state();
        const target = requireCanvas(state.project, input.id);
        const region = state.region;
        if (region && (region.x + region.w > target.cols || region.y + region.h > target.rows)) {
          ctx.host.setSelection({
            canvasId: target.id,
            layerIds: state.selectedIds,
            activeLayerId: state.activeLayerId,
            region: null,
            groupPath: state.groupPath,
          });
        }
      }
      return canvasSummary(requireCanvas(ctx.project(), input.id));
    },
  ),

  defineMethod(
    'canvas.delete',
    '删除画布；至少保留一块',
    canvasIdSchema,
    (ctx, input): void => {
      const project = ctx.project();
      requireCanvas(project, input.id);
      if (project.canvases.length <= 1) {
        throw new DesignError('canvas-last', '至少保留一块画布');
      }
      const wasActive = project.activeCanvasId === input.id;
      ctx.write((draft) => {
        const index = draft.canvases.findIndex((canvas) => canvas.id === input.id);
        draft.canvases = draft.canvases.filter((canvas) => canvas.id !== input.id);
        if (draft.activeCanvasId === input.id) {
          const next = draft.canvases[Math.max(0, index - 1)];
          draft.activeCanvasId = next.id;
        }
      });
      if (wasActive) {
        const next = requireCanvas(ctx.project(), ctx.project().activeCanvasId);
        ctx.host.setSelection({
          canvasId: next.id,
          layerIds: [],
          activeLayerId: next.layers[next.layers.length - 1]?.id ?? null,
          region: null,
          groupPath: [],
        });
      }
    },
  ),

  defineMethod(
    'canvas.activate',
    '切换活动画布；只改界面状态，不进撤销',
    canvasIdSchema,
    (ctx, input): CanvasSummary => {
      const project = ctx.project();
      const canvas = requireCanvas(project, input.id);
      if (project.activeCanvasId === input.id) return canvasSummary(canvas);
      ctx.host.setActiveCanvas(input.id);
      ctx.host.setSelection({
        canvasId: input.id,
        layerIds: [],
        activeLayerId: canvas.layers[canvas.layers.length - 1]?.id ?? null,
        region: null,
        groupPath: [],
      });
      return canvasSummary(canvas);
    },
  ),
];
