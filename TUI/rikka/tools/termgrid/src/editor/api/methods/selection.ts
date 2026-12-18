import { activeCanvasOf } from '../../store/selectors';
import { commonPath, findLocationInCanvas } from '../../model/tree';
import { DesignError, requireCanvas, selectionOf } from '../core';
import { defineMethod } from '../define';
import { emptySchema, selectionSetSchema } from '../schema';
import type { Selection } from '../types';

export const selectionMethods = [
  defineMethod(
    'selection.get',
    '读取当前选择：画布、图层、活动图层与区域',
    emptySchema,
    (ctx): Selection => selectionOf(ctx.host.state()),
  ),

  defineMethod(
    'selection.set',
    '设置选择；layerIds 与 region 互斥，切换画布只改界面状态，不进撤销',
    selectionSetSchema,
    (ctx, input): Selection => {
      const project = ctx.project();
      const canvasId = input.canvasId ?? activeCanvasOf(project).id;
      const canvas = requireCanvas(project, canvasId);
      const hasLayerIds = input.layerIds !== undefined;
      const hasRegion = input.region !== undefined && input.region !== null;
      if (hasLayerIds && hasRegion) {
        throw new DesignError('invalid-argument', 'layerIds 与 region 只能设置一个');
      }
      const layerIds = input.layerIds ?? [];
      for (const id of layerIds) {
        if (!findLocationInCanvas(canvas, id)) {
          throw new DesignError('layer-not-found', `图层 ${id} 不在该画布内`);
        }
      }
      const activeLayerId = input.activeLayerId !== undefined
        ? input.activeLayerId
        : layerIds[layerIds.length - 1] ?? null;
      if (activeLayerId !== null && !layerIds.includes(activeLayerId)) {
        throw new DesignError('invalid-argument', 'activeLayerId 必须包含在 layerIds 中');
      }
      const region = input.region ?? null;
      if (region) {
        if (region.w < 0 || region.h < 0
          || region.x < 0 || region.y < 0
          || region.x + region.w > canvas.cols
          || region.y + region.h > canvas.rows) {
          throw new DesignError('out-of-bounds', '区域选区超出画布');
        }
      }

      const state = ctx.host.state();
      if (canvasId !== project.activeCanvasId) {
        ctx.host.setActiveCanvas(canvasId);
      }
      const locations = hasLayerIds
        ? layerIds.map((id) => findLocationInCanvas(canvas, id)?.path ?? [])
        : [];
      let groupPath: string[];
      if (hasLayerIds) groupPath = commonPath(locations);
      else if (canvasId === project.activeCanvasId) groupPath = state.groupPath;
      else groupPath = [];
      ctx.host.setSelection({ canvasId, layerIds, activeLayerId, region, groupPath });
      return { canvasId, layerIds, activeLayerId, region };
    },
  ),
];
