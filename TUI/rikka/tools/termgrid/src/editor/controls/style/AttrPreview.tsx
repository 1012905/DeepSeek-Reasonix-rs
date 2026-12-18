import type { AttrStyle, CellStyle } from '../../../types';
import type { Theme } from '../../../themes';
import { metricsFor } from '../../../core/geometry';
import { resolveCell } from '../../../term/buffer';
import { CellPreview } from '../../ui';

const FONT_SIZE = { card: 20, compact: 16 } as const;

// 属性预览：拼一格 A，整格交给 CellPreview 走和画布同一套终端渲染
export function AttrPreview({
  attrs,
  theme,
  compact = false,
}: {
  attrs: AttrStyle;
  theme: Theme;
  compact?: boolean;
}) {
  const fontSize = compact ? FONT_SIZE.compact : FONT_SIZE.card;
  const cell: CellStyle = { ...attrs, ch: 'A' };
  // 预览带底色沿用渲染器的求值结果，自定义背景与反显能铺满整条
  const background = resolveCell(cell, theme, metricsFor(fontSize)).bg ?? theme.bg;

  return (
    <span
      className={`ed-attr-pv${compact ? ' is-compact' : ''}`}
      style={{ background }}
    >
      <CellPreview cells={[[cell]]} cols={1} rows={1} theme={theme} fontSize={fontSize} />
    </span>
  );
}
