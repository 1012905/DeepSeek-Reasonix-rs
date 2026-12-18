import type {
  CanvasDoc,
  CellStyle,
  ComponentDef,
  Layer,
  LineKind,
  LinePoint,
  PresetColor,
  PresetLibrary,
  PresetStyle,
  ProjectDoc,
  ShapeKind,
} from '../../types';
import {
  PRESET_LIMIT,
  PRESET_NAME_LIMIT,
  cellKey,
  colorRefKey,
  isBlankStyle,
  plainColorRef,
  sanitizeArtText,
  sanitizeAttrStyle,
  sanitizeCellStyle,
  sanitizeColorRef,
  stripStyle,
  styleKey,
} from '../../types';
import { strokeVariantOf, strokeVariantsFor } from '../../core/stroke';
import { LINE_KINDS, normalizeLinePoints } from '../../core/line';
import { getTheme } from '../../themes';
import { clamp, sanitizeChar } from '../../core/geometry';
import { normalizeGroups } from '../model/tree';
import { LAYER_TYPES, newProject, uid } from './runtime';
import { storage } from '../../platform';

const PROJECT_KEY = 'termgrid.project.v1';

const isRecord = (value: unknown): value is Record<string, unknown> =>
  Boolean(value) && typeof value === 'object' && !Array.isArray(value);

const isNumber = (value: unknown): value is number =>
  typeof value === 'number' && Number.isFinite(value);

const takeId = (value: unknown, ids: Set<string>): string => {
  let id = typeof value === 'string' && value ? value : '';
  if (!id || ids.has(id)) {
    do id = uid(); while (ids.has(id));
  }
  ids.add(id);
  return id;
};

// 坐标与尺寸：数字或数字字符串都收，其余退到 0
const coord = (value: unknown) => {
  const n = Math.round(Number(value));
  return Number.isFinite(n) ? n : 0;
};

// 线点必须是整数；坏点跳过，不拖垮整层
const intCoord = (value: unknown): number | null => {
  if (!isNumber(value)) return null;
  const n = Math.round(value);
  return Number.isSafeInteger(n) ? n : null;
};

const readLineKind = (value: unknown): LineKind =>
  LINE_KINDS.includes(value as LineKind) ? value as LineKind : 'straight';

const readLinePoints = (raw: unknown, baseX: number, baseY: number): LinePoint[] => {
  if (!Array.isArray(raw)) return [];
  const points: LinePoint[] = [];
  for (const item of raw) {
    if (!isRecord(item)) continue;
    const x = intCoord(item.x);
    const y = intCoord(item.y);
    if (x === null || y === null) continue;
    points.push({ x: Math.max(0, baseX + x), y: Math.max(0, baseY + y) });
  }
  return points;
};

// 列 / 行 / 字号：非正数退到默认值
const count = (value: unknown, fallback: number) => {
  const n = Math.round(Number(value));
  return Number.isFinite(n) && n > 0 ? n : fallback;
};

// key 只接受规范的非负整数坐标，避免 "a" / "1,2,3" 这类值在 parseKey 里变成 NaN
const CELL_KEYS = /^(0|[1-9]\d*),(0|[1-9]\d*)$/;

const cellCoords = (key: string): [number, number] | null => {
  const match = CELL_KEYS.exec(key);
  if (!match) return null;
  const x = Number(match[1]);
  const y = Number(match[2]);
  return Number.isSafeInteger(x) && Number.isSafeInteger(y) ? [x, y] : null;
};

// 单元格校正：字符槽取一个完整字素簇，空条目与坏字段不落盘
const sanitizeCell = (raw: unknown): CellStyle | null => {
  const style = sanitizeCellStyle(raw);
  if (!style) return null;
  if (typeof style.ch === 'string') style.ch = sanitizeChar(style.ch);
  return isBlankStyle(style) ? null : style;
};

export const sanitizeCells = (raw: Record<string, unknown>): Record<string, CellStyle> => {
  const cells: Record<string, CellStyle> = {};
  for (const [key, value] of Object.entries(raw)) {
    const coords = cellCoords(key);
    if (!coords) continue;
    const style = sanitizeCell(value);
    if (!style) continue;
    cells[cellKey(coords[0], coords[1])] = style;
  }
  return cells;
};

