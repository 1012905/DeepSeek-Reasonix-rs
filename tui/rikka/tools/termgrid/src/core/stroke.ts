import type { ShapeKind, StrokeVariant } from '../types';

// 位：N=1 E=2 S=4 W=8；同一份表服务矩形、圆与三角的直线段
export const STROKE_SETS: Record<StrokeVariant, Record<number, string>> = {
  single: {
    0: '┼', 1: '╵', 2: '╶', 3: '└', 4: '╷', 5: '│', 6: '┌', 7: '├',
    8: '╴', 9: '┘', 10: '─', 11: '┴', 12: '┐', 13: '┤', 14: '┬', 15: '┼',
  },
  double: {
    0: '╬', 1: '║', 2: '═', 3: '╚', 4: '║', 5: '║', 6: '╔', 7: '╠',
    8: '═', 9: '╝', 10: '═', 11: '╩', 12: '╗', 13: '╣', 14: '╦', 15: '╬',
  },
  round: {
    0: '┼', 1: '╵', 2: '╶', 3: '╰', 4: '╷', 5: '│', 6: '╭', 7: '├',
    8: '╴', 9: '╯', 10: '─', 11: '┴', 12: '╮', 13: '┤', 14: '┬', 15: '┼',
  },
  heavy: {
    0: '╋', 1: '╹', 2: '╺', 3: '┗', 4: '╻', 5: '┃', 6: '┏', 7: '┣',
    8: '╸', 9: '┛', 10: '━', 11: '┻', 12: '┓', 13: '┫', 14: '┳', 15: '╋',
  },
  dashed: {
    0: '┼', 1: '╵', 2: '╶', 3: '└', 4: '╷', 5: '┆', 6: '┌', 7: '├',
    8: '╴', 9: '┘', 10: '┄', 11: '┴', 12: '┐', 13: '┤', 14: '┬', 15: '┼',
  },
  ascii: {
    0: '+', 1: '|', 2: '-', 3: '+', 4: '|', 5: '|', 6: '+', 7: '+',
    8: '-', 9: '+', 10: '-', 11: '+', 12: '+', 13: '+', 14: '+', 15: '+',
  },
};

export const STROKE_LABELS: Record<StrokeVariant, string> = {
  single: '单线',
  double: '双线',
  round: '圆角',
  heavy: '粗线',
  dashed: '虚线',
  ascii: 'ASCII',
};

// 三角没有粗线 / 虚线 / 双线字形，只保留单线与 ASCII
export const STROKE_VARIANTS: Record<ShapeKind, readonly StrokeVariant[]> = {
  rect: ['single', 'double', 'round', 'heavy', 'dashed', 'ascii'],
  ellipse: ['single', 'double', 'round', 'heavy', 'dashed', 'ascii'],
  triangle: ['single', 'ascii'],
};

export const strokeVariantsFor = (kind: ShapeKind): readonly StrokeVariant[] =>
  STROKE_VARIANTS[kind];

export const isStrokeVariant = (value: unknown): value is StrokeVariant =>
  typeof value === 'string' && value in STROKE_SETS;

export const strokeVariantOf = (kind: ShapeKind, value: unknown): StrokeVariant | undefined => {
  if (!isStrokeVariant(value)) return undefined;
  return strokeVariantsFor(kind).includes(value) ? value : undefined;
};

// 圆的圆角预设读作圆弧；其余沿用线型名
export const strokeLabel = (kind: ShapeKind, variant: StrokeVariant): string =>
  kind === 'ellipse' && variant === 'round' ? '圆弧' : STROKE_LABELS[variant];

export const strokeGlyph = (variant: StrokeVariant, arms: number): string =>
  STROKE_SETS[variant][arms] ?? STROKE_SETS[variant][15];
