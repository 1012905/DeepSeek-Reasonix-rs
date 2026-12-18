import {
  AI_DEFAULT_WIDTH,
  AI_MAX_WIDTH,
  AI_MIN_WIDTH,
  MAX_SECTION_HEIGHT,
  MIN_SECTION_HEIGHT,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  type AttrPanel,
  type EditorPanel,
  type EditorPrefs,
  type EditorState,
  type ExportPrefs,
  type CanvasScroll,
  type DockTab,
  type Side,
} from './types';
import type { CellStyle, ColorRef, FillPen, LineKind, PenMode, ShadePen, ShapeKind, StrokeVariant, StyleFieldKey, TextFace, ToolId } from '../../types';
import { sanitizeAttrStyle, sanitizeCellStyle, sanitizeColorSlot, sanitizeTextPreset, STYLE_FIELDS, TEXT_FACES, TEXT_PRESET_DEFAULT, clearCardAttrs } from '../../types';
import { clamp, sanitizeChar } from '../../core/geometry';
import { LINE_KINDS } from '../../core/line';
import { strokeVariantOf } from '../../core/stroke';
import { BRUSH_SIZE_DEFAULT, snapBrushSize } from '../model/brush';
import { FILL_PEN_DEFAULT, snapFillNib } from '../model/fillPen';
import { SHADE_PEN_DEFAULT, snapShadeGlyph } from '../model/shade';
import { clampZoom } from '../model/grid';
import { storage } from '../../platform';

const STORAGE_KEY = 'termgrid.prefs.v1';

const TOOLS: ToolId[] = ['select', 'region', 'pencil', 'text', 'shape', 'line', 'eraser', 'picker'];
const EXPORT_SCALES = [1, 2, 4];

const isRecord = (value: unknown): value is Record<string, unknown> =>
  !!value && typeof value === 'object' && !Array.isArray(value);

const bool = (value: unknown, fallback: boolean) => (typeof value === 'boolean' ? value : fallback);

const finite = (value: unknown, fallback: number) =>
  typeof value === 'number' && Number.isFinite(value) ? value : fallback;

const isTool = (value: unknown): value is ToolId => TOOLS.includes(value as ToolId);

const SHAPE_KINDS: ShapeKind[] = ['rect', 'ellipse', 'triangle'];

const isShapeKind = (value: unknown): value is ShapeKind =>
  SHAPE_KINDS.includes(value as ShapeKind);

const isLineKind = (value: unknown): value is LineKind =>
  LINE_KINDS.includes(value as LineKind);

const readShapeVariants = (value: unknown, fallback: Record<ShapeKind, StrokeVariant>) => {
  const out = { ...fallback };
  if (!isRecord(value)) return out;
  for (const kind of SHAPE_KINDS) {
    const variant = strokeVariantOf(kind, value[kind]);
    if (variant) out[kind] = variant;
  }
  return out;
};

const readDockTab = (value: unknown, fallback: DockTab): DockTab =>
  value === 'layers' || value === 'components' ? value : fallback;

const readStringList = (value: unknown): string[] =>
  Array.isArray(value) ? value.filter((item): item is string => typeof item === 'string') : [];

const readCharTab = (value: unknown, fallback: string) =>
  typeof value === 'string' && value ? value : fallback;

const readPickFields = (raw: unknown): Record<StyleFieldKey, boolean> => {
  const source = isRecord(raw) ? raw : {};
  return Object.fromEntries(
    STYLE_FIELDS.map((field) => [field, bool(source[field], true)]),
  ) as Record<StyleFieldKey, boolean>;
};

const readPanels = (raw: unknown, fallback: boolean): Record<EditorPanel, boolean> => {
  const source = isRecord(raw) ? raw : {};
  return {
    style: bool(source.style, fallback),
    props: bool(source.props, fallback),
    region: bool(source.region, fallback),
  };
};

const readAttrOpen = (raw: unknown, fallback: boolean): Record<AttrPanel, boolean> => {
  const source = isRecord(raw) ? raw : {};
  return {
    style: bool(source.style, fallback),
    border: bool(source.border, fallback),
    fill: bool(source.fill, fallback),
    props: bool(source.props, fallback),
    region: bool(source.region, fallback),
  };
};

const readSectionHeights = (raw: unknown): Partial<Record<EditorPanel, number>> => {
  if (!isRecord(raw)) return {};
  const heights: Partial<Record<EditorPanel, number>> = {};
  for (const panel of ['props', 'region'] as EditorPanel[]) {
    const value = raw[panel];
    if (typeof value === 'number' && Number.isFinite(value)) heights[panel] = clamp(value, MIN_SECTION_HEIGHT, MAX_SECTION_HEIGHT);
  }
  return heights;
};

