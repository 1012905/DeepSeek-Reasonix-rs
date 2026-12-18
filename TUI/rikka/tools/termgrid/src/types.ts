export interface Rect {
  x: number;
  y: number;
  w: number;
  h: number;
}

// 重绘行带：横向一律整行，纵向是 [y, y + h)
// 横向裁到任意列会把跨格字形切开（宽字符占两格），所以重绘粒度只到行
export interface RowBand {
  y: number;
  h: number;
}

// ───────────────── 三态 ─────────────────
// 每个槽只有三种状态：字段缺省 = 不设，具体值 = 生效，枚举里的 none / 'default' / false = 置空

// 具体色的引用方式：调色板索引按主题求值，24bit RGB 固定
// presetId 是当前槽引用的预设颜色；跟值一起走，渲染与判等都不看它
export type ColorRef = (
  | { kind: 'palette'; index: number }
  | { kind: 'rgb'; r: number; g: number; b: number }
) & { presetId?: string };

// 缺省 = 不设，'default' = 置空回主题默认
export type ColorSlot = ColorRef | 'default';

const isChannel = (value: unknown): value is number =>
  Number.isInteger(value) && (value as number) >= 0 && (value as number) <= 255;

// 只留合法字段；预设 id 作为可选元数据一起校验
export const sanitizeColorRef = (value: unknown): ColorRef | null => {
  if (!value || typeof value !== 'object') return null;
  const raw = value as Record<string, unknown>;
  let ref: ColorRef;
  if (raw.kind === 'palette' && isChannel(raw.index)) {
    ref = { kind: 'palette', index: raw.index };
  } else if (raw.kind === 'rgb' && isChannel(raw.r) && isChannel(raw.g) && isChannel(raw.b)) {
    ref = { kind: 'rgb', r: raw.r, g: raw.g, b: raw.b };
  } else {
    return null;
  }
  if (typeof raw.presetId === 'string' && raw.presetId) ref.presetId = raw.presetId;
  return ref;
};

export const sanitizeColorSlot = (value: unknown): ColorSlot | undefined => {
  if (value === 'default') return 'default';
  return sanitizeColorRef(value) ?? undefined;
};

export const colorRefKey = (ref: ColorRef) =>
  ref.kind === 'palette' ? `palette:${ref.index}` : `rgb:${ref.r},${ref.g},${ref.b}`;

export const colorRefOf = (slot: ColorSlot | undefined): string | undefined =>
  typeof slot === 'object' ? slot.presetId : undefined;

export const plainColorRef = (ref: ColorRef): ColorRef =>
  ref.kind === 'palette'
    ? { kind: 'palette', index: ref.index }
    : { kind: 'rgb', r: ref.r, g: ref.g, b: ref.b };

export const withColorRefId = (ref: ColorRef, id?: string): ColorRef => {
  const next = plainColorRef(ref);
  if (id) next.presetId = id;
  return next;
};

export type BoxMode = 'none' | 'framed' | 'encircled';
export type BlinkMode = 'none' | 'slow' | 'rapid';
export type ScriptMode = 'none' | 'super' | 'sub';
export type UnderlineStyle = 'none' | 'single' | 'double' | 'curly' | 'dotted' | 'dashed';

// 一格的全部内容：字符槽 + 属性槽
export interface CellStyle {
  ch?: string;                  // 缺省 = 保留原字符，' ' = 置空成空格
  // 整份样式当前选中的预设样式；跟着值走，落格、复制与撤销都保留
  presetId?: string;
  fg?: ColorSlot;
  bg?: ColorSlot;

  bold?: boolean;
  dim?: boolean;
  italic?: boolean;
  inverse?: boolean;
  conceal?: boolean;
  strikethrough?: boolean;
  overline?: boolean;

  box?: BoxMode;
  blink?: BlinkMode;
  underline?: UnderlineStyle;
  underlineColor?: ColorSlot;
  script?: ScriptMode;
}

