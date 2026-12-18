import type { LayerType, Rect, StrokeVariant } from '../../types';

// Design API 的对外类型：输入用友好格式，输出与输入可直接互写

export type { LayerType, Rect, StrokeVariant };

export type ColorRefInput = number | `#${string}`;
export type ColorInput = ColorRefInput | 'default';

export interface CellValue {
  ch?: string;
  fg?: ColorInput;
  bg?: ColorInput;
  bold?: boolean;
  dim?: boolean;
  italic?: boolean;
  inverse?: boolean;
  conceal?: boolean;
  strikethrough?: boolean;
  overline?: boolean;
  box?: 'none' | 'framed' | 'encircled';
  blink?: 'none' | 'slow' | 'rapid';
  underline?: 'none' | 'single' | 'double' | 'curly' | 'dotted' | 'dashed';
  underlineColor?: ColorInput;
  script?: 'none' | 'super' | 'sub';
}

export type AttrValue = Omit<CellValue, 'ch'>;

export interface ArtValue {
  face: 'block' | 'slant' | 'shadow' | 'extrude';
  scale?: 1 | 2;
  tracking?: 0 | 1 | 2 | 3;
  lineGap?: 0 | 1 | 2 | 3;
  fill?: ColorRefInput;
  shadowColor?: ColorInput;
}

export interface Point {
  x: number;
  y: number;
}

export interface ProjectInfo {
  id: string;
  name: string;
  activeCanvasId: string;
  createdAt: number;
  updatedAt: number;
  canvases: CanvasSummary[];
  components: ComponentSummary[];
  themes: ThemeSummary[];
  activeTheme: ThemePalette;
  selection: Selection;
  limits: {
    cols: [number, number];
    rows: [number, number];
    fontSize: [number, number];
  };
}

export interface CanvasSummary {
  id: string;
  name: string;
  cols: number;
  rows: number;
  fontSize: number;
  theme: string;
  layerCount: number;
}

export interface CanvasDetail extends CanvasSummary {
  defaultFg?: ColorRefInput;
  layers: LayerNode[];
}

export interface ThemeSummary {
  id: string;
  name: string;
  bg: string;
  fg: string;
}

export interface ThemePalette extends ThemeSummary {
  ansi: string[];
}

export interface Selection {
  canvasId: string;
  layerIds: string[];
  activeLayerId: string | null;
  region: Rect | null;
}

export interface ComponentSummary {
  id: string;
  name: string;
  width: number;
  height: number;
  memberCount: number;
}

export interface LayerBaseInfo {
  id: string;
  name: string;
  visible: boolean;
  locked: boolean;
  parentId: string | null;
  bounds: Rect;
}

export type LayerNode =
  | (LayerBaseInfo & { type: 'raster'; cellCount: number })
  | (LayerBaseInfo & {
    type: 'text';
    text: string;
    art: ArtValue | null;
    align: 'left' | 'center' | 'right';
    wrap: boolean;
  })
  | (LayerBaseInfo & {
    type: 'shape';
    kind: 'rect' | 'ellipse' | 'triangle';
    variant: StrokeVariant;
    frame: boolean;
    fill: boolean;
  })
  | (LayerBaseInfo & {
    type: 'line';
    kind: 'straight' | 'polyline' | 'bezier';
    pointCount: number;
  })
  | (LayerBaseInfo & { type: 'group'; children: LayerNode[] });

export type LayerDetail =
  | (LayerBaseInfo & { type: 'raster'; index: number; cellCount: number })
  | (LayerBaseInfo & {
    type: 'text';
    index: number;
    x: number;
    y: number;
    w: number;
    text: string;
    align: 'left' | 'center' | 'right';
    wrap: boolean;
    style: AttrValue;
    art: ArtValue | null;
  })
  | (LayerBaseInfo & {
    type: 'shape';
    index: number;
    x: number;
    y: number;
    w: number;
    h: number;
    kind: 'rect' | 'ellipse' | 'triangle';
    variant: StrokeVariant;
    frame: AttrValue | null;
    fill: CellValue | null;
  })
  | (LayerBaseInfo & {
    type: 'line';
    index: number;
    x: number;
    y: number;
    w: number;
    h: number;
    kind: 'straight' | 'polyline' | 'bezier';
    points: Point[];
    style: CellValue;
  })
  | (LayerBaseInfo & { type: 'group'; index: number; children: LayerNode[] });

