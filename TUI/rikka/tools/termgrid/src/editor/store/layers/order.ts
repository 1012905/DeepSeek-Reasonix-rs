import { findLocationInCanvas, isDescendantOf, isLocked, normalizeGroups } from '../../model/tree';
import { activeCanvasOf } from '../selectors';
import type { Runtime } from '../runtime';
import type { EditorSlice } from '../types';
import type { LayerOrderKeys } from './keys';

// 图层层级：逐级移动、拖拽落点、置顶与置底
export const createLayerOrder = (rt: Runtime): EditorSlice<LayerOrderKeys> => {
  const { set, get, mark, setStatus } = rt;

  return {
    moveLayerOrder: (id, dir) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      if (isLocked(canvas, id)) {
        setStatus('锁定的图层不能调整层级');
        return;
      }
      const target = location.index + dir;
      if (target < 0 || target >= location.siblings.length) return;
      get().begin();
      const [layer] = location.siblings.splice(location.index, 1);
      location.siblings.splice(target, 0, layer);
      set({ groupPath: location.path });
      get().commit();
      mark();
    },

    reorderLayer: (dragId, targetId, position) => {
      if (dragId === targetId) return;
      const canvas = activeCanvasOf(get().project);
      const drag = findLocationInCanvas(canvas, dragId);
      if (!drag) return;
      if (isLocked(canvas, dragId)) {
        setStatus('锁定的图层不能调整层级');
        return;
      }
      if (isDescendantOf(drag.layer, targetId)) {
        setStatus('不能把组拖进自己');
        return;
      }
      const targetAtDrop = findLocationInCanvas(canvas, targetId);
      const destination = targetAtDrop
        ? (position === 'inside' && targetAtDrop.layer.type === 'group' ? targetAtDrop.layer : targetAtDrop.parent)
        : null;
      if (destination && isLocked(canvas, destination.id)) {
        setStatus('不能把图层拖进锁定组');
        return;
      }
      get().begin();
      drag.siblings.splice(drag.index, 1);
      const target = findLocationInCanvas(canvas, targetId);
      if (!target) {
        canvas.layers.push(drag.layer);
      } else if (position === 'inside' && target.layer.type === 'group') {
        target.layer.children.push(drag.layer);
      } else if (position === 'inside') {
        target.siblings.splice(target.index, 0, drag.layer);
      } else {
        target.siblings.splice(position === 'above' ? target.index + 1 : target.index, 0, drag.layer);
      }
      canvas.layers = normalizeGroups(canvas.layers);
      const location = findLocationInCanvas(canvas, drag.layer.id);
      set({
        selectedIds: [drag.layer.id],
        activeLayerId: drag.layer.id,
        groupPath: location?.path ?? [],
        region: null,
        expandedGroupIds: position === 'inside' && location?.path
          ? Array.from(new Set([...get().expandedGroupIds, ...location.path]))
          : get().expandedGroupIds,
      });
      get().commit();
      mark();
    },

    bringToFront: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      if (isLocked(canvas, id)) {
        setStatus('锁定的图层不能调整层级');
        return;
      }
      if (location.index === location.siblings.length - 1) return;
      get().begin();
      const [layer] = location.siblings.splice(location.index, 1);
      location.siblings.push(layer);
      set({ groupPath: location.path });
      get().commit();
      mark();
    },

    sendToBack: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location) return;
      if (isLocked(canvas, id)) {
        setStatus('锁定的图层不能调整层级');
        return;
      }
      if (location.index === 0) return;
      get().begin();
      const [layer] = location.siblings.splice(location.index, 1);
      location.siblings.unshift(layer);
      set({ groupPath: location.path });
      get().commit();
      mark();
    },
  };
};