const readSideHidden = (raw: unknown): Record<Side, boolean> => {
  const source = isRecord(raw) ? raw : {};
  return { left: bool(source.left, false), right: bool(source.right, false) };
};

const readSideWidth = (side: 'left' | 'right', value: unknown, fallback: number) =>
  clamp(finite(value, fallback), SIDEBAR_MIN_WIDTH[side], SIDEBAR_MAX_WIDTH);

const readAiWidth = (value: unknown) =>
  clamp(finite(value, AI_DEFAULT_WIDTH), AI_MIN_WIDTH, AI_MAX_WIDTH);

const readExportPrefs = (raw: unknown): ExportPrefs => {
  const source = isRecord(raw) ? raw : {};
  const scale = finite(source.scale, 2);
  return {
    scale: EXPORT_SCALES.includes(scale) ? scale : 2,
    transparent: bool(source.transparent, false),
    scanlines: bool(source.scanlines, false),
    scope: source.scope === 'all' ? 'all' : 'current',
  };
};

// 画布滚动位置：逐条验数，负值夹到 0，坏项丢弃，缺省不记
const readCanvasScroll = (raw: unknown): Record<string, CanvasScroll> => {
  if (!isRecord(raw)) return {};
  const out: Record<string, CanvasScroll> = {};
  for (const [id, item] of Object.entries(raw)) {
    if (!id || !isRecord(item)) continue;
    const left = typeof item.left === 'number' && Number.isFinite(item.left) ? Math.max(0, item.left) : null;
    const top = typeof item.top === 'number' && Number.isFinite(item.top) ? Math.max(0, item.top) : null;
    if (left !== null && top !== null) out[id] = { left, top };
  }
  return out;
};

// 画笔是界面偏好，读回时逐字段验形，防止手改 localStorage 带进非法值
const sanitizeStyle = (raw: unknown): CellStyle => {
  const style = sanitizeCellStyle(raw) ?? {};
  if (typeof style.ch === 'string') style.ch = sanitizeChar(style.ch);
  return style;
};

// 填充笔只有一个颜色槽；非法颜色回「跟随主题」，笔头回方 1
const readFillPen = (raw: unknown): FillPen => {
  const source = isRecord(raw) ? raw : {};
  const slot = sanitizeColorSlot(source.color);
  const color: ColorRef | undefined = typeof slot === 'object' ? slot : undefined;
  return {
    nib: snapFillNib(source.nib),
    ...(color ? { color } : {}),
  };
};

// 阴影笔有一个颜色槽与一个整格字形；非法颜色回「跟随主题」，字形回浅档
const readShadePen = (raw: unknown): ShadePen => {
  const source = isRecord(raw) ? raw : {};
  const slot = sanitizeColorSlot(source.color);
  const color: ColorRef | undefined = typeof slot === 'object' ? slot : undefined;
  return {
    glyph: snapShadeGlyph(source.glyph),
    ...(color ? { color } : {}),
  };
};

const readPenMode = (value: unknown, fallback: PenMode): PenMode =>
  value === 'fill' ? 'fill' : value === 'shade' ? 'shade' : value === 'custom' ? 'custom' : fallback;

const readTextFace = (value: unknown, fallback: TextFace): TextFace =>
  TEXT_FACES.includes(value as TextFace) ? value as TextFace : fallback;

const defaultPrefs = (): EditorPrefs => ({
  tool: 'select',
  brush: { ch: '█', ...clearCardAttrs() },
  brushSize: BRUSH_SIZE_DEFAULT,
  penMode: 'custom',
  fillPen: { ...FILL_PEN_DEFAULT },
  shadePen: { ...SHADE_PEN_DEFAULT },
  fillBrush: { ch: '█', ...clearCardAttrs() },
  frameBrush: clearCardAttrs(),
  shapeKind: 'rect',
  shapeVariants: { rect: 'single', ellipse: 'round', triangle: 'single' },
  shapeFrame: true,
  shapeFill: true,
  lineKind: 'straight',
  textFace: 'terminal',
  textPreset: { ...TEXT_PRESET_DEFAULT },
  eraserMode: 'delete',
  pickFields: Object.fromEntries(STYLE_FIELDS.map((field) => [field, true])) as Record<StyleFieldKey, boolean>,
  zoom: 1,
  canvasScroll: {},
  showGrid: false,
  scanlines: false,
  markEmpty: false,
  dockTab: 'layers',
  panels: { style: true, props: true, region: true },
  attrOpen: { style: false, border: false, fill: false, props: false, region: false },
  sideHidden: { left: false, right: false },
  leftWidth: SIDEBAR_DEFAULT_WIDTH,
  rightWidth: SIDEBAR_DEFAULT_WIDTH,
  aiWidth: AI_DEFAULT_WIDTH,
  sectionHeights: {},
  charTab: 'blocks',
  expandedGroupIds: [],
  exportPrefs: { scale: 2, transparent: false, scanlines: false, scope: 'current' },
});

