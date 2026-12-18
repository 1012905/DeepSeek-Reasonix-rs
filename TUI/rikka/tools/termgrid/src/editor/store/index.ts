import { create } from 'zustand';
import { useMemo } from 'react';
import { themeOf } from '../../themes';
import { storage } from '../../platform';
import { loadStored } from './persistence';
import { activeCanvasOf } from './selectors';
import { createRuntime } from './runtime';
import { loadPrefs, preferencesOf, savePrefs } from './prefs';
import { resyncEditorPresets } from './presetSync';
import type { EditorStore } from './types';
import { createViewActions } from './view';
import { createHistoryActions } from './history';
import { createPresetActions } from './presets';
import { createProjectActions } from './project';
import { createComponentActions } from './components';
import { createLayerActions } from './layers';
import { createTransformActions } from './transform';
import { createSelectionActions } from './selection';
import { createPaintActions } from './paint';
import { createTextActions } from './text';

const stored = loadStored();
const initial = stored.project;
const initialCanvas = activeCanvasOf(initial);
const storedPrefs = loadPrefs();
// 偏好里的预设引用按当前项目的预设库重新对齐，项目里没有的引用剥掉，具体值保留
const initialPrefs = { ...storedPrefs, ...resyncEditorPresets(initial, storedPrefs) };

export const useEditor = create<EditorStore>((set, get) => {
  const runtime = createRuntime(set, get);
  return {
    project: initial,
    storageCorrupt: stored.corrupt,
    rev: 0,
    activeLayerId: initialCanvas.layers[initialCanvas.layers.length - 1]?.id ?? null,
    selectedIds: [],
    groupPath: [],
    expandedGroupIds: initialPrefs.expandedGroupIds,
    tool: initialPrefs.tool,
    brush: initialPrefs.brush,
    brushSize: initialPrefs.brushSize,
    penMode: initialPrefs.penMode,
    fillPen: initialPrefs.fillPen,
    shadePen: initialPrefs.shadePen,
    fillBrush: initialPrefs.fillBrush,
    frameBrush: initialPrefs.frameBrush,
    shapeKind: initialPrefs.shapeKind,
    shapeVariants: initialPrefs.shapeVariants,
    shapeFrame: initialPrefs.shapeFrame,
    shapeFill: initialPrefs.shapeFill,
    lineKind: initialPrefs.lineKind,
    textFace: initialPrefs.textFace,
    textPreset: initialPrefs.textPreset,
    eraserMode: initialPrefs.eraserMode,
    pickFields: initialPrefs.pickFields,
    region: null,
    zoom: initialPrefs.zoom,
    canvasScroll: initialPrefs.canvasScroll,
    showGrid: initialPrefs.showGrid,
    scanlines: initialPrefs.scanlines,
    markEmpty: initialPrefs.markEmpty,
    dockTab: initialPrefs.dockTab,
    panels: initialPrefs.panels,
    attrOpen: initialPrefs.attrOpen,
    sideHidden: initialPrefs.sideHidden,
    leftWidth: initialPrefs.leftWidth,
    rightWidth: initialPrefs.rightWidth,
    aiWidth: initialPrefs.aiWidth,
    aiOpen: false,
    sectionHeights: initialPrefs.sectionHeights,
    charTab: initialPrefs.charTab,
    exportPrefs: initialPrefs.exportPrefs,
    editingTextId: null,
    textContentFocusId: null,
    hover: null,
    hoverFrac: null,
    hoverLayerId: null,
    status: '',
    saveError: false,
    aiStorageError: null,
    past: [],
    future: [],
    pending: null,

    ...createViewActions(runtime),
    ...createHistoryActions(runtime),
    ...createPresetActions(runtime),
    ...createProjectActions(runtime),
    ...createComponentActions(runtime),
    ...createLayerActions(runtime),
    ...createTransformActions(runtime),
    ...createSelectionActions(runtime),
    ...createPaintActions(runtime),
    ...createTextActions(runtime),
  };
});

// 存档落盘成败统一在这里反映：浏览器配额满与桌面磁盘写不进走同一条路
storage.onStatus((ok) => {
  const { saveError, setStatus } = useEditor.getState();
  if (!ok) {
    if (!saveError) useEditor.setState({ saveError: true });
    return;
  }
  if (!saveError) return;
  useEditor.setState({ saveError: false });
  setStatus('自动保存已恢复');
});

// 界面偏好单独落盘：订阅所有变更，同一份快照不变就不写
let prefsTimer: number | undefined;
let prefsSnapshot = JSON.stringify(preferencesOf(useEditor.getState()));

const writePrefs = () => {
  prefsTimer = undefined;
  savePrefs(preferencesOf(useEditor.getState()));
};

useEditor.subscribe((state) => {
  const next = JSON.stringify(preferencesOf(state));
  if (next === prefsSnapshot) return;
  prefsSnapshot = next;
  window.clearTimeout(prefsTimer);
  prefsTimer = window.setTimeout(writePrefs, 400);
});

// 离开页面时补写，避免刚改完设置就关页丢偏好
export const flushPrefs = () => {
  window.clearTimeout(prefsTimer);
  writePrefs();
};

// 当前画布主题：内置主题 + 默认前景覆盖
export const useActiveTheme = () => {
  const themeId = useEditor((s) => activeCanvasOf(s.project).theme);
  const defaultFg = useEditor((s) => activeCanvasOf(s.project).defaultFg);
  return useMemo(() => themeOf({ theme: themeId, defaultFg }), [themeId, defaultFg]);
};

export { activeCanvasOf, fontSizeOf, activeLayerOf, layerLabel, layerMinSize, selectedLayersOf } from './selectors';
export type { EditorStore, EditorPanel, AttrPanel, DockTab, Side, ExportPrefs } from './types';
