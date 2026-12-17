import type {
  ArtText,
  AttrStyle,
  Brush,
  CellStyle,
  ColorRef,
  ColorSlot,
  EraserMode,
  FillPen,
  Layer,
  LineKind,
  LinePoint,
  PenMode,
  ProjectDoc,
  Rect,
  RasterLayer,
  ShadePen,
  ShapeKind,
  StrokeVariant,
  StyleFieldKey,
  TextFace,
  TextPreset,
  ToolId,
} from '../../types';
import { CLEAR_CHAR, clearCardAttrs } from '../../types';
import type { BrushSize } from '../model/brush';
import type { FillEdge } from '../model/fillPen';

// 左栏页签、栏开合与样式属性展开都属于界面偏好，不进项目文件
export type DockTab = 'layers' | 'components';
export type Side = 'left' | 'right';
export type EditorPanel = 'style' | 'props' | 'region';
export type AttrPanel = 'style' | 'border' | 'fill' | 'props' | 'region';

export const MIN_SECTION_HEIGHT = 60;
export const MAX_SECTION_HEIGHT = 2000;

// 侧栏宽度只在这里定义：左 / 右栏上下限与默认值由 Resizer、偏好和 store 共用
export const SIDEBAR_DEFAULT_WIDTH = 258;
export const SIDEBAR_MAX_WIDTH = 520;
export const SIDEBAR_MIN_WIDTH = { left: 180, right: 220 } as const;
export const SIDEBAR_COLLAPSE_PULL = 40;
export const STAGE_MIN_WIDTH = 360;

// AI 栏是独立占位列，只记宽度；默认值与上下限由手柄、偏好与 store 共用
export const AI_DEFAULT_WIDTH = 380;
export const AI_MIN_WIDTH = 320;
export const AI_MAX_WIDTH = 860;

export type ExportScope = 'current' | 'all';
export interface ExportPrefs {
  scale: number;
  transparent: boolean;
  scanlines: boolean;
  scope: ExportScope;
}

// 画布视口平移：按画布 id 记滚动位置，只存本机偏好
export interface CanvasScroll {
  left: number;
  top: number;
}

// 吸管与三态控件共用的置空值：写回时代表「显式的默认」，而不是不设
export const CLEAR_VALUES: Record<string, unknown> = {
  ch: CLEAR_CHAR, fg: 'default', bg: 'default', underlineColor: 'default',
  ...clearCardAttrs(),
};

// 编辑器全局状态：文档 + 选择 + 工具 + 视口 + 撤销
export interface EditorState {
  project: ProjectDoc;
  // 本地存档解析失败的原始内容；非空时停写，界面提示下载或确认新建
  storageCorrupt: string | null;
  rev: number;
  activeLayerId: string | null;
  selectedIds: string[];
  groupPath: string[];
  expandedGroupIds: string[];
  tool: ToolId;
  brush: Brush;
  brushSize: BrushSize;
  penMode: PenMode;
  fillPen: FillPen;
  shadePen: ShadePen;
  fillBrush: Brush;
  frameBrush: AttrStyle;
  shapeKind: ShapeKind;
  shapeVariants: Record<ShapeKind, StrokeVariant>;
  shapeFrame: boolean;
  shapeFill: boolean;
  lineKind: LineKind;
  textFace: TextFace;
  textPreset: TextPreset;
  eraserMode: EraserMode;
  pickFields: Record<StyleFieldKey, boolean>;
  region: Rect | null;
  zoom: number;
  canvasScroll: Record<string, CanvasScroll>;
  showGrid: boolean;
  scanlines: boolean;
  markEmpty: boolean;
  dockTab: DockTab;
  panels: Record<EditorPanel, boolean>;
  attrOpen: Record<AttrPanel, boolean>;
  sideHidden: Record<Side, boolean>;
  leftWidth: number;
  rightWidth: number;
  aiWidth: number;
  // AI 栏开合：只记界面状态，不进偏好，右键引用要能把它打开
  aiOpen: boolean;
  sectionHeights: Partial<Record<EditorPanel, number>>;
  charTab: string;
  exportPrefs: ExportPrefs;
  editingTextId: string | null;
  textContentFocusId: string | null;
  hover: { x: number; y: number } | null;
  hoverFrac: { fx: number; fy: number } | null;
  hoverLayerId: string | null;
  status: string;
  // 自动保存连续失败：状态栏常驻提示，成功后自动消失
  saveError: boolean;
  // AI 会话存档恢复失败：状态栏常驻提示，原存档保留
  aiStorageError: string | null;
  past: ProjectDoc[];
  future: ProjectDoc[];
  pending: ProjectDoc | null;
}

