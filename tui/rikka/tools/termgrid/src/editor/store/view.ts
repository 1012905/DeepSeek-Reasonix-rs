import { applyStyle, sanitizeTextPreset, TEXT_FACES } from '../../types';
import { clamp } from '../../core/geometry';
import { snapBrushSize } from '../model/brush';
import { snapFillNib } from '../model/fillPen';
import { snapShadeGlyph } from '../model/shade';
import type { Runtime } from './runtime';
import {
  AI_MAX_WIDTH, AI_MIN_WIDTH,
  MAX_SECTION_HEIGHT, MIN_SECTION_HEIGHT, SIDEBAR_MAX_WIDTH, SIDEBAR_MIN_WIDTH,
  type EditorSlice,
} from './types';

type ViewKeys =
  | 'mark'
  | 'takeRepaintArea'
  | 'setTool'
  | 'setBrush'
  | 'setBrushSize'
  | 'setPenMode'
  | 'setFillPen'
  | 'setShadePen'
  | 'setFillBrush'
  | 'setFrameBrush'
  | 'setShapeKind'
  | 'setShapeVariant'
  | 'setShapeFrame'
  | 'setShapeFill'
  | 'setLineKind'
  | 'setTextFace'
  | 'setTextPreset'
  | 'setEraserMode'
  | 'setPickField'
  | 'setZoom'
  | 'setCanvasScroll'
  | 'setShowGrid'
  | 'setScanlines'
  | 'setMarkEmpty'
  | 'setDockTab'
  | 'togglePanel'
  | 'toggleAttr'
  | 'setSideHidden'
  | 'setLeftWidth'
  | 'setRightWidth'
  | 'setAiWidth'
  | 'setAiOpen'
  | 'setSectionHeight'
  | 'setCharTab'
  | 'toggleGroupExpanded'
  | 'expandGroup'
  | 'setExportPrefs'
  | 'setHover'
  | 'setHoverFrac'
  | 'setHoverLayer'
  | 'setStatus';

// 工具、画笔、视图开关、栏开合与对话框偏好：只改界面状态，不写文档
export const createViewActions = (rt: Runtime): EditorSlice<ViewKeys> => {
  const { set, mark, takeRepaintArea, setStatus } = rt;
  return {
    mark,
    takeRepaintArea,
    setStatus,

    setTool: (tool) => set((s) => ({
      tool,
      region: tool === 'region' ? s.region : null,
      selectedIds: tool === 'region' ? [] : s.selectedIds,
      hoverLayerId: null,
    })),

    setBrush: (patch) => set((s) => ({ brush: applyStyle(s.brush, patch) })),
    setBrushSize: (size) => set({ brushSize: snapBrushSize(size) }),
    setPenMode: (penMode) => set({ penMode }),
    setFillPen: (patch) => set((s) => ({
      fillPen: {
        ...s.fillPen,
        ...patch,
        nib: patch.nib ? snapFillNib(patch.nib) : s.fillPen.nib,
      },
    })),
    setShadePen: (patch) => set((s) => ({
      shadePen: {
        ...s.shadePen,
        ...patch,
        glyph: patch.glyph ? snapShadeGlyph(patch.glyph) : s.shadePen.glyph,
      },
    })),
    setFillBrush: (patch) => set((s) => ({ fillBrush: applyStyle(s.fillBrush, patch) })),
    setFrameBrush: (patch) => set((s) => ({ frameBrush: applyStyle(s.frameBrush, patch) })),

    setShapeKind: (shapeKind) => set({ shapeKind }),
    setShapeVariant: (variant) => set((s) => ({
      shapeVariants: { ...s.shapeVariants, [s.shapeKind]: variant },
    })),
    setShapeFrame: (shapeFrame) => set({ shapeFrame }),
    setShapeFill: (shapeFill) => set({ shapeFill }),
    setLineKind: (lineKind) => set({ lineKind }),
    setTextFace: (face) => set({ textFace: TEXT_FACES.includes(face) ? face : 'terminal' }),
    // 第二栏只改新建预设：不碰任何已有图层
    setTextPreset: (patch) => set((s) => ({
      textPreset: sanitizeTextPreset({ ...s.textPreset, ...patch }),
    })),
    setEraserMode: (eraserMode) => set({ eraserMode }),
    setPickField: (field, on) => set((s) => ({ pickFields: { ...s.pickFields, [field]: on } })),
    setZoom: (zoom) => set({ zoom: clamp(zoom, 0.25, 4) }),
    setCanvasScroll: (canvasId, left, top) => set((s) => {
      const next = { left: Math.max(0, left), top: Math.max(0, top) };
      const prev = s.canvasScroll[canvasId];
      if (prev && prev.left === next.left && prev.top === next.top) return s;
      return { canvasScroll: { ...s.canvasScroll, [canvasId]: next } };
    }),
    setShowGrid: (showGrid) => set({ showGrid }),
    setScanlines: (scanlines) => set({ scanlines }),
    setMarkEmpty: (markEmpty) => set({ markEmpty }),

    setDockTab: (dockTab) => set({ dockTab }),
    togglePanel: (panel) => set((s) => ({
      panels: { ...s.panels, [panel]: !s.panels[panel] },
    })),
    toggleAttr: (panel) => set((s) => ({
      attrOpen: { ...s.attrOpen, [panel]: !s.attrOpen[panel] },
    })),
    setSideHidden: (side, hidden) => set((s) => ({
      sideHidden: { ...s.sideHidden, [side]: hidden },
    })),
    setLeftWidth: (leftWidth) => set({ leftWidth: clamp(leftWidth, SIDEBAR_MIN_WIDTH.left, SIDEBAR_MAX_WIDTH) }),
    setRightWidth: (rightWidth) => set({ rightWidth: clamp(rightWidth, SIDEBAR_MIN_WIDTH.right, SIDEBAR_MAX_WIDTH) }),
    setAiWidth: (aiWidth) => set({ aiWidth: clamp(aiWidth, AI_MIN_WIDTH, AI_MAX_WIDTH) }),
    setAiOpen: (aiOpen) => set({ aiOpen }),
    setSectionHeight: (pane, height) => set((s) => {
      const sectionHeights = { ...s.sectionHeights };
      if (height === null) delete sectionHeights[pane];
      else sectionHeights[pane] = clamp(height, MIN_SECTION_HEIGHT, MAX_SECTION_HEIGHT);
      return { sectionHeights };
    }),
    setCharTab: (charTab) => set({ charTab }),
    toggleGroupExpanded: (id) => set((s) => ({
      expandedGroupIds: s.expandedGroupIds.includes(id)
        ? s.expandedGroupIds.filter((item) => item !== id)
        : [...s.expandedGroupIds, id],
    })),
    expandGroup: (id) => set((s) => (
      s.expandedGroupIds.includes(id) ? {} : { expandedGroupIds: [...s.expandedGroupIds, id] }
    )),
    setExportPrefs: (patch) => set((s) => ({ exportPrefs: { ...s.exportPrefs, ...patch } })),

    setHover: (hover) => set((s) => ({ hover, hoverFrac: hover ? s.hoverFrac : null })),
    setHoverFrac: (hoverFrac) => set({ hoverFrac }),
    setHoverLayer: (hoverLayerId) => set({ hoverLayerId }),
  };
};
