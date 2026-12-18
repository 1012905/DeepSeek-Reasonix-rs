import { attrsOf } from '../../types';
import type { ArtText } from '../../types';
import { artFaceOf, fitArtTextY, newArtText } from '../../core/artText';
import { activeCanvasOf } from './selectors';
import { findLayer, findLocationInCanvas, isLocked } from '../model/tree';
import type { Runtime } from './runtime';
import type { EditorSlice } from './types';

type TextKeys = 'startTextEdit' | 'endTextEdit' | 'setTextValue' | 'focusTextContent' | 'patchArt' | 'setLayerTextFace';

// 文本图层的编辑态：进入、退出、改内容
export const createTextActions = (rt: Runtime): EditorSlice<TextKeys> => {
  const { set, get, mark, scheduleCommit } = rt;
  return {
    startTextEdit: (id) => {
      const canvas = activeCanvasOf(get().project);
      const location = findLocationInCanvas(canvas, id);
      if (!location || location.layer.type !== 'text' || location.layer.art || isLocked(canvas, id)) return;
      set({
        editingTextId: id,
        selectedIds: [id],
        activeLayerId: id,
        groupPath: location.path,
        region: null,
      });
    },

    endTextEdit: () => {
      const { editingTextId, project } = get();
      if (!editingTextId) return;
      const canvas = activeCanvasOf(project);
      const layer = findLayer(canvas.layers, editingTextId);
      if (layer && layer.type === 'text' && layer.text.trim()) {
        // 文字落笔：退出编辑时把这份属性收录一次
        get().recordStylePreset(attrsOf(layer.style));
      }
      set({ editingTextId: null });
      get().commit();
      mark();
    },

    setTextValue: (id, text) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || layer.type !== 'text' || isLocked(canvas, id)) return;
      if (!get().pending) get().begin();
      layer.text = text;
      mark();
    },

    focusTextContent: (id) => set((state) => ({
      textContentFocusId: id,
      ...(id ? { panels: { ...state.panels, props: true } } : {}),
    })),

    // 艺术字参数逐字段替换；替换 art 对象而不是原地改，撤销快照才拿得到旧值
    patchArt: (id, patch) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || layer.type !== 'text' || !layer.art || isLocked(canvas, id)) return;
      if (!get().pending) get().begin();
      const next: ArtText = { ...layer.art, ...patch };
      next.scale = next.scale === 2 ? 2 : 1;
      next.tracking = Math.min(3, Math.max(0, Math.round(next.tracking)));
      next.lineGap = Math.min(3, Math.max(0, Math.round(next.lineGap)));
      layer.art = next;
      mark();
      scheduleCommit();
    },

    // 终端字与艺术字互转；内容原样保留，非 ASCII 由排版回退问号
    setLayerTextFace: (id, face) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, id);
      if (!layer || layer.type !== 'text' || isLocked(canvas, id)) return;
      if (face === 'terminal') {
        if (!layer.art) return;
        if (!get().pending) get().begin();
        delete layer.art;
        layer.x = Math.max(0, layer.x);
        layer.y = Math.max(0, layer.y);
        set({ editingTextId: null, textContentFocusId: null });
        get().commit();
        mark();
        return;
      }
      if (!get().pending) get().begin();
      const artFace = artFaceOf(face);
      layer.art = { ...(layer.art ?? newArtText(artFace)), face: artFace };
      layer.x = Math.max(0, layer.x);
      layer.y = fitArtTextY(layer, canvas.rows);
      if (get().editingTextId === id) set({ editingTextId: null });
      get().commit();
      mark();
      get().focusTextContent(id);
    },
  };
};