// 落盘的界面偏好：从状态里摘出来，与文档、选择、撤销栈无关
export type EditorPrefs = Pick<
  EditorState,
  | 'tool'
  | 'brush'
  | 'brushSize'
  | 'penMode'
  | 'fillPen'
  | 'shadePen'
  | 'fillBrush'
  | 'frameBrush'
  | 'shapeKind'
  | 'shapeVariants'
  | 'shapeFrame'
  | 'shapeFill'
  | 'lineKind'
  | 'textFace'
  | 'textPreset'
  | 'eraserMode'
  | 'pickFields'
  | 'zoom'
  | 'canvasScroll'
  | 'showGrid'
  | 'scanlines'
  | 'markEmpty'
  | 'dockTab'
  | 'panels'
  | 'attrOpen'
  | 'sideHidden'
  | 'leftWidth'
  | 'rightWidth'
  | 'aiWidth'
  | 'sectionHeights'
  | 'charTab'
  | 'expandedGroupIds'
  | 'exportPrefs'
>;

// 视图与画笔设置
export interface ViewActions {
  // area 是这一笔真正改动的格子块，舞台据此局部重绘；缺省整幅
  mark: (area?: Rect) => void;
  // 取走待画区域：没有待画、整幅、或不属于当前文档时返回 null
  takeRepaintArea: (project: ProjectDoc) => Rect | null;
  setTool: (tool: ToolId) => void;
  setBrush: (patch: Partial<CellStyle>) => void;
  setBrushSize: (size: BrushSize) => void;
  setPenMode: (mode: PenMode) => void;
  setFillPen: (patch: Partial<FillPen>) => void;
  setShadePen: (patch: Partial<ShadePen>) => void;
  setFillBrush: (patch: Partial<CellStyle>) => void;
  setFrameBrush: (patch: Partial<AttrStyle>) => void;
  setShapeKind: (kind: ShapeKind) => void;
  setShapeVariant: (variant: StrokeVariant) => void;
  setShapeFrame: (on: boolean) => void;
  setShapeFill: (on: boolean) => void;
  setLineKind: (kind: LineKind) => void;
  setTextFace: (face: TextFace) => void;
  setTextPreset: (patch: Partial<TextPreset>) => void;
  setEraserMode: (mode: EraserMode) => void;
  setPickField: (field: StyleFieldKey, on: boolean) => void;
  setZoom: (zoom: number) => void;
  setCanvasScroll: (canvasId: string, left: number, top: number) => void;
  setShowGrid: (value: boolean) => void;
  setScanlines: (value: boolean) => void;
  setMarkEmpty: (value: boolean) => void;
  setDockTab: (tab: DockTab) => void;
  togglePanel: (panel: EditorPanel) => void;
  toggleAttr: (panel: AttrPanel) => void;
  setSideHidden: (side: Side, hidden: boolean) => void;
  setLeftWidth: (width: number) => void;
  setRightWidth: (width: number) => void;
  setAiWidth: (width: number) => void;
  setAiOpen: (open: boolean) => void;
  setSectionHeight: (pane: EditorPanel, height: number | null) => void;
  setCharTab: (tab: string) => void;
  toggleGroupExpanded: (id: string) => void;
  expandGroup: (id: string) => void;
  setExportPrefs: (patch: Partial<ExportPrefs>) => void;
  setHover: (cell: { x: number; y: number } | null) => void;
  setHoverFrac: (frac: { fx: number; fy: number } | null) => void;
  setHoverLayer: (id: string | null) => void;
  setStatus: (message: string) => void;
}

// 撤销栈与落盘
export interface HistoryActions {
  begin: () => void;
  commit: () => void;
  abort: () => void;
  revert: () => void;
  undo: () => void;
  redo: () => void;
  save: () => void;
}

export type PresetKind = 'colors' | 'styles';

// 项目预设库：列表维护、自动收录与槽写回；改预设会同步改写项目内所有引用
export interface PresetActions {
  recordColorPreset: (ref: ColorRef) => string | null;
  recordStylePreset: (style: AttrStyle) => string | null;
  recordStyleSoon: (key: string, read: () => AttrStyle | null) => void;
  commitColorSlot: (current: ColorSlot | undefined, next: ColorRef) => ColorRef;
  commitStyleSlot: (current: AttrStyle, next: AttrStyle) => AttrStyle;
  removePreset: (kind: PresetKind, id: string) => void;
  togglePresetPin: (kind: PresetKind, id: string) => void;
  togglePresetLock: (kind: PresetKind, id: string) => void;
  movePreset: (kind: PresetKind, from: string, to: string, after: boolean) => void;
  renameStylePreset: (id: string, name: string) => void;
}