// 字段不合格的图层直接丢掉：缺 cells 的栅格与缺 text 的文本会在合成时抛错
const sanitizeLayer = (raw: unknown, ids: Set<string>): Layer | null => {
  if (!isRecord(raw) || !LAYER_TYPES.has(raw.type as string)) return null;
  const base = {
    id: takeId(raw.id, ids),
    name: typeof raw.name === 'string' && raw.name ? raw.name : '图层',
    visible: raw.visible !== false,
    locked: raw.locked === true,
  };
  switch (raw.type) {
    case 'raster':
      return isRecord(raw.cells)
        ? { ...base, type: 'raster', cells: sanitizeCells(raw.cells) }
        : null;
    case 'text': {
      const art = sanitizeArtText(raw.art);
      return typeof raw.text === 'string' ? {
        ...base,
        type: 'text',
        x: coord(raw.x),
        y: coord(raw.y),
        w: coord(raw.w),
        text: raw.text,
        align: raw.align === 'center' || raw.align === 'right' ? raw.align : 'left',
        wrap: raw.wrap === true,
        style: sanitizeAttrStyle(raw.style) ?? {},
        ...(art ? { art } : {}),
      } : null;
    }
    case 'shape': {
      const w = coord(raw.w);
      const h = coord(raw.h);
      if (w <= 0 || h <= 0) return null;
      const kind: ShapeKind = raw.kind === 'ellipse' || raw.kind === 'triangle' ? raw.kind : 'rect';
      return {
        ...base,
        type: 'shape',
        kind,
        x: coord(raw.x),
        y: coord(raw.y),
        w,
        h,
        variant: strokeVariantOf(kind, raw.variant) ?? strokeVariantsFor(kind)[0],
        frame: sanitizeAttrStyle(raw.frame),
        fill: sanitizeCell(raw.fill),
      };
    }
    case 'line': {
      const kind = readLineKind(raw.kind);
      let points = readLinePoints(raw.points, coord(raw.x), coord(raw.y));
      if (kind === 'straight') {
        points = points.length >= 2 ? [points[0], points[points.length - 1]] : [];
      } else if (kind === 'bezier') {
        points = points.slice(0, 3);
      }
      // 缩放可以把线合法压到单格，这里只按点数收口，保留与编辑器一致的状态
      if (points.length < (kind === 'bezier' ? 3 : 2)) return null;
      const geometry = normalizeLinePoints(points);
      const style = sanitizeCellStyle(raw.style) ?? {};
      if (typeof style.ch === 'string') style.ch = sanitizeChar(style.ch);
      return {
        ...base,
        type: 'line',
        kind,
        x: geometry.x,
        y: geometry.y,
        w: geometry.w,
        h: geometry.h,
        points: geometry.points,
        style,
      };
    }
    case 'group':
      return { ...base, type: 'group', children: sanitizeLayers(raw.children, ids) };
    default:
      return null;
  }
};

export const sanitizeLayers = (raw: unknown, ids = new Set<string>()): Layer[] => {
  if (!Array.isArray(raw)) return [];
  const layers: Layer[] = [];
  for (const value of raw) {
    const layer = sanitizeLayer(value, ids);
    if (layer) layers.push(layer);
  }
  return layers;
};

const sanitizeCanvas = (raw: unknown, index: number, ids: Set<string>): CanvasDoc | null => {
  if (!isRecord(raw)) return null;
  const defaultFg = sanitizeColorRef(raw.defaultFg);
  return {
    id: takeId(raw.id, ids),
    name: typeof raw.name === 'string' && raw.name ? raw.name : `画布 ${index + 1}`,
    cols: clamp(count(raw.cols, 120), 20, 200),
    rows: clamp(count(raw.rows, 30), 10, 80),
    fontSize: clamp(count(raw.fontSize, 16), 12, 22),
    theme: getTheme(typeof raw.theme === 'string' ? raw.theme : '').id,
    ...(defaultFg ? { defaultFg } : {}),
    layers: normalizeGroups(sanitizeLayers(raw.layers)),
  };
};

const sanitizeDefs = (raw: unknown): ComponentDef[] => {
  if (!Array.isArray(raw)) return [];
  const defs: ComponentDef[] = [];
  const ids = new Set<string>();
  for (const value of raw) {
    if (!isRecord(value) || !isRecord(value.group)) continue;
    const group = sanitizeLayer(value.group, new Set<string>());
    if (!group || group.type !== 'group' || !group.children.length) continue;
    const name = typeof value.name === 'string' && value.name ? value.name : '组件';
    group.name = name;
    group.visible = true;
    group.locked = false;
    defs.push({
      id: takeId(value.id, ids),
      name,
      group,
    });
  }
  return defs;
};

