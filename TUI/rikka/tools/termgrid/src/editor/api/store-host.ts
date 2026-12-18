import type { StoreApi } from 'zustand';

import type { ProjectDoc } from '../../types';
import { findLayer, prunePath } from '../model/tree';
import { activeCanvasOf } from '../store/selectors';
import type { EditorStore } from '../store/types';
import type { DesignHost } from './core';

export interface StoreDesignHostOptions {
  writeImage?: DesignHost['writeImage'];
}

/** 把编辑器 store 接到 Design API：写文档、同步 UI 状态与控制撤销边界 */
export const createStoreDesignHost = (
  store: StoreApi<EditorStore>,
  options: StoreDesignHostOptions = {},
): DesignHost => {
  const get = () => store.getState();

  return {
    state: get,

    setProject: (project: ProjectDoc) => {
      const state = get();
      const canvas = activeCanvasOf(project);
      const selectedIds = state.selectedIds.filter((id) => findLayer(canvas.layers, id) !== null);
      // 编辑器允许「有当前图层、无选中图层」（切画布、区域选区）；只校验图层是否还在
      const activeLayerId = state.activeLayerId && findLayer(canvas.layers, state.activeLayerId)
        ? state.activeLayerId
        : selectedIds[selectedIds.length - 1] ?? null;
      const editingTextId = state.editingTextId && findLayer(canvas.layers, state.editingTextId)
        ? state.editingTextId
        : null;
      const hoverLayerId = state.hoverLayerId && findLayer(canvas.layers, state.hoverLayerId)
        ? state.hoverLayerId
        : null;
      store.setState({
        project,
        selectedIds,
        activeLayerId,
        groupPath: prunePath(canvas, state.groupPath),
        editingTextId,
        hoverLayerId,
      });
    },

    // 活动画布是界面状态：store 的动作会同步未提交事务快照，撤销内容时不跟着换画布
    setActiveCanvas: (canvasId) => {
      get().setActiveCanvas(canvasId);
    },

    setSelection: (patch) => {
      store.setState({
        selectedIds: patch.layerIds,
        activeLayerId: patch.activeLayerId,
        region: patch.region,
        groupPath: patch.groupPath,
      });
    },

    begin: () => get().begin(),
    commit: () => get().commit(),
    mark: (area) => get().mark(area),

    ...(options.writeImage ? { writeImage: options.writeImage } : {}),
  };
};
