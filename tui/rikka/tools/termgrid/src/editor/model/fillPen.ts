import type { FillNib, FillPen, FillSize, Rect } from '../../types';
import { brushRect } from './brush';

// 填充笔的八档字形：高从底往上涨，宽从左往右涨；反向用补字形 + inverse
export const HEIGHT_GLYPHS = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'] as const;
export const WIDTH_GLYPHS = ['▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'] as const;

export const FILL_SQUARE_SIZES: readonly FillSize[] = [1, 2, 3, 4, 5];

export const FILL_NIBS: readonly FillNib[] = [
  ...FILL_SQUARE_SIZES.map((size) => ({ kind: 'square' as const, size })),
  { kind: 'height' },
  { kind: 'width' },
  { kind: 'quadrant' },
];

export const FILL_PEN_DEFAULT: FillPen = { nib: { kind: 'square', size: 1 } };

export type FillLevel = 1 | 2 | 3 | 4 | 5 | 6 | 7 | 8;

export type FillEdge = 'top' | 'bottom' | 'left' | 'right';

export interface FillStamp {
  rect: Rect;
  glyph: string;
  inverse: boolean;
}

const clampLevel = (value: number): FillLevel => {
  if (!Number.isFinite(value)) return 1;
  return Math.min(8, Math.max(1, Math.ceil(value))) as FillLevel;
};

// 高度级别：1 是贴底 1/8，8 是整格
export const heightLevel = (fy: number): FillLevel => clampLevel((1 - fy) * 8);

// 宽度级别：1 是贴左 1/8，8 是整格
export const widthLevel = (fx: number): FillLevel => clampLevel(fx * 8);

export const heightGlyph = (level: FillLevel): string => HEIGHT_GLYPHS[level - 1];

export const widthGlyph = (level: FillLevel): string => WIDTH_GLYPHS[level - 1];

// 指针落在哪一半：中线归下/右，保证悬停与按下同一判据
export const edgeFor = (nib: FillNib, fx: number, fy: number): FillEdge => {
  if (nib.kind === 'height') return fy < 0.5 ? 'top' : 'bottom';
  if (nib.kind === 'width') return fx < 0.5 ? 'left' : 'right';
  return 'bottom';
};

export const quadrantGlyph = (fx: number, fy: number): string => {
  const top = fy < 0.5;
  const left = fx < 0.5;
  if (top) return left ? '▘' : '▝';
  return left ? '▖' : '▗';
};

export const nibKey = (nib: FillNib): string =>
  nib.kind === 'square' ? `square:${nib.size}` : nib.kind;

export const nibLabel = (nib: FillNib): string => {
  switch (nib.kind) {
    case 'square': return `方 ${nib.size}`;
    case 'height': return '高';
    case 'width': return '宽';
    case 'quadrant': return '象限';
  }
};

export const isFillComplementGlyph = (ch: string | undefined): boolean =>
  !!ch && ch !== '█' && (
    (HEIGHT_GLYPHS as readonly string[]).includes(ch)
    || (WIDTH_GLYPHS as readonly string[]).includes(ch)
  );

export const snapFillNib = (value: unknown): FillNib => {
  if (!value || typeof value !== 'object') return FILL_PEN_DEFAULT.nib;
  const kind = (value as { kind?: unknown }).kind;
  if (kind === 'height' || kind === 'width' || kind === 'quadrant') return { kind };
  if (kind === 'square') {
    const size = (value as { size?: unknown }).size;
    if (typeof size === 'number' && FILL_SQUARE_SIZES.includes(size as FillSize)) {
      return { kind: 'square', size: size as FillSize };
    }
  }
  return FILL_PEN_DEFAULT.nib;
};

// 正反向统一在这里收口：正向直接取字形，反向取补字形并交给 inverse 交换 fg/bg
export const fillStamp = (
  nib: FillNib,
  x: number,
  y: number,
  fx: number,
  fy: number,
  edge: FillEdge,
  level?: FillLevel,
): FillStamp => {
  if (nib.kind === 'square') {
    return { rect: brushRect(nib.size, x, y), glyph: '█', inverse: false };
  }
  if (nib.kind === 'quadrant') {
    return { rect: { x, y, w: 1, h: 1 }, glyph: quadrantGlyph(fx, fy), inverse: false };
  }

  const forward = nib.kind === 'height' ? edge === 'bottom' : edge === 'left';
  const resolved = level ?? (nib.kind === 'height'
    ? (edge === 'top' ? heightLevel(1 - fy) : heightLevel(fy))
    : (edge === 'right' ? widthLevel(1 - fx) : widthLevel(fx)));
  const rect = { x, y, w: 1, h: 1 };

  if (forward) {
    const glyph = nib.kind === 'height' ? heightGlyph(resolved) : widthGlyph(resolved);
    return { rect, glyph, inverse: false };
  }
  if (resolved === 8) return { rect, glyph: '█', inverse: false };

  const complement = (8 - resolved) as FillLevel;
  const glyph = nib.kind === 'height' ? heightGlyph(complement) : widthGlyph(complement);
  return { rect, glyph, inverse: true };
};

// 幽灵字只由字形与 inverse 决定：同字形的移动不必刷新 hover，用它给 pointermove 去重
export const fillPreviewKey = (nib: FillNib, fx: number, fy: number): string => {
  if (nib.kind === 'square') return '█';
  const stamp = fillStamp(nib, 0, 0, fx, fy, edgeFor(nib, fx, fy));
  return stamp.inverse ? `${stamp.glyph}:inv` : stamp.glyph;
};