const sanitizePresetBase = (raw: Record<string, unknown>) => ({
  id: typeof raw.id === 'string' && raw.id ? raw.id : uid(),
  pinned: raw.pinned === true,
  locked: raw.locked === true,
  ...(typeof raw.name === 'string' && raw.name.trim()
    ? { name: raw.name.trim().slice(0, PRESET_NAME_LIMIT) }
    : {}),
});

const sanitizePresetColors = (raw: unknown): PresetColor[] => {
  if (!Array.isArray(raw)) return [];
  const out: PresetColor[] = [];
  const ids = new Set<string>();
  const values = new Set<string>();
  for (const value of raw) {
    if (!isRecord(value)) continue;
    const ref = sanitizeColorRef(value.ref);
    if (!ref) continue;
    const plain = plainColorRef(ref);
    const key = colorRefKey(plain);
    const base = sanitizePresetBase(value);
    if (ids.has(base.id) || values.has(key)) continue;
    ids.add(base.id);
    values.add(key);
    out.push({ ...base, ref: plain });
    if (out.length >= PRESET_LIMIT) break;
  }
  return out;
};

const sanitizePresetStyles = (raw: unknown): PresetStyle[] => {
  if (!Array.isArray(raw)) return [];
  const out: PresetStyle[] = [];
  const ids = new Set<string>();
  const values = new Set<string>();
  for (const value of raw) {
    if (!isRecord(value)) continue;
    const style = sanitizeAttrStyle(value.style);
    if (!style) continue;
    const plain = stripStyle(style);
    const key = styleKey(plain);
    const base = sanitizePresetBase(value);
    if (ids.has(base.id) || values.has(key)) continue;
    ids.add(base.id);
    values.add(key);
    out.push({ ...base, style: plain });
    if (out.length >= PRESET_LIMIT) break;
  }
  return out;
};

const sanitizePresets = (raw: unknown): PresetLibrary => {
  const source = isRecord(raw) ? raw : {};
  return {
    colors: sanitizePresetColors(source.colors),
    styles: sanitizePresetStyles(source.styles),
  };
};

// 导入门槛：骨架都不像工程文件就拒绝，避免空壳覆盖当前项目
export const isProjectDoc = (raw: unknown): boolean => (
  isRecord(raw)
  && typeof raw.name === 'string'
  && Array.isArray(raw.canvases)
  && raw.canvases.length > 0
  && raw.canvases.every((canvas: unknown) => (
    isRecord(canvas)
    && Array.isArray(canvas.layers)
    && isNumber(canvas.cols)
    && isNumber(canvas.rows)
  ))
);

// 本地存档与导入文件共用：结构不合格的内容在这里被修正或丢弃
export const sanitizeProject = (raw: unknown): ProjectDoc | null => {
  if (!isRecord(raw) || !Array.isArray(raw.canvases)) return null;
  const canvasIds = new Set<string>();
  const canvases = raw.canvases
    .map((canvas, index) => sanitizeCanvas(canvas, index, canvasIds))
    .filter((canvas): canvas is CanvasDoc => canvas !== null);
  if (!canvases.length) return null;
  const activeCanvasId = typeof raw.activeCanvasId === 'string'
    && canvases.some((canvas) => canvas.id === raw.activeCanvasId)
    ? raw.activeCanvasId
    : canvases[0].id;
  return {
    id: typeof raw.id === 'string' && raw.id ? raw.id : uid(),
    name: typeof raw.name === 'string' && raw.name ? raw.name : '未命名项目',
    createdAt: isNumber(raw.createdAt) ? raw.createdAt : Date.now(),
    updatedAt: isNumber(raw.updatedAt) ? raw.updatedAt : Date.now(),
    canvases,
    components: sanitizeDefs(raw.components),
    presets: sanitizePresets(raw.presets),
    activeCanvasId,
  };
};

export interface StoredProject {
  project: ProjectDoc;
  // 本地存档解析失败时的原始内容；非空表示先停写，等用户下载或确认新建
  corrupt: string | null;
}

// 纯解码：本地存档与损坏兜底共用，损坏时只给临时项目，不覆盖原始内容
export const decodeStoredProject = (raw: string): StoredProject => {
  try {
    const project = sanitizeProject(JSON.parse(raw));
    if (project) return { project, corrupt: null };
  } catch {
    // 下面统一按损坏处理
  }
  return { project: newProject(), corrupt: raw };
};

export const loadStored = (): StoredProject => {
  const raw = storage.read(PROJECT_KEY);
  return raw ? decodeStoredProject(raw) : { project: newProject(), corrupt: null };
};

export const saveDocs = (project: ProjectDoc): boolean => storage.write(PROJECT_KEY, JSON.stringify(project));