// 偏好与项目分开存：新建或打开项目都不重置工具、视图与栏状态
export const loadPrefs = (): EditorPrefs => {
  const base = defaultPrefs();
  try {
    const raw = storage.read(STORAGE_KEY);
    if (!raw) return base;
    const parsed: unknown = JSON.parse(raw);
    if (!isRecord(parsed)) return base;
    const brush = isRecord(parsed.brush) ? sanitizeStyle(parsed.brush) : base.brush;
    return {
      tool: isTool(parsed.tool) ? parsed.tool : base.tool,
      brush,
      brushSize: snapBrushSize(parsed.brushSize),
      penMode: readPenMode(parsed.penMode, base.penMode),
      fillPen: readFillPen(parsed.fillPen),
      shadePen: readShadePen(parsed.shadePen),
      fillBrush: isRecord(parsed.fillBrush) ? sanitizeStyle(parsed.fillBrush) : base.fillBrush,
      frameBrush: sanitizeAttrStyle(parsed.frameBrush) ?? base.frameBrush,
      shapeKind: isShapeKind(parsed.shapeKind) ? parsed.shapeKind : base.shapeKind,
      shapeVariants: readShapeVariants(parsed.shapeVariants, base.shapeVariants),
      shapeFrame: bool(parsed.shapeFrame, base.shapeFrame),
      shapeFill: bool(parsed.shapeFill, base.shapeFill),
      lineKind: isLineKind(parsed.lineKind) ? parsed.lineKind : base.lineKind,
      textFace: readTextFace(parsed.textFace, base.textFace),
      textPreset: sanitizeTextPreset(parsed.textPreset),
      eraserMode: parsed.eraserMode === 'delete' ? 'delete' : parsed.eraserMode === 'clear' ? 'clear' : base.eraserMode,
      pickFields: readPickFields(parsed.pickFields),
      zoom: clampZoom(finite(parsed.zoom, base.zoom)),
      canvasScroll: readCanvasScroll(parsed.canvasScroll),
      showGrid: bool(parsed.showGrid, base.showGrid),
      scanlines: bool(parsed.scanlines, base.scanlines),
      markEmpty: bool(parsed.markEmpty, base.markEmpty),
      dockTab: readDockTab(parsed.dockTab, base.dockTab),
      panels: readPanels(parsed.panels, true),
      attrOpen: readAttrOpen(parsed.attrOpen, false),
      sideHidden: readSideHidden(parsed.sideHidden),
      leftWidth: readSideWidth('left', parsed.leftWidth, base.leftWidth),
      rightWidth: readSideWidth('right', parsed.rightWidth, base.rightWidth),
      aiWidth: readAiWidth(parsed.aiWidth),
      sectionHeights: readSectionHeights(parsed.sectionHeights),
      charTab: readCharTab(parsed.charTab, base.charTab),
      expandedGroupIds: readStringList(parsed.expandedGroupIds),
      exportPrefs: readExportPrefs(parsed.exportPrefs),
    };
  } catch {
    return base;
  }
};

export const preferencesOf = (state: EditorState): EditorPrefs => ({
  tool: state.tool,
  brush: state.brush,
  brushSize: state.brushSize,
  penMode: state.penMode,
  fillPen: state.fillPen,
  shadePen: state.shadePen,
  fillBrush: state.fillBrush,
  frameBrush: state.frameBrush,
  shapeKind: state.shapeKind,
  shapeVariants: state.shapeVariants,
  shapeFrame: state.shapeFrame,
  shapeFill: state.shapeFill,
  lineKind: state.lineKind,
  textFace: state.textFace,
  textPreset: state.textPreset,
  eraserMode: state.eraserMode,
  pickFields: state.pickFields,
  zoom: state.zoom,
  canvasScroll: state.canvasScroll,
  showGrid: state.showGrid,
  scanlines: state.scanlines,
  markEmpty: state.markEmpty,
  dockTab: state.dockTab,
  panels: state.panels,
  attrOpen: state.attrOpen,
  sideHidden: state.sideHidden,
  leftWidth: state.leftWidth,
  rightWidth: state.rightWidth,
  aiWidth: state.aiWidth,
  sectionHeights: state.sectionHeights,
  charTab: state.charTab,
  expandedGroupIds: state.expandedGroupIds,
  exportPrefs: state.exportPrefs,
});

export const savePrefs = (prefs: EditorPrefs) => {
  storage.write(STORAGE_KEY, JSON.stringify(prefs));
};