// 合成后的整份样式若仍与某个候选预设条目一致，才允许保留它的 id
export type StyleRefResolver<T extends object = CellStyle> =
  (style: T, candidates: readonly string[]) => string | undefined;

// 文本与图形边框只用属性槽，字符由文本内容或边框线型提供
export type AttrStyle = Omit<CellStyle, 'ch'>;

// 项目预设库：条目随项目保存，颜色与样式各一份；固定项不参与自动淘汰，锁定项只读值
export interface PresetEntry {
  id: string;
  pinned: boolean;
  locked: boolean;
  // 条目名字；空时由使用方回退到自动摘要，颜色预设不用
  name?: string;
}

export interface PresetColor extends PresetEntry {
  ref: ColorRef;
}

export interface PresetStyle extends PresetEntry {
  style: AttrStyle;
}

export interface PresetLibrary {
  colors: PresetColor[];
  styles: PresetStyle[];
}

export const PRESET_LIMIT = 16;
export const PRESET_NAME_LIMIT = 16;

export const emptyPresetLibrary = (): PresetLibrary => ({ colors: [], styles: [] });

// 只留属性槽，字符保持原值；只编辑属性的面板与新图层初始化都用它
export const attrsOf = (style: CellStyle): AttrStyle => {
  const attrs: CellStyle = { ...style };
  delete attrs.ch;
  return attrs as AttrStyle;
};

// 去派生字段，只留渲染与判等真正看的内容
export const stripStyle = <T extends CellStyle | AttrStyle>(style: T): T => {
  const next = { ...style } as Record<string, unknown>;
  delete next.presetId;
  for (const field of ['fg', 'bg', 'underlineColor'] as const) {
    const slot = next[field];
    if (slot && typeof slot === 'object') next[field] = plainColorRef(slot as ColorRef);
  }
  return next as T;
};

// 空格子：只忽略预设样式引用，其余字段都没有值；false / 'default' / 'none' 都算写进了格子
export const isBlankStyle = (style: CellStyle | AttrStyle): boolean => {
  if (!style) return true;
  const raw = style as Record<string, unknown>;
  for (const key in raw) {
    if (key !== 'presetId' && raw[key] !== undefined) return false;
  }
  return true;
};

export const withoutStyleRef = <T extends CellStyle | AttrStyle>(style: T): T => {
  const next = { ...style };
  delete next.presetId;
  return next;
};

export const withStyleRef = <T extends CellStyle | AttrStyle>(style: T, id?: string): T => {
  const next = { ...style };
  if (id) next.presetId = id;
  else delete next.presetId;
  return next;
};

export type SlotState = 'unset' | 'clear' | 'value';

// 字符槽的置空值就是一个真实空格
export const CLEAR_CHAR = ' ';

export const colorState = (value?: ColorSlot): SlotState =>
  value === undefined ? 'unset' : value === 'default' ? 'clear' : 'value';

export const flagState = (value?: boolean): SlotState =>
  value === undefined ? 'unset' : value ? 'value' : 'clear';

export const charState = (value?: string): SlotState =>
  value === undefined ? 'unset' : value === CLEAR_CHAR ? 'clear' : 'value';

export const modeState = (value?: string): SlotState =>
  value === undefined ? 'unset' : value === 'none' ? 'clear' : 'value';

// 11 张风格属性卡全「关」：只写属性槽，前景 / 背景等颜色槽仍不设
export const clearCardAttrs = (): AttrStyle => ({
  bold: false,
  dim: false,
  italic: false,
  inverse: false,
  conceal: false,
  strikethrough: false,
  overline: false,
  box: 'none',
  blink: 'none',
  underline: 'none',
  script: 'none',
});

// 全部属性置空，只留字符槽给调用方决定
export const clearAttrs = (): AttrStyle => ({
  fg: 'default',
  bg: 'default',
  underlineColor: 'default',
  ...clearCardAttrs(),
});

// 橡皮置空模式写入的格子：显式主题默认，挡住下层
export const clearStyle = (): CellStyle => ({
  ch: CLEAR_CHAR,
  ...clearAttrs(),
});

