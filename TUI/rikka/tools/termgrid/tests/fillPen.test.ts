import { describe, expect, it } from 'vitest';
import type { FillLevel } from '../src/editor/model/fillPen';
import {
  FILL_NIBS,
  HEIGHT_GLYPHS,
  WIDTH_GLYPHS,
  edgeFor,
  fillPreviewKey,
  fillStamp,
  heightGlyph,
  heightLevel,
  nibKey,
  nibLabel,
  quadrantGlyph,
  snapFillNib,
  widthGlyph,
  widthLevel,
} from '../src/editor/model/fillPen';

describe('填充笔字形与级别', () => {
  it('高/宽各有完整八档字形', () => {
    for (let level = 1; level <= 8; level += 1) {
      const typed = level as FillLevel;
      expect(heightGlyph(typed)).toBe(HEIGHT_GLYPHS[level - 1]);
      expect(widthGlyph(typed)).toBe(WIDTH_GLYPHS[level - 1]);
    }
  });

  it('高度按贴底距离分八档，边界归下一档', () => {
    expect(heightLevel(1)).toBe(1);
    expect(heightLevel(0.875)).toBe(1);
    expect(heightLevel(0.874)).toBe(2);
    expect(heightLevel(0.75)).toBe(2);
    expect(heightLevel(0.625)).toBe(3);
    expect(heightLevel(0.5)).toBe(4);
    expect(heightLevel(0.375)).toBe(5);
    expect(heightLevel(0.25)).toBe(6);
    expect(heightLevel(0.125)).toBe(7);
    expect(heightLevel(0)).toBe(8);
  });

  it('宽度按贴左距离分八档，边界归下一档', () => {
    expect(widthLevel(0)).toBe(1);
    expect(widthLevel(0.125)).toBe(1);
    expect(widthLevel(0.126)).toBe(2);
    expect(widthLevel(0.375)).toBe(3);
    expect(widthLevel(0.5)).toBe(4);
    expect(widthLevel(0.625)).toBe(5);
    expect(widthLevel(0.75)).toBe(6);
    expect(widthLevel(0.875)).toBe(7);
    expect(widthLevel(1)).toBe(8);
  });

  it('方向按最近边定，中线归下/右', () => {
    expect(edgeFor({ kind: 'height' }, 0.5, 0.49)).toBe('top');
    expect(edgeFor({ kind: 'height' }, 0.5, 0.5)).toBe('bottom');
    expect(edgeFor({ kind: 'width' }, 0.49, 0.5)).toBe('left');
    expect(edgeFor({ kind: 'width' }, 0.5, 0.5)).toBe('right');
    expect(edgeFor({ kind: 'square', size: 2 }, 0.5, 0.5)).toBe('bottom');
    expect(edgeFor({ kind: 'quadrant' }, 0.5, 0.5)).toBe('bottom');
  });

  it('四象限按左上/右上/左下/右下取字', () => {
    expect(quadrantGlyph(0.25, 0.25)).toBe('▘');
    expect(quadrantGlyph(0.75, 0.25)).toBe('▝');
    expect(quadrantGlyph(0.25, 0.75)).toBe('▖');
    expect(quadrantGlyph(0.75, 0.75)).toBe('▗');
    expect(quadrantGlyph(0.5, 0.5)).toBe('▗');
  });
});

