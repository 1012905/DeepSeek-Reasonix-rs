import type { ComponentDef, GroupLayer } from '../../types';
import { clamp } from '../../core/geometry';
import { layerBounds } from '../../core/composite';
import { contextOf, isLocked, paintIndex, topmostSelection } from '../model/tree';
import { activeCanvasOf, fontSizeOf } from './selectors';
import { cloneWithNewIds, newGroup, offsetLayer, uid, type Runtime } from './runtime';
import type { EditorSlice } from './types';

type ComponentKeys =
  | 'createComponentFromSelection'
  | 'insertComponent'
  | 'deleteComponent';

// 组件库：把选中的图层或组存成组合，插入时克隆成普通组
export const createComponentActions = (rt: Runtime): EditorSlice<ComponentKeys> => {
  const { set, get, mark, setStatus } = rt;
  return {
    createComponentFromSelection: (name) => {
      const canvas = activeCanvasOf(get().project);
      const targets = topmostSelection(canvas, get().selectedIds);
      if (!targets.length) {
        setStatus('先选中要保存的图层或组');
        return;
      }
      // 画布级选择：祖先与后代同时选中时只取最外层，按叠放顺序入组件
      const order = paintIndex(canvas.layers);
      const selected = targets
        .sort((a, b) => (order.get(a.layer.id) ?? 0) - (order.get(b.layer.id) ?? 0))
        .map((location) => location.layer);
      const label = name.trim() || `组件 ${get().project.components.length + 1}`;
      const group: GroupLayer = selected.length === 1 && selected[0].type === 'group'
        ? cloneWithNewIds(selected[0])
        : newGroup(label, selected.map((layer) => cloneWithNewIds(layer)));
      group.name = label;
      group.visible = true;
      group.locked = false;
      if (!group.children.length) {
        setStatus('选中的组没有成员');
        return;
      }
      const def: ComponentDef = { id: uid(), name: label, group };

      get().begin();
      get().project.components.push(def);
      get().commit();
      mark();
      setStatus(`已存为组件 ${label} · ${group.children.length} 个成员`);
    },

    insertComponent: (defId) => {
      const def = get().project.components.find((item) => item.id === defId);
      if (!def) {
        setStatus('组件不存在');
        return;
      }
      const canvas = activeCanvasOf(get().project);
      const context = contextOf(canvas, get().groupPath);
      if (context.group && isLocked(canvas, context.group.id)) {
        setStatus('当前组已锁定');
        return;
      }
      const fontSize = fontSizeOf(get().project);
      const bounds = layerBounds(def.group, fontSize);
      const area = context.group
        ? layerBounds(context.group, fontSize)
        : { x: 0, y: 0, w: canvas.cols, h: canvas.rows };
      const targetX = clamp(
        Math.round(area.x + (area.w - bounds.w) / 2),
        0,
        Math.max(0, canvas.cols - bounds.w),
      );
      const targetY = clamp(
        Math.round(area.y + (area.h - bounds.h) / 2),
        0,
        Math.max(0, canvas.rows - bounds.h),
      );
      const group = cloneWithNewIds(def.group);
      group.name = def.name;
      group.visible = true;
      group.locked = false;
      offsetLayer(group, targetX - bounds.x, targetY - bounds.y);

      get().begin();
      context.layers.push(group);
      set({
        selectedIds: [group.id],
        activeLayerId: group.id,
        groupPath: context.path,
        region: null,
        tool: 'select',
        editingTextId: null,
      });
      get().commit();
      mark();
      setStatus(`已插入 ${def.name}`);
    },

    deleteComponent: (defId) => {
      const exists = get().project.components.some((item) => item.id === defId);
      if (!exists) {
        setStatus('组件不存在');
        return;
      }
      get().begin();
      get().project.components = get().project.components.filter((item) => item.id !== defId);
      get().commit();
      mark();
      setStatus('已删除组件');
    },
  };
};