export const ATTR_FIELDS = [
  'fg', 'bg', 'bold', 'dim', 'italic', 'inverse', 'conceal',
  'strikethrough', 'overline', 'box', 'blink', 'underline', 'underlineColor', 'script',
] as const;

const ATTR_FIELD_SET = new Set<string>(ATTR_FIELDS);

// 整份替换：每个属性都出现在 patch 里，没写的显式写 undefined 让 applyStyle 删掉
export const stylePatch = (style: AttrStyle): Partial<AttrStyle> => {
  const patch: Record<string, unknown> = {};
  for (const key of ATTR_FIELDS) patch[key] = (style as Record<string, unknown>)[key];
  return patch as Partial<AttrStyle>;
};

// 同一份属性的判定：按固定字段序，缺省一律当 null；none / default 是显式的置空值，与不设不同
// 预设引用只是选中元数据，不参与判等
export const styleKey = (style: AttrStyle): string => {
  const plain = stripStyle(style) as Record<string, unknown>;
  return JSON.stringify(ATTR_FIELDS.map((key) => plain[key] ?? null));
};

const FLAG_FIELDS = ['bold', 'dim', 'italic', 'inverse', 'conceal', 'strikethrough', 'overline'] as const;
const BOX_MODES = new Set<string>(['none', 'framed', 'encircled']);
const BLINK_MODES = new Set<string>(['none', 'slow', 'rapid']);
const SCRIPT_MODES = new Set<string>(['none', 'super', 'sub']);
const UNDERLINE_STYLES = new Set<string>(['none', 'single', 'double', 'curly', 'dotted', 'dashed']);

// 落盘样式校正：只保留类型正确的已知字段
export const sanitizeAttrStyle = (value: unknown): AttrStyle | null => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return null;
  const raw = value as Record<string, unknown>;
  const style: AttrStyle = {};
  const fg = sanitizeColorSlot(raw.fg);
  if (fg !== undefined) style.fg = fg;
  const bg = sanitizeColorSlot(raw.bg);
  if (bg !== undefined) style.bg = bg;
  const underlineColor = sanitizeColorSlot(raw.underlineColor);
  if (underlineColor !== undefined) style.underlineColor = underlineColor;
  if (typeof raw.presetId === 'string' && raw.presetId) style.presetId = raw.presetId;
  for (const key of FLAG_FIELDS) {
    if (typeof raw[key] === 'boolean') style[key] = raw[key] as boolean;
  }
  if (BOX_MODES.has(raw.box as string)) style.box = raw.box as BoxMode;
  if (BLINK_MODES.has(raw.blink as string)) style.blink = raw.blink as BlinkMode;
  if (SCRIPT_MODES.has(raw.script as string)) style.script = raw.script as ScriptMode;
  if (UNDERLINE_STYLES.has(raw.underline as string)) style.underline = raw.underline as UnderlineStyle;
  return style;
};

// 单元格样式在属性槽之外多一个字符槽，ch 只接受字符串
export const sanitizeCellStyle = (value: unknown): CellStyle | null => {
  const style = sanitizeAttrStyle(value);
  if (!style) return null;
  const ch = (value as Record<string, unknown>).ch;
  return typeof ch === 'string' ? { ...style, ch } : style;
};

export const ART_FACES: ArtFace[] = ['block', 'slant', 'shadow', 'extrude'];
export const TEXT_FACES: TextFace[] = ['terminal', ...ART_FACES as TextFace[]];

const intInRange = (value: unknown, min: number, max: number, fallback: number) => {
  if (typeof value !== 'number' || !Number.isFinite(value)) return fallback;
  return Math.min(max, Math.max(min, Math.round(value)));
};

