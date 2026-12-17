import type {
  ArtText,
  CanvasDoc,
  CellStyle,
  ColorRef,
  ColorSlot,
  ProjectDoc,
  Rect,
} from '../../types';
import { rgbToHex } from '../../themes';
import { sanitizeChar } from '../../core/geometry';
import type { EditorState } from '../store/types';
import { snapshot } from '../store/runtime';
import { activeCanvasOf } from '../store/selectors';
import type { LayerLocation } from '../model/tree';
import { findLocationInCanvas } from '../model/tree';
import type { ArtValue, AttrValue, CellValue, ColorInput, ColorRefInput, Selection } from './types';

// Design API 的宿主：文档读写、撤销事务与 UI 状态都由宿主提供，API 不直接碰 store

export interface SelectionPatch {
  canvasId: string;
  layerIds: string[];
  activeLayerId: string | null;
  region: Rect | null;
  groupPath: string[];
}

/** 一次预览要写入的图片；base64 只交给宿主，不进 code 程序 */
export interface PreviewImageInput {
  canvasId: string;
  base64: string;
  mime: string;
  width: number;
  height: number;
  scale: number;
}

export interface WrittenImage {
  name: string;
  bytes: number;
}

export interface DesignHost {
  state(): EditorState;
  setProject(project: ProjectDoc): void;
  // 只切换活动画布并重绘；宿主负责把该 UI 状态排除在撤销之外
  setActiveCanvas(canvasId: string): void;
  setSelection(patch: SelectionPatch): void;
  begin(): void;
  commit(): void;
  mark(area?: Rect): void;
  /** 写入图片文件并返回文件名；未提供时预览只能返回文本 */
  writeImage?(input: PreviewImageInput): Promise<WrittenImage>;
}

export type DesignErrorCode =
  | 'canvas-not-found'
  | 'canvas-last'
  | 'layer-not-found'
  | 'layer-locked'
  | 'layer-type'
  | 'parent-not-found'
  | 'parent-locked'
  | 'group-cycle'
  | 'out-of-bounds'
  | 'invalid-argument'
  | 'theme-not-found'
  | 'component-not-found'
  | 'limit-exceeded'
  | 'internal';

export class DesignError extends Error {
  readonly code: DesignErrorCode;

  constructor(code: DesignErrorCode, message: string) {
    super(`[${code}] ${message}`);
    this.name = 'DesignError';
    this.code = code;
  }
}

export const assertLimit = (count: number, limit: number, label: string) => {
  if (count > limit) {
    throw new DesignError('limit-exceeded', `${label}最多 ${limit} 个，本次 ${count} 个`);
  }
};

export interface DesignContext {
  host: DesignHost;
  project(): ProjectDoc;
  write(fn: (draft: ProjectDoc) => Rect | void): void;
}

// 写操作：begin 幂等，一次 mark；commit 由调用方（run_code 事务或 UI）控制
export const createDesignContext = (host: DesignHost): DesignContext => {
  const project = () => host.state().project;
  const write = (fn: (draft: ProjectDoc) => Rect | void) => {
    host.begin();
    const draft = snapshot(project());
    const area = fn(draft);
    host.setProject(draft);
    host.mark(area || undefined);
  };
  return { host, project, write };
};

export interface ProjectLayer {
  canvas: CanvasDoc;
  location: LayerLocation;
}

export const findLayerInProject = (project: ProjectDoc, id: string): ProjectLayer | null => {
  for (const canvas of project.canvases) {
    const location = findLocationInCanvas(canvas, id);
    if (location) return { canvas, location };
  }
  return null;
};

export const findCanvas = (project: ProjectDoc, id: string): CanvasDoc | undefined =>
  project.canvases.find((canvas) => canvas.id === id);

export const requireCanvas = (project: ProjectDoc, id: string): CanvasDoc => {
  const canvas = findCanvas(project, id);
  if (!canvas) throw new DesignError('canvas-not-found', `画布 ${id} 不存在`);
  return canvas;
};

export const requireLayer = (project: ProjectDoc, id: string): ProjectLayer => {
  const found = findLayerInProject(project, id);
  if (!found) throw new DesignError('layer-not-found', `图层 ${id} 不存在`);
  return found;
};

export const activeCanvasIdOf = (state: EditorState): string => activeCanvasOf(state.project).id;

export const selectionOf = (state: EditorState): Selection => ({
  canvasId: activeCanvasIdOf(state),
  layerIds: state.selectedIds,
  activeLayerId: state.activeLayerId,
  region: state.region,
});

// ───────────────── 颜色与样式 ─────────────────

