import { describe, expect, it } from 'vitest';
import {
  SHADE_GLYPHS,
  SHADE_GLYPH_DEFAULT,
  isShadeGlyph,
  shadeLabel,
  snapShadeGlyph,
} from '../src/editor/model/shade';

describe('阴影笔字形', () => {
  it('只有四种整格阴影字，默认浅档', () => {
    expect(SHADE_GLYPHS).toEqual(['░', '▒', '▓', '█']);
    expect(SHADE_GLYPH_DEFAULT).toBe('░');
  });

  it('非法字形回浅档', () => {
    expect(isShadeGlyph('▒')).toBe(true);
    expect(isShadeGlyph('A')).toBe(false);
    expect(snapShadeGlyph('█')).toBe('█');
    expect(snapShadeGlyph('A')).toBe('░');
    expect(snapShadeGlyph(undefined)).toBe('░');
  });

  it('标签按密度给百分比', () => {
    expect(shadeLabel('░')).toBe('25%');
    expect(shadeLabel('▒')).toBe('50%');
    expect(shadeLabel('▓')).toBe('75%');
    expect(shadeLabel('█')).toBe('100%');
  });
});
