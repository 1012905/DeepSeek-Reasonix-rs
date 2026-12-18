import { describe, expect, it, vi } from 'vitest';

// 度量只认 '你' 为两列，其它按一列
vi.stubGlobal('document', {
  createElement: () => ({
    style: {},
    getContext: () => ({
      font: '',
      measureText: (ch: string) => ({ width: ch === '你' ? 18 : 9 }),
    }),
  }),
});

const { gridFromCells } = await import('../src/term/buffer');
const { renderTerminal } = await import('../src/term/renderer');
const { themeOf } = await import('../src/themes');

describe('宽字符续格', () => {
  const theme = themeOf({ theme: 'xterm' });
  const metrics = {
    fontSize: 16,
    cellW: 9,
    cellH: 19,
    baseline: 15,
    ascent: 15,
    descent: 4,
    fontFamily: 'test',
  };

  it('续格只占一列，连续宽字符不再连带吞噬', () => {
    const cells = [[{ ch: '你' }, { ch: '你' }, { ch: '你' }]];
    const grid = gridFromCells(cells, 3, 1, theme, metrics);
    expect(grid.cells[0]).toMatchObject({ ch: '你', w: 2, cont: false });
    expect(grid.cells[1]).toMatchObject({ ch: '', w: 1, cont: true });
    expect(grid.cells[2]).toMatchObject({ ch: '你', w: 2, cont: false });
  });

  it('透明导出不绘制 conceal 前景', () => {
    const grid = gridFromCells([[{ ch: 'secret', conceal: true }]], 6, 1, theme, metrics);
    const texts: string[] = [];
    const ctx = {
      fillStyle: '', font: '', globalAlpha: 1,
      setTransform() {}, clearRect() {}, fillRect() {}, fillText(text: string) { texts.push(text); },
      save() {}, translate() {}, restore() {},
      beginPath() {}, moveTo() {}, lineTo() {}, stroke() {}, strokeRect() {}, roundRect() {},
    };
    const canvas = { width: 0, height: 0, style: {}, getContext: () => ctx };

    renderTerminal(canvas as unknown as HTMLCanvasElement, grid, {
      theme, metrics, transparent: true, dpr: 1,
    });
    expect(grid.cells[0].conceal).toBe(true);
    expect(texts).toEqual([]);
  });

  it('宽字符续格仍绘制自己的背景', () => {
    const grid = gridFromCells([[
      { ch: '你' },
      { bg: { kind: 'rgb', r: 255, g: 0, b: 0 } },
    ]], 2, 1, theme, metrics);
    const fills: Array<{ x: number; color: string }> = [];
    const ctx = {
      fillStyle: '', font: '', globalAlpha: 1,
      setTransform() {}, clearRect() {},
      fillRect(x: number) { fills.push({ x, color: ctx.fillStyle }); },
      fillText() {}, save() {}, translate() {}, restore() {},
      beginPath() {}, moveTo() {}, lineTo() {}, stroke() {}, strokeRect() {}, roundRect() {},
    };
    const canvas = { width: 0, height: 0, style: {}, getContext: () => ctx };

    renderTerminal(canvas as unknown as HTMLCanvasElement, grid, {
      theme, metrics, transparent: true, dpr: 1,
    });
    expect(fills).toContainEqual({ x: metrics.cellW, color: '#ff0000' });
  });
});