// 落盘与偏好共用：艺术字参数逐字段校正，缺失即终端字
export const sanitizeArtText = (value: unknown): ArtText | undefined => {
  if (!value || typeof value !== 'object' || Array.isArray(value)) return undefined;
  const raw = value as Record<string, unknown>;
  const face = ART_FACES.includes(raw.face as ArtFace) ? raw.face as ArtFace : 'block';
  const shadowColor = sanitizeColorSlot(raw.shadowColor);
  const fill = sanitizeColorRef(raw.fill);
  return {
    face,
    scale: raw.scale === 2 ? 2 : 1,
    tracking: intInRange(raw.tracking, 0, 3, 0),
    lineGap: intInRange(raw.lineGap, 0, 3, 0),
    ...(fill ? { fill } : {}),
    ...(typeof shadowColor === 'object' ? { shadowColor } : {}),
  };
};

// patch 语义：值为 undefined 表示把该属性设回不设，其余（含 false、''、'default'）都写入
// 改到属性槽却没有显式带上 presetId 时，引用失效，按自定义处理
export const applyStyle = <T extends object>(base: T, patch: Partial<T>): T => {
  const next = { ...base } as Record<string, unknown>;
  let touchesAttrs = false;
  let hasPresetRef = false;
  // for...in 不建键数组：合成与落笔的热路径，样式对象都很小且没有原型上的可枚举键
  for (const key in patch) {
    if (key === 'presetId') hasPresetRef = true;
    else if (ATTR_FIELD_SET.has(key)) touchesAttrs = true;
    const value = (patch as Record<string, unknown>)[key];
    if (value === undefined) delete next[key];
    else next[key] = value;
  }
  if (touchesAttrs && !hasPresetRef) delete next.presetId;
  return next as T;
};

// 合成语义：值为 undefined 表示不覆盖，下层的值透上来；presetId 是整份样式的引用，
// 合成后不能直接透传或覆盖，只有调用方按候选条目校验一致时才保留
export const mergeStyle = <T extends object>(
  base: T,
  patch: Partial<T>,
  resolveRef?: StyleRefResolver<T>,
): T => {
  const next = { ...base } as Record<string, unknown>;
  for (const key in patch) {
    if (key === 'presetId') continue;
    const value = (patch as Record<string, unknown>)[key];
    if (value === undefined) continue;
    next[key] = value;
  }
  delete next.presetId;
  if (resolveRef) {
    const candidates: string[] = [];
    for (const source of [patch, base] as Array<Partial<T>>) {
      const id = (source as Record<string, unknown>).presetId;
      if (typeof id === 'string' && id && !candidates.includes(id)) candidates.push(id);
    }
    if (candidates.length) {
      const id = resolveRef(next as T, candidates);
      if (id && candidates.includes(id)) next.presetId = id;
    }
  }
  return next as T;
};

export type LayerType = 'raster' | 'text' | 'shape' | 'line' | 'group';

export type ShapeKind = 'rect' | 'ellipse' | 'triangle';

// 描边预设：线宽、线型与弯角字形，值不变
export type StrokeVariant = 'single' | 'double' | 'round' | 'heavy' | 'dashed' | 'ascii';

interface LayerBase {
  id: string;
  name: string;
  visible: boolean;
  locked: boolean;
}

export interface RasterLayer extends LayerBase {
  type: 'raster';
  cells: Record<string, CellStyle>;
}

// 终端艺术字：字符当像素，多个格子拼出一个字形
export type ArtFace = 'block' | 'slant' | 'shadow' | 'extrude';
export type TextFace = 'terminal' | ArtFace;

export interface ArtText {
  face: ArtFace;
  scale: 1 | 2;
  tracking: number;
  lineGap: number;
  fill?: ColorRef;
  shadowColor?: ColorSlot;
}

export type TextAlign = 'left' | 'center' | 'right';
const TEXT_ALIGNS: TextAlign[] = ['left', 'center', 'right'];

// 文本工具第二栏的新建预设：只作用于新图层，不改已有图层
export interface TextPreset {
  scale: 1 | 2;
  tracking: number;
  lineGap: number;
  align: TextAlign;
  wrap: boolean;
  fill?: ColorRef;
}

export const TEXT_PRESET_DEFAULT: TextPreset = {
  scale: 1,
  tracking: 1,
  lineGap: 0,
  align: 'left',
  wrap: true,
};