// 项目与画布
export interface ProjectActions {
  setProjectName: (name: string) => void;
  addCanvas: () => void;
  deleteCanvas: (id: string) => void;
  renameCanvas: (id: string, name: string) => void;
  setCanvasTheme: (id: string, themeId: string) => void;
  setCanvasDefaultFg: (id: string, fg?: ColorRef) => void;
  setCanvasSize: (id: string, cols: number, rows: number) => void;
  setCanvasFontSize: (id: string, size: number) => void;
  setActiveCanvas: (id: string) => void;
  resetProject: () => void;
  // 传入未校验的导入内容，结构不合格时返回 false
  loadProjectDoc: (doc: unknown) => boolean;
}

// 组件库
export interface ComponentActions {
  createComponentFromSelection: (name: string) => void;
  insertComponent: (defId: string) => void;
  deleteComponent: (defId: string) => void;
}

// 选择集、区域选区与剪贴板
export interface SelectionActions {
  selectLayer: (id: string) => void;
  setSelection: (ids: string[], activeId?: string) => void;
  toggleSelection: (id: string) => void;
  selectAll: () => void;
  clearSelection: () => void;
  enterGroup: (id: string) => void;
  exitGroup: () => void;
  exitAllGroups: () => void;
  setRegion: (rect: Rect | null) => void;
  copySelection: () => boolean;
  cutSelection: () => boolean;
  pasteClipboard: () => void;
}

// 图层生命周期
export interface LayerActions {
  addRasterLayer: () => RasterLayer | null;
  ensureRaster: () => RasterLayer | null;
  deleteLayer: (id: string) => void;
  deleteSelected: () => void;
  mergeLayers: () => void;
  groupSelection: () => void;
  ungroupSelected: () => void;
  duplicateLayer: (id: string) => void;
  duplicateSelection: () => void;
  duplicateSelectionLive: () => Layer[];
  moveLayerOrder: (id: string, dir: -1 | 1) => void;
  reorderLayer: (dragId: string, targetId: string, position: 'above' | 'below' | 'inside') => void;
  bringToFront: (id: string) => void;
  sendToBack: (id: string) => void;
  toggleVisible: (id: string) => void;
  toggleLock: (id: string) => void;
  renameLayer: (id: string, name: string) => void;
  rasterizeLayer: (id: string) => void;
  patchLayer: (id: string, patch: Record<string, unknown>) => void;
  patchLayerLive: (id: string, patch: Record<string, unknown>) => void;
  patchStyle: (id: string, target: 'style' | 'frame' | 'fill', patch: Partial<CellStyle>) => void;
  patchRasterStyle: (id: string, patch: Partial<CellStyle>) => void;
  addLayerFromRect: (kind: 'text' | 'shape', rect: Rect) => void;
  addLineLayer: (kind: LineKind, points: LinePoint[]) => boolean;
}

// 图层几何
export interface TransformActions {
  setLayerPosition: (id: string, axis: 'x' | 'y', value: number) => void;
  setLayerSize: (id: string, key: 'w' | 'h', value: number) => void;
  moveSelectionBy: (dx: number, dy: number) => void;
  applyLayerMove: (base: Layer, dx: number, dy: number) => void;
  applyLayerRect: (base: Layer, rect: Rect) => void;
}

// 一笔落笔的附加信息：填充模式锁方向、首笔最薄档；阴影模式冻结这一笔的字形与颜色
export interface PaintStampOptions {
  edge?: FillEdge;
  first?: boolean;
  mode?: PenMode;
  pen?: FillPen;
  shade?: ShadePen;
}

// 文本与单元格绘制
export interface PaintActions {
  startTextEdit: (id: string) => void;
  endTextEdit: () => void;
  setTextValue: (id: string, text: string) => void;
  focusTextContent: (id: string | null) => void;
  patchArt: (id: string, patch: Partial<ArtText>) => void;
  setLayerTextFace: (id: string, face: TextFace) => void;

  // fracX / fracY 是落点在格内的位置（0~1）；填充模式由 opts 锁方向与首笔
  paintStamp: (
    x: number,
    y: number,
    fracX: number,
    fracY: number,
    opts?: PaintStampOptions,
  ) => void;
  eraseCell: (x: number, y: number, mode?: EraserMode) => void;
  pickCell: (x: number, y: number) => void;
  deleteRegionContent: () => void;
  patchRegionStyle: (patch: Partial<CellStyle>) => void;
  applyRegionDrag: (
    layerId: string,
    baseCells: Record<string, CellStyle>,
    region: Rect,
    dx: number,
    dy: number,
  ) => void;
}

export type EditorActions = ViewActions
  & HistoryActions
  & PresetActions
  & ProjectActions
  & ComponentActions
  & SelectionActions
  & LayerActions
  & TransformActions
  & PaintActions;

export type EditorStore = EditorState & EditorActions;

export type EditorSlice<K extends keyof EditorStore> = Pick<EditorStore, K>;
