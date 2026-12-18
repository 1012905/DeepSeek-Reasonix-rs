import { useLayoutEffect, useRef } from 'react';
import type { ColorRef, ShadeGlyph } from '../../types';
import type { Theme } from '../../themes';
import { resolveColor } from '../../themes';
import { drawSpecialGlyph } from '../../term/glyphs';

// 阴影字小样：按实际落格方式画满整格，字体与格底色按当前主题求值
const SWATCH_SIZE = 26;

export function ShadeSwatch({ glyph, color, theme, className }: {
  glyph: ShadeGlyph;
  color?: ColorRef;
  theme: Theme;
  className?: string;
}) {
  const ref = useRef<HTMLCanvasElement>(null);
  const hex = color ? resolveColor(color, theme, theme.fg) ?? theme.fg : theme.fg;

  useLayoutEffect(() => {
    const canvas = ref.current;
    if (!canvas) return;
    const dpr = window.devicePixelRatio || 1;
    canvas.width = SWATCH_SIZE * dpr;
    canvas.height = SWATCH_SIZE * dpr;
    const ctx = canvas.getContext('2d');
    if (!ctx) return;
    ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
    ctx.fillStyle = theme.bg;
    ctx.fillRect(0, 0, SWATCH_SIZE, SWATCH_SIZE);
    drawSpecialGlyph(ctx, glyph, 0, 0, SWATCH_SIZE, SWATCH_SIZE, hex);
  }, [glyph, hex, theme.bg]);

  return (
    <canvas
      ref={ref}
      className={`ed-nib-glyph${className ? ` ${className}` : ''}`}
      aria-hidden
    />
  );
}