export const colorRefOfInput = (value: ColorRefInput): ColorRef => {
  if (typeof value === 'number') return { kind: 'palette', index: value };
  const hex = value.slice(1);
  return {
    kind: 'rgb',
    r: Number.parseInt(hex.slice(0, 2), 16),
    g: Number.parseInt(hex.slice(2, 4), 16),
    b: Number.parseInt(hex.slice(4, 6), 16),
  };
};

export const colorSlotOfInput = (value: ColorInput): ColorSlot =>
  value === 'default' ? 'default' : colorRefOfInput(value);

function colorInputOfSlot(value: ColorSlot): ColorInput;
function colorInputOfSlot(value?: ColorSlot): ColorInput | undefined;
function colorInputOfSlot(value?: ColorSlot): ColorInput | undefined {
  if (value === undefined) return undefined;
  if (value === 'default') return 'default';
  return value.kind === 'palette'
    ? value.index
    : rgbToHex(value.r, value.g, value.b) as ColorRefInput;
}

export const colorRefInputOfRef = (value: ColorRef): ColorRefInput =>
  value.kind === 'palette'
    ? value.index
    : rgbToHex(value.r, value.g, value.b) as ColorRefInput;

export const cellStyleOfInput = (value: CellValue): CellStyle => {
  const style: CellStyle = {};
  if (value.ch !== undefined) style.ch = sanitizeChar(value.ch);
  if (value.fg !== undefined) style.fg = colorSlotOfInput(value.fg);
  if (value.bg !== undefined) style.bg = colorSlotOfInput(value.bg);
  if (value.bold !== undefined) style.bold = value.bold;
  if (value.dim !== undefined) style.dim = value.dim;
  if (value.italic !== undefined) style.italic = value.italic;
  if (value.inverse !== undefined) style.inverse = value.inverse;
  if (value.conceal !== undefined) style.conceal = value.conceal;
  if (value.strikethrough !== undefined) style.strikethrough = value.strikethrough;
  if (value.overline !== undefined) style.overline = value.overline;
  if (value.box !== undefined) style.box = value.box;
  if (value.blink !== undefined) style.blink = value.blink;
  if (value.underline !== undefined) style.underline = value.underline;
  if (value.underlineColor !== undefined) style.underlineColor = colorSlotOfInput(value.underlineColor);
  if (value.script !== undefined) style.script = value.script;
  return style;
};

export const attrStyleOfInput = (value: AttrValue): CellStyle =>
  cellStyleOfInput(value as CellValue);

export const cellValueOfStyle = (style: CellStyle): CellValue => {
  const value: CellValue = {};
  if (style.ch !== undefined) value.ch = style.ch;
  if (style.fg !== undefined) value.fg = colorInputOfSlot(style.fg);
  if (style.bg !== undefined) value.bg = colorInputOfSlot(style.bg);
  if (style.bold !== undefined) value.bold = style.bold;
  if (style.dim !== undefined) value.dim = style.dim;
  if (style.italic !== undefined) value.italic = style.italic;
  if (style.inverse !== undefined) value.inverse = style.inverse;
  if (style.conceal !== undefined) value.conceal = style.conceal;
  if (style.strikethrough !== undefined) value.strikethrough = style.strikethrough;
  if (style.overline !== undefined) value.overline = style.overline;
  if (style.box !== undefined) value.box = style.box;
  if (style.blink !== undefined) value.blink = style.blink;
  if (style.underline !== undefined) value.underline = style.underline;
  if (style.underlineColor !== undefined) value.underlineColor = colorInputOfSlot(style.underlineColor);
  if (style.script !== undefined) value.script = style.script;
  return value;
};

export const attrValueOfStyle = (style: CellStyle): AttrValue => {
  const value = cellValueOfStyle(style);
  delete value.ch;
  return value;
};

export const artTextOfInput = (value: ArtValue): ArtText => ({
  face: value.face,
  scale: value.scale ?? 1,
  tracking: value.tracking ?? 1,
  lineGap: value.lineGap ?? 0,
  ...(value.fill !== undefined ? { fill: colorRefOfInput(value.fill) } : {}),
  ...(value.shadowColor !== undefined ? { shadowColor: colorSlotOfInput(value.shadowColor) } : {}),
});

export const artValueOfText = (art?: ArtText): ArtValue | null => {
  if (!art) return null;
  return {
    face: art.face,
    scale: art.scale,
    tracking: art.tracking as ArtValue['tracking'],
    lineGap: art.lineGap as ArtValue['lineGap'],
    ...(art.fill ? { fill: colorInputOfSlot(art.fill) as ColorRefInput } : {}),
    ...(art.shadowColor !== undefined ? { shadowColor: colorInputOfSlot(art.shadowColor) } : {}),
  };
};