describe('fillStamp', () => {
  const rect = { x: 2, y: 3, w: 1, h: 1 };

  it('高笔正向从底往上涨', () => {
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0.99, 'bottom'))
      .toEqual({ rect, glyph: '▁', inverse: false });
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0.5, 'bottom'))
      .toEqual({ rect, glyph: '▄', inverse: false });
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0, 'bottom'))
      .toEqual({ rect, glyph: '█', inverse: false });
  });

  it('高笔反向从顶往下，补字形加 inverse', () => {
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0.01, 'top'))
      .toEqual({ rect, glyph: '▇', inverse: true });
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0.5, 'top'))
      .toEqual({ rect, glyph: '▄', inverse: true });
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 1, 'top'))
      .toEqual({ rect, glyph: '█', inverse: false });
  });

  it('宽笔正向从左往右涨', () => {
    expect(fillStamp({ kind: 'width' }, 2, 3, 0.01, 0.5, 'left'))
      .toEqual({ rect, glyph: '▏', inverse: false });
    expect(fillStamp({ kind: 'width' }, 2, 3, 0.5, 0.5, 'left'))
      .toEqual({ rect, glyph: '▌', inverse: false });
    expect(fillStamp({ kind: 'width' }, 2, 3, 1, 0.5, 'left'))
      .toEqual({ rect, glyph: '█', inverse: false });
  });

  it('宽笔反向从右往左，补字形加 inverse', () => {
    expect(fillStamp({ kind: 'width' }, 2, 3, 0.99, 0.5, 'right'))
      .toEqual({ rect, glyph: '▉', inverse: true });
    expect(fillStamp({ kind: 'width' }, 2, 3, 0.5, 0.5, 'right'))
      .toEqual({ rect, glyph: '▌', inverse: true });
    expect(fillStamp({ kind: 'width' }, 2, 3, 0, 0.5, 'right'))
      .toEqual({ rect, glyph: '█', inverse: false });
  });

  it('level 覆盖用于空块首笔，反向后仍是补字形', () => {
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0.99, 'top', 1))
      .toEqual({ rect, glyph: '▇', inverse: true });
    expect(fillStamp({ kind: 'height' }, 2, 3, 0.5, 0.99, 'top', 8))
      .toEqual({ rect, glyph: '█', inverse: false });
  });

  it('方笔按边长落格，整块正写', () => {
    expect(fillStamp({ kind: 'square', size: 1 }, 3, 3, 0.5, 0.5, 'bottom'))
      .toEqual({ rect: { x: 3, y: 3, w: 1, h: 1 }, glyph: '█', inverse: false });
    expect(fillStamp({ kind: 'square', size: 2 }, 3, 3, 0.5, 0.5, 'bottom'))
      .toEqual({ rect: { x: 3, y: 3, w: 2, h: 2 }, glyph: '█', inverse: false });
    expect(fillStamp({ kind: 'square', size: 3 }, 3, 3, 0.5, 0.5, 'bottom'))
      .toEqual({ rect: { x: 2, y: 2, w: 3, h: 3 }, glyph: '█', inverse: false });
    expect(fillStamp({ kind: 'square', size: 5 }, 3, 3, 0.5, 0.5, 'bottom'))
      .toEqual({ rect: { x: 1, y: 1, w: 5, h: 5 }, glyph: '█', inverse: false });
  });

  it('象限笔只落当前四分之一格', () => {
    expect(fillStamp({ kind: 'quadrant' }, 2, 3, 0.25, 0.75, 'bottom'))
      .toEqual({ rect, glyph: '▖', inverse: false });
  });
});

// 幽灵字 key 只随字形变化：同字形移动不刷新 hover
describe('fillPreviewKey', () => {
  it('同一档内移动保持同一 key', () => {
    expect(fillPreviewKey({ kind: 'height' }, 0.5, 0.99)).toBe('▁');
    expect(fillPreviewKey({ kind: 'height' }, 0.5, 0.9)).toBe('▁');
    expect(fillPreviewKey({ kind: 'height' }, 0.5, 0.3)).toBe('▅:inv');
  });

  it('跨档、跨象限或整格方笔各自成 key', () => {
    expect(fillPreviewKey({ kind: 'quadrant' }, 0.25, 0.25)).toBe('▘');
    expect(fillPreviewKey({ kind: 'quadrant' }, 0.75, 0.75)).toBe('▗');
    expect(fillPreviewKey({ kind: 'square', size: 3 }, 0.2, 0.8)).toBe('█');
  });
});

describe('填充笔身份与偏好', () => {
  it('八种笔头按方 1~5、高、宽、象限排列', () => {
    expect(FILL_NIBS).toHaveLength(8);
    expect(FILL_NIBS.map(nibKey)).toEqual([
      'square:1', 'square:2', 'square:3', 'square:4', 'square:5',
      'height', 'width', 'quadrant',
    ]);
    expect(nibLabel({ kind: 'square', size: 3 })).toBe('方 3');
    expect(nibLabel({ kind: 'height' })).toBe('高');
  });

  it('读回偏好时吸附到合法笔头，非法值回方 1', () => {
    expect(snapFillNib({ kind: 'square', size: 3 })).toEqual({ kind: 'square', size: 3 });
    expect(snapFillNib({ kind: 'square', size: 6 })).toEqual({ kind: 'square', size: 1 });
    expect(snapFillNib({ kind: 'height' })).toEqual({ kind: 'height' });
    expect(snapFillNib({ kind: 'width' })).toEqual({ kind: 'width' });
    expect(snapFillNib({ kind: 'quadrant' })).toEqual({ kind: 'quadrant' });
    expect(snapFillNib(null)).toEqual({ kind: 'square', size: 1 });
    expect(snapFillNib({ kind: 'square', size: '2' })).toEqual({ kind: 'square', size: 1 });
  });
});
