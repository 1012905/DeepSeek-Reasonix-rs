import type { ShadeGlyph, ShadePen } from '../../types';

export const SHADE_GLYPHS = ['░', '▒', '▓', '█'] as const;

export const SHADE_GLYPH_DEFAULT: ShadeGlyph = '░';

export const SHADE_PEN_DEFAULT: ShadePen = { glyph: SHADE_GLYPH_DEFAULT };

export const isShadeGlyph = (value: unknown): value is ShadeGlyph =>
  typeof value === 'string' && (SHADE_GLYPHS as readonly string[]).includes(value);

export const snapShadeGlyph = (value: unknown): ShadeGlyph => (isShadeGlyph(value) ? value : SHADE_GLYPH_DEFAULT);

const SHADE_LABELS: Record<ShadeGlyph, string> = {
  '░': '25%',
  '▒': '50%',
  '▓': '75%',
  '█': '100%',
};

export const shadeLabel = (glyph: ShadeGlyph): string => SHADE_LABELS[glyph];
