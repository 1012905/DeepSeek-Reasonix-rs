import type { BlinkMode, BoxMode, CellStyle, RowBand, ScriptMode, UnderlineStyle } from '../types';
import { isBlankStyle } from '../types';
import type { Theme } from '../themes';
import { resolveColor } from '../themes';
import { charColumns, type TerminalMetrics } from './metrics';

// 求值后的格子：颜色已经是具体值，inverse / conceal 已消解，渲染器不再看主题
export interface ResolvedCell {
  ch: string;
  w: 1 | 2;
  cont: boolean;
  hasData: boolean;
  conceal: boolean;
  fg: string;
  bg: string | null;
  bold: boolean;
  dim: boolean;
  italic: boolean;
  strikethrough: boolean;
  overline: boolean;
  box: BoxMode;
  blink: BlinkMode;
  underline: UnderlineStyle;
  underlineColor: string;
  script: ScriptMode;
}

// cells 是稀疏数组，只有 band 行上有值；band 同时告诉渲染器该画哪几行
export interface Grid {
  cols: number;
  rows: number;
  band: RowBand;
  cells: ResolvedCell[];
}

export const resolveCell = (
  cell: CellStyle,
  theme: Theme,
  metrics: TerminalMetrics,
): ResolvedCell => {
  let fg: string | null = resolveColor(cell.fg, theme, theme.fg) ?? theme.fg;
  let bg: string | null = resolveColor(cell.bg, theme, null);

  if (cell.inverse === true) {
    const fgWas = fg;
    fg = bg ?? theme.bg;
    bg = fgWas;
  }
  if (cell.conceal === true) {
    fg = bg ?? theme.bg;
  }

  const ch = cell.ch ?? '';

  return {
    ch,
    w: charColumns(ch || ' ', metrics) as 1 | 2,
    cont: false,
    hasData: !isBlankStyle(cell),
    conceal: cell.conceal === true,
    fg,
    bg,
    bold: cell.bold === true,
    dim: cell.dim === true,
    italic: cell.italic === true,
    strikethrough: cell.strikethrough === true,
    overline: cell.overline === true,
    box: cell.box ?? 'none',
    blink: cell.blink ?? 'none',
    underline: cell.underline ?? 'none',
    underlineColor: resolveColor(cell.underlineColor, theme, fg) ?? fg,
    script: cell.script ?? 'none',
  };
};

export const gridFromCells = (
  cells: CellStyle[][],
  cols: number,
  rows: number,
  theme: Theme,
  metrics: TerminalMetrics,
  band: RowBand = { y: 0, h: rows },
): Grid => {
  const out: ResolvedCell[] = new Array(cols * rows);
  const y0 = Math.max(0, band.y);
  const y1 = Math.min(band.y + band.h, rows);
  for (let y = y0; y < y1; y += 1) {
    const row = cells[y];
    for (let x = 0; x < cols; x += 1) {
      out[y * cols + x] = resolveCell(row?.[x] ?? {}, theme, metrics);
    }
  }
  // 宽字符占两格，右半格只保留背景
  // 续格只占一列，不能继续吞下一格；否则连续的宽字符会被一路连带成续格，每行只剩首字
  for (let y = y0; y < y1; y += 1) {
    for (let x = 0; x < cols - 1; x += 1) {
      const cell = out[y * cols + x];
      if (cell.w !== 2) continue;
      out[y * cols + x + 1] = { ...out[y * cols + x + 1], ch: '', w: 1, cont: true };
    }
  }
  return { cols, rows, band, cells: out };
};
