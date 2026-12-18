import { describe, expect, it } from 'vitest';
import type { ArtText, TextLayer } from '../src/types';
import { sanitizeArtText } from '../src/types';
import { artGlyphOf } from '../src/core/artFont';
import { artTextBounds, layoutArtText, newArtText } from '../src/core/artText';

const artLayer = (text: string, art: Partial<ArtText> = {}): TextLayer => ({
  id: 'art',
  name: '艺术字',
  visible: true,
  locked: false,
  type: 'text',
  x: 2,
  y: 3,
  w: 0,
  text,
  align: 'left',
  wrap: false,
  style: {},
  art: { ...newArtText('block'), ...art },
});

const withArt = (face: ArtText['face'], text = 'A'): TextLayer => artLayer(text, { face });

describe('5×7 art font', () => {
  it('可打印 ASCII 有独立字宽，缺字落到问号', () => {
    expect(artGlyphOf('A').width).toBe(5);
    expect(artGlyphOf('!').width).toBe(1);
    expect(artGlyphOf(' ').width).toBe(2);
    expect(artGlyphOf('中').rows).toEqual(artGlyphOf('?').rows);
  });
});

describe('art text layout', () => {
  it('块字按像素铺格，尺寸由字形推导', () => {
    const layout = layoutArtText(withArt('block'));
    expect(layout.width).toBe(5);
    expect(layout.height).toBe(7);
    expect(Object.values(layout.cells).every((cell) => cell.ch === '█')).toBe(true);
    expect(artTextBounds(withArt('block'))).toEqual({ x: 2, y: 3, w: 5, h: 7 });
  });

  it('字距按列推进，多行行距可叠加', () => {
    const layout = layoutArtText(artLayer('AB\nA', { tracking: 2, lineGap: 1 }), 40);
    expect(layout.height).toBe(7 + 1 + 7);
    expect(artTextBounds(artLayer('AB', { tracking: 2 })).w).toBe(12);
  });

  it('排版不为画布外的行分配格子', () => {
    const layout = layoutArtText(artLayer('A\nB'), 20, 5);
    const rows = Object.keys(layout.cells).map((key) => Number(key.split(',')[1]));
    expect(rows.length).toBeGreaterThan(0);
    expect(rows.every((row) => row < 5)).toBe(true);
  });

  it('阴影与立体向外扩，包围盒跟着变大', () => {
    expect(artTextBounds(withArt('shadow')).w).toBe(6);
    expect(artTextBounds(withArt('shadow')).h).toBe(8);
    expect(artTextBounds(withArt('extrude')).w).toBe(7);
    expect(artTextBounds(withArt('extrude')).h).toBe(9);
  });

  it('阴影只补面格之外，不覆盖字形', () => {
    const layout = layoutArtText(withArt('shadow'));
    expect(Object.values(layout.cells).some((cell) => cell.ch === '░' && cell.dim)).toBe(true);
  });

  it('纯色填充铺满所有格', () => {
    const fill = { kind: 'rgb', r: 255, g: 0, b: 0 } as const;
    const layout = layoutArtText(artLayer('A', { fill }));
    expect(Object.values(layout.cells).every((cell) => cell.fg === fill)).toBe(true);
  });

  it('阴影色缺省跟着填充色，设了就用阴影色', () => {
    const fill = { kind: 'rgb', r: 255, g: 0, b: 0 } as const;
    const fallback = layoutArtText(artLayer('A', { face: 'shadow', fill }));
    const shadowCell = Object.values(fallback.cells).find((cell) => cell.dim);
    expect(shadowCell?.fg).toEqual(fill);

    const shadowColor = { kind: 'palette', index: 2 } as const;
    const colored = layoutArtText(artLayer('A', { face: 'shadow', fill, shadowColor }));
    expect(Object.values(colored.cells).find((cell) => cell.dim)?.fg).toEqual(shadowColor);
  });

  it('非 ASCII 回退问号字形', () => {
    expect(layoutArtText(withArt('block', '中')).width).toBe(artGlyphOf('?').width);
  });

  it('对齐按行宽计算', () => {
    const left = layoutArtText(artLayer('A\nAB'));
    const center = layoutArtText({ ...artLayer('A\nAB'), align: 'center' });
    expect(left.cells['4,3']).toBeDefined();
    expect(center.cells['4,3']).toBeUndefined();
    expect(center.cells['7,3']).toBeDefined();
  });

  it('固定盒宽按字形折行，字距计入行宽', () => {
    const tight = artLayer('AB', { tracking: 1 });
    tight.w = 10;
    tight.wrap = true;
    const wrapped = layoutArtText(tight);
    expect(wrapped.width).toBe(10);
    expect(wrapped.height).toBe(14);
    expect(wrapped.cells['2,10']).toBeDefined();

    const fits = { ...tight, w: 11 };
    expect(layoutArtText(fits).height).toBe(7);

    const paragraphs = { ...tight, text: 'AB\nA' };
    expect(layoutArtText(paragraphs).height).toBe(21);
  });

  it('固定盒宽下对齐相对盒宽', () => {
    const layer = artLayer('A');
    layer.w = 11;
    const left = layoutArtText(layer);
    const center = layoutArtText({ ...layer, align: 'center' });
    const right = layoutArtText({ ...layer, align: 'right' });
    expect(left.cells['4,3']).toBeDefined();
    expect(center.cells['4,3']).toBeUndefined();
    expect(center.cells['7,3']).toBeDefined();
    expect(right.cells['10,3']).toBeDefined();
  });

  it('关闭折行时超宽内容溢出盒外，包围盒仍按盒宽', () => {
    const layer = artLayer('AB', { tracking: 1 });
    layer.w = 6;
    layer.wrap = false;
    const layout = layoutArtText(layer);
    expect(layout.width).toBe(6);
    expect(Object.keys(layout.cells).some((key) => Number(key.split(',')[0]) >= 8)).toBe(true);
    expect(artTextBounds(layer).w).toBe(6);
  });

  it('单字宽于盒宽时独占一行并溢出', () => {
    const layer = artLayer('AB');
    layer.w = 4;
    layer.wrap = true;
    const layout = layoutArtText(layer);
    expect(layout.height).toBe(14);
    expect(Object.keys(layout.cells).some((key) => Number(key.split(',')[0]) >= 6)).toBe(true);
  });

  it('固定盒宽包围盒按盒子，高度包住阴影', () => {
    const block = artLayer('A');
    block.w = 10;
    expect(artTextBounds(block)).toEqual({ x: 2, y: 3, w: 10, h: 7 });

    const shadow = artLayer('A', { face: 'shadow' });
    shadow.w = 5;
    expect(artTextBounds(shadow)).toEqual({ x: 2, y: 3, w: 5, h: 8 });

    const empty = artLayer('');
    empty.w = 4;
    expect(artTextBounds(empty)).toEqual({ x: 2, y: 3, w: 4, h: 7 });
  });
});

describe('art text sanitize', () => {
  it('非法参数回到块字默认，非法填充丢弃', () => {
    const art = sanitizeArtText({
      face: 'nope',
      scale: 3,
      tracking: 9,
      lineGap: -1,
      fill: { kind: 'solid' },
    });
    expect(art).toMatchObject({ face: 'block', scale: 1, tracking: 3, lineGap: 0 });
    expect(art?.fill).toBeUndefined();
  });

  it('合法填充保留，非法字形回块字', () => {
    const art = sanitizeArtText({ face: 'cell', fill: { kind: 'rgb', r: 255, g: 0, b: 0 } });
    expect(art).toMatchObject({ face: 'block', fill: { kind: 'rgb', r: 255, g: 0, b: 0 } });
  });

  it('缺失 art 即终端字', () => {
    expect(sanitizeArtText(undefined)).toBeUndefined();
    expect(sanitizeArtText(null)).toBeUndefined();
  });
});