export const sanitizeTextPreset = (value: unknown): TextPreset => {
  const raw = value && typeof value === 'object' ? value as Record<string, unknown> : {};
  const fill = sanitizeColorRef(raw.fill);
  return {
    scale: raw.scale === 2 ? 2 : 1,
    tracking: intInRange(raw.tracking, 0, 3, TEXT_PRESET_DEFAULT.tracking),
    lineGap: intInRange(raw.lineGap, 0, 3, TEXT_PRESET_DEFAULT.lineGap),
    align: TEXT_ALIGNS.includes(raw.align as TextAlign) ? raw.align as TextAlign : TEXT_PRESET_DEFAULT.align,
    wrap: typeof raw.wrap === 'boolean' ? raw.wrap : TEXT_PRESET_DEFAULT.wrap,
    ...(fill ? { fill } : {}),
  };
};

export interface TextLayer extends LayerBase {
  type: 'text';
  x: number;
  y: number;
  w: number;
  text: string;
  align: TextAlign;
  wrap: boolean;
  style: AttrStyle;
  art?: ArtText;
}

export interface ShapeLayer extends LayerBase {
  type: 'shape';
  kind: ShapeKind;
  x: number;
  y: number;
  w: number;
  h: number;
  variant: StrokeVariant;
  frame: AttrStyle | null;
  fill: CellStyle | null;
}

export type LineKind = 'straight' | 'polyline' | 'bezier';

export interface LinePoint {
  x: number;
  y: number;
}

// 线：点相对 x/y，字符由样式快照平铺，没有线型与边框填充
export interface LineLayer extends LayerBase {
  type: 'line';
  kind: LineKind;
  x: number;
  y: number;
  w: number;
  h: number;
  points: LinePoint[];
  style: CellStyle;
}

// 组只做容器：没有自己的几何与样式，包围盒由子树并集算出
export interface GroupLayer extends LayerBase {
  type: 'group';
  children: Layer[];
}

export type Layer = RasterLayer | TextLayer | ShapeLayer | LineLayer | GroupLayer;

export interface CanvasDoc {
  id: string;
  name: string;
  cols: number;
  rows: number;
  fontSize: number;
  theme: string;
  defaultFg?: ColorRef;
  layers: Layer[];
}

export interface ComponentDef {
  id: string;
  name: string;
  group: GroupLayer;
}

export interface ProjectDoc {
  id: string;
  name: string;
  createdAt: number;
  updatedAt: number;
  canvases: CanvasDoc[];
  components: ComponentDef[];
  presets: PresetLibrary;
  activeCanvasId: string;
}

export type ToolId =
  | 'select'
  | 'region'
  | 'pencil'
  | 'text'
  | 'shape'
  | 'line'
  | 'eraser'
  | 'picker';

export type EraserMode = 'clear' | 'delete';

export type Brush = CellStyle;

export type PenMode = 'custom' | 'fill' | 'shade';

export type FillSize = 1 | 2 | 3 | 4 | 5;

export type FillNib =
  | { kind: 'square'; size: FillSize }
  | { kind: 'height' }
  | { kind: 'width' }
  | { kind: 'quadrant' };

export interface FillPen {
  color?: ColorRef;
  nib: FillNib;
}

// 阴影笔只有一个颜色与一个整格阴影字，形状只有四种密度
export type ShadeGlyph = '░' | '▒' | '▓' | '█';

export interface ShadePen {
  glyph: ShadeGlyph;
  color?: ColorRef;
}

export const STYLE_FIELDS = [
  'ch', 'fg', 'bg', 'bold', 'dim', 'italic', 'inverse', 'conceal',
  'strikethrough', 'overline', 'box', 'blink', 'underline', 'underlineColor', 'script',
] as const;

export type StyleFieldKey = typeof STYLE_FIELDS[number];

export const cellKey = (x: number, y: number) => `${x},${y}`;

export const parseKey = (key: string): [number, number] => {
  const i = key.indexOf(',');
  return [Number(key.slice(0, i)), Number(key.slice(i + 1))];
};