export interface CreatedLayer {
  id: string;
  type: LayerType;
  name: string;
  bounds: Rect;
}

export interface CellReadResult {
  layerId: string;
  rect: Rect;
  cells: Array<{ x: number; y: number; value: CellValue }>;
  truncated: boolean;
}

export interface PaintResult {
  layerId: string;
  count: number;
  bounds: Rect;
}

export interface PreviewResult {
  canvasId: string;
  cols: number;
  rows: number;
  text: string;
  styles?: string[];
  image?: PreviewImageMeta;
  truncated: boolean;
}

/** 预览图的落盘结果；base64 只交给宿主，不返回 code 程序 */
export interface PreviewImageMeta {
  name: string;
  width: number;
  height: number;
  scale: number;
  bytes: number;
}

export interface IdBoundsResult {
  id: string;
  bounds: Rect;
}

// ───────────────── 写入参数 ─────────────────

export interface CanvasSpec {
  name?: string;
  cols?: number;
  rows?: number;
  fontSize?: number;
  theme?: string;
  defaultFg?: ColorRefInput;
  activate?: boolean;
}

export interface CanvasPatch {
  name?: string;
  cols?: number;
  rows?: number;
  fontSize?: number;
  theme?: string;
  defaultFg?: ColorRefInput | null;
}

export interface LayerSpecBase {
  name?: string;
  parentId?: string | null;
}

export interface RasterSpec extends LayerSpecBase {
  type: 'raster';
  cells?: Array<{ x: number; y: number; value: CellValue }>;
}

export interface TextSpec extends LayerSpecBase {
  type: 'text';
  x: number;
  y: number;
  text: string;
  w?: number;
  align?: 'left' | 'center' | 'right';
  wrap?: boolean;
  style?: AttrValue;
  art?: ArtValue | null;
}

export interface ShapeSpec extends LayerSpecBase {
  type: 'shape';
  kind?: 'rect' | 'ellipse' | 'triangle';
  x: number;
  y: number;
  w: number;
  h: number;
  variant?: StrokeVariant;
  frame?: AttrValue | null;
  fill?: CellValue | null;
}

export interface LineSpec extends LayerSpecBase {
  type: 'line';
  kind: 'straight' | 'polyline' | 'bezier';
  points: Point[];
  style?: CellValue;
}

export type LayerSpec = RasterSpec | TextSpec | ShapeSpec | LineSpec;

export interface LayerPatch {
  id: string;
  name?: string;
  visible?: boolean;
  locked?: boolean;
  x?: number;
  y?: number;
  w?: number;
  h?: number;
  text?: string;
  align?: 'left' | 'center' | 'right';
  wrap?: boolean;
  style?: CellValue;
  art?: ArtValue | null;
  kind?: 'rect' | 'ellipse' | 'triangle';
  variant?: StrokeVariant;
  frame?: AttrValue | null;
  fill?: CellValue | null;
  points?: Point[];
}

export interface LayerMoveTarget {
  parentId: string | null;
  index?: number;
}

export type PixelMode = 'merge' | 'replace';

export interface CellEraseTarget {
  rect?: Rect | null;
  cells?: Point[];
}

export interface PreviewOptions {
  rect?: Rect;
  ruler?: boolean;
  styles?: 'none' | 'runs';
  maxChars?: number;
  image?: boolean;
  scale?: 1 | 2 | 4;
  transparent?: boolean;
  scanlines?: boolean;
}

export interface ComponentSaveSpec {
  name?: string;
  canvasId?: string | null;
  layerIds: string[];
}

export interface ComponentInsertSpec {
  id: string;
  canvasId?: string | null;
  x?: number;
  y?: number;
  parentId?: string | null;
}

export interface SelectionInput {
  canvasId?: string | null;
  layerIds?: string[];
  activeLayerId?: string | null;
  region?: Rect | null;
}

export const LIMITS = {
  cols: [20, 200] as [number, number],
  rows: [10, 80] as [number, number],
  fontSize: [12, 22] as [number, number],
  createLayers: 100,
  updateLayers: 100,
  paintCells: 5000,
  readCells: 2000,
  previewChars: 20000,
  previewImagePixels: 16000000,
  previewImageBytes: 2 * 1024 * 1024,
  componentLayers: 100,
} as const;
