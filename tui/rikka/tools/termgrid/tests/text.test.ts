import { describe, expect, it, vi } from 'vitest';
import type { TextLayer } from '../src/types';

// 度量走 canvas stub：一个半角 9px，家庭 emoji 18px（两格）
const FAMILY = '👨‍👩‍👧‍👦';
const metricsCtx = {
  font: '',
  measureText: (text: string) => ({
    width: text === FAMILY ? 18 : 9,
    fontBoundingBoxAscent: 15,
    fontBoundingBoxDescent: 4,
  }),
};

vi.stubGlobal('document', {
  createElement: () => ({ style: {}, width: 0, height: 0, getContext: () => metricsCtx }),
});

const { layoutText, lineWidth, wrapText } = await import('../src/core/text');

const layer = (text: string): TextLayer => ({
  id: 'text', name: '文本', visible: true, locked: false, type: 'text',
  x: 1, y: 2, w: 0, text, align: 'left', wrap: false, style: { bold: true },
});

// 文本排版按完整字素簇推进，不是按码点
describe('text graphemes', () => {
  it('家庭 emoji 算一个两格字素簇', () => {
    expect(lineWidth(FAMILY, 16)).toBe(2);
    expect(wrapText(FAMILY, 1, 16)).toEqual([FAMILY]);
  });

  it('排版只写一格，字符槽保留整个字素簇', () => {
    expect(layoutText(layer(FAMILY), 20, 16)).toMatchObject({
      cells: { '1,2': { ch: FAMILY, bold: true } },
      width: 2,
      height: 1,
    });
  });

  it('零宽字符不占列也不落格', () => {
    expect(lineWidth('A\u200BB', 16)).toBe(2);
    expect(wrapText('A\u200BB', 2, 16)).toEqual(['A\u200BB']);
    expect(layoutText(layer('A\u200BB'), 20, 16).cells).toEqual({
      '1,2': { ch: 'A', bold: true },
      '2,2': { ch: 'B', bold: true },
    });
  });

  it('排版不为画布外的行分配格子', () => {
    expect(layoutText(layer('A\nB\nC'), 20, 16, 3).cells).toEqual({
      '1,2': { ch: 'A', bold: true },
    });
  });
});
