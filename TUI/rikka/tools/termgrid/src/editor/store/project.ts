import { colorRefKey, sanitizeColorRef } from '../../types';
import { getTheme } from '../../themes';
import { clamp } from '../../core/geometry';
import { activeCanvasOf } from './selectors';
import { isProjectDoc, sanitizeProject } from './persistence';
import { newCanvas, newProject, type Runtime } from './runtime';
import { resyncEditorPresets } from './presetSync';
import type { EditorSlice } from './types';

type ProjectKeys =
  | 'setProjectName'
  | 'addCanvas'
  | 'deleteCanvas'
  | 'renameCanvas'
  | 'setCanvasTheme'
  | 'setCanvasDefaultFg'
  | 'setCanvasSize'
  | 'setCanvasFontSize'
  | 'setActiveCanvas'
  | 'resetProject'
  | 'loadProjectDoc';

// 项目级名称与画布增删改：主题与默认前景逐画布独立
export const createProjectActions = (rt: Runtime): EditorSlice<ProjectKeys> => {
  const { set, get, mark, setStatus } = rt;

  // 换项目后偏好与剪贴板里的预设引用按新项目的库重新对齐，缺的引用剥掉、值保留
  const resync = () => {
    const patch = resyncEditorPresets(get().project, get());
    if (Object.keys(patch).length) set(patch);
  };

  return {
    setProjectName: (name) => {
      get().begin();
      set({ project: { ...get().project, name: name || '未命名项目' } });
      get().commit();
      mark();
    },

    addCanvas: () => {
      get().begin();
      const project = get().project;
      const current = activeCanvasOf(project);
      const canvas = newCanvas(`画布 ${project.canvases.length + 1}`);
      canvas.theme = current.theme;
      canvas.defaultFg = current.defaultFg;
      project.canvases.push(canvas);
      project.activeCanvasId = canvas.id;
      set({
        selectedIds: [],
        activeLayerId: null,
        groupPath: [],
        region: null,
        editingTextId: null,
        hoverLayerId: null,
      });
      get().commit();
      mark();
    },

    deleteCanvas: (id) => {
      const project = get().project;
      if (project.canvases.length <= 1) {
        setStatus('至少保留一块画布');
        return;
      }
      get().begin();
      const index = project.canvases.findIndex((c) => c.id === id);
      project.canvases = project.canvases.filter((c) => c.id !== id);
      const canvasScroll = { ...get().canvasScroll };
      delete canvasScroll[id];
      if (project.activeCanvasId === id) {
        const next = project.canvases[Math.max(0, index - 1)];
        project.activeCanvasId = next.id;
        set({
          selectedIds: [],
          activeLayerId: next.layers[next.layers.length - 1]?.id ?? null,
          groupPath: [],
        });
      }
      set({ region: null, editingTextId: null, hoverLayerId: null, canvasScroll });
      get().commit();
      mark();
    },

    renameCanvas: (id, name) => {
      const canvas = get().project.canvases.find((c) => c.id === id);
      if (!canvas) return;
      get().begin();
      canvas.name = name || canvas.name;
      get().commit();
      mark();
    },

    setCanvasTheme: (id, themeId) => {
      const canvas = get().project.canvases.find((c) => c.id === id);
      if (!canvas) return;
      const next = getTheme(themeId).id;
      if (canvas.theme === next) return;
      get().begin();
      canvas.theme = next;
      get().commit();
      mark();
    },

    setCanvasDefaultFg: (id, fg) => {
      const canvas = get().project.canvases.find((c) => c.id === id);
      if (!canvas) return;
      const next = sanitizeColorRef(fg);
      const current = canvas.defaultFg;
      const same = next && current
        ? colorRefKey(next) === colorRefKey(current) && next.presetId === current.presetId
        : next === current;
      if (same) return;
      get().begin();
      if (next) canvas.defaultFg = next;
      else delete canvas.defaultFg;
      get().commit();
      mark();
    },

    setCanvasSize: (id, cols, rows) => {
      const canvas = get().project.canvases.find((c) => c.id === id);
      if (!canvas) return;
      const nextCols = clamp(Math.round(cols) || canvas.cols, 20, 200);
      const nextRows = clamp(Math.round(rows) || canvas.rows, 10, 80);
      if (nextCols === canvas.cols && nextRows === canvas.rows) return;
      get().begin();
      canvas.cols = nextCols;
      canvas.rows = nextRows;
      set({ region: null, editingTextId: null });
      get().commit();
      mark();
    },

    setCanvasFontSize: (id, size) => {
      const canvas = get().project.canvases.find((c) => c.id === id);
      if (!canvas) return;
      const next = clamp(Math.round(size), 12, 22);
      if (next === canvas.fontSize) return;
      get().begin();
      canvas.fontSize = next;
      get().commit();
      mark();
    },

    setActiveCanvas: (id) => {
      const project = get().project;
      if (project.activeCanvasId === id) return;
      const canvas = project.canvases.find((c) => c.id === id);
      if (!canvas) return;
      const pending = get().pending;
      project.activeCanvasId = id;
      // 切换活动画布是界面状态；事务已开时同步快照，撤销内容时不跟着换画布
      if (pending && pending.canvases.some((item) => item.id === id)) pending.activeCanvasId = id;
      set({
        selectedIds: [],
        activeLayerId: canvas.layers[canvas.layers.length - 1]?.id ?? null,
        groupPath: [],
        region: null,
        editingTextId: null,
        hoverLayerId: null,
      });
      mark();
    },

    resetProject: () => {
      const project = newProject();
      set({
        project,
        storageCorrupt: null,
        selectedIds: [],
        activeLayerId: null,
        groupPath: [],
        expandedGroupIds: [],
        canvasScroll: {},
        region: null,
        editingTextId: null,
        hoverLayerId: null,
        past: [],
        future: [],
        pending: null,
        status: '',
      });
      resync();
      get().save();
    },

    loadProjectDoc: (doc) => {
      const project = isProjectDoc(doc) ? sanitizeProject(doc) : null;
      if (!project) {
        setStatus('项目文件无效');
        return false;
      }
      const canvas = activeCanvasOf(project);
      const canvasScroll = Object.fromEntries(
        Object.entries(get().canvasScroll).filter(([id]) => project.canvases.some((item) => item.id === id)),
      );
      set({
        project,
        storageCorrupt: null,
        canvasScroll,
        selectedIds: [],
        activeLayerId: canvas?.layers[canvas.layers.length - 1]?.id ?? null,
        groupPath: [],
        expandedGroupIds: [],
        region: null,
        editingTextId: null,
        hoverLayerId: null,
        past: [],
        future: [],
        pending: null,
      });
      resync();
      mark();
      get().save();
      setStatus(`已打开 ${project.name}`);
      return true;
    },
  };
};
