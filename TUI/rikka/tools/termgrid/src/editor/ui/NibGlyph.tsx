import type { ColorRef, FillNib } from '../../types';
import type { Theme } from '../../themes';
import { resolveColor } from '../../themes';

// 笔头小样：方笔用 N×N 小格，高/宽/象限用对应字形；只做识别，不参与精确几何
export function NibGlyph({ nib, color, theme, className }: {
  nib: FillNib;
  color?: ColorRef;
  theme: Theme;
  className?: string;
}) {
  const hex = color ? resolveColor(color, theme, theme.fg) ?? theme.fg : theme.fg;
  if (nib.kind === 'square') {
    return (
      <span
        className={`ed-nib-glyph ed-nib-grid${className ? ` ${className}` : ''}`}
        style={{ color: hex, background: theme.bg, gridTemplateColumns: `repeat(${nib.size}, 1fr)` }}
        aria-hidden
      >
        {Array.from({ length: nib.size * nib.size }, (_, i) => <i key={i} />)}
      </span>
    );
  }
  const glyph = nib.kind === 'height' ? '▄' : nib.kind === 'width' ? '▌' : '▘';
  return (
    <span
      className={`ed-nib-glyph${className ? ` ${className}` : ''}`}
      style={{ color: hex, background: theme.bg, fontSize: 16 }}
      aria-hidden
    >
      {glyph}
    </span>
  );
}
