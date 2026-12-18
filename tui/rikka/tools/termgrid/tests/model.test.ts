import { describe, expect, it } from 'vitest';
import type { CellStyle, ProjectDoc, RasterLayer } from '../src/types';
import { charState, CLEAR_CHAR, clearStyle, emptyPresetLibrary, isBlankStyle, mergeStyle } from '../src/types';
import { sanitizeChar, graphemes } from '../src/core/geometry';
import { resizeRect, handlePoints, moveHandlePoint } from '../src/editor/model/handles';
import { fracInCell } from '../src/editor/model/grid';
import { snapLineEnd } from '../src/editor/model/lineSnap';
import { fillStamp } from '../src/editor/model/fillPen';
import { layerBounds } from '../src/core/composite';
import { aggregateRasterStyle } from '../src/editor/model/regionStyle';
import { SELECT_SLOP, selectedUnder } from '../src/editor/stage/hit';

// 空格子只有一个定义：除 presetId 外没有任何字段
describe('isBlankStyle', () => {
  it('空对象与只剩预设引用的条目算空', () => {
    expect(isBlankStyle({})).toBe(true);
    expect(isBlankStyle({ presetId: 'style' })).toBe(true);
  });

  it('显式写进格子的值都不算空', () => {
    expect(isBlankStyle({ ch: ' ' })).toBe(false);
    expect(isBlankStyle({ presetId: 'style', bold: false })).toBe(false);
    expect(isBlankStyle({ fg: 'default' })).toBe(false);
  });
});

// 空格不撑大包围盒，也不参与栅格图层样式聚合
describe('空格条目', () => {
  const layer: RasterLayer = {
    id: 'raster', name: '栅格', visible: true, locked: false, type: 'raster',
    cells: { '0,0': { presetId: 'style' }, '3,2': { ch: 'A' } },
  };

  it('不算进栅格包围盒', () => {
    expect(layerBounds(layer, 16)).toEqual({ x: 3, y: 2, w: 1, h: 1 });
  });

  it('不参与图层样式聚合', () => {
    expect(aggregateRasterStyle(layer)).toEqual({ value: { ch: 'A' }, mixed: new Set() });
  });
});

// 字符置空就是一个真实空格，不再用空串
describe('字符置空', () => {
  it('只有真实空格算置空', () => {
    expect(charState()).toBe('unset');
    expect(charState(CLEAR_CHAR)).toBe('clear');
    expect(charState('A')).toBe('value');
  });

  it('清空输入落回空格', () => {
    expect(sanitizeChar('')).toBe(CLEAR_CHAR);
    expect(sanitizeChar('\u200d')).toBe(CLEAR_CHAR);
  });

  it('保留完整字素簇，不拆变体选择符、ZWJ 与组合重音', () => {
    expect(graphemes('❤️')).toEqual(['❤️']);
    expect(graphemes('👨‍👩‍👧‍👦')).toEqual(['👨‍👩‍👧‍👦']);
    expect(graphemes('e\u0301')).toEqual(['e\u0301']);
    expect(sanitizeChar('❤️')).toBe('❤️');
    expect(sanitizeChar('👨‍👩‍👧‍👦')).toBe('👨‍👩‍👧‍👦');
    expect(sanitizeChar('e\u0301')).toBe('e\u0301');
    expect(sanitizeChar('AB')).toBe('B');
  });

  it('橡皮置空写入真实空格，不算空条目', () => {
    expect(clearStyle().ch).toBe(CLEAR_CHAR);
    expect(isBlankStyle(clearStyle())).toBe(false);
  });
});

// 合成语义：undefined = 不覆盖，显式置空值（'default' / 'none' / false）照样覆盖
describe('mergeStyle', () => {
  it('值为 undefined 时保留了下层的属性', () => {
    const lower: CellStyle = { ch: '汉', bold: true, box: 'framed' };
    expect(mergeStyle<CellStyle>(lower, { bold: undefined, box: undefined })).toEqual(lower);
  });

  it('置空值覆盖下层，不当作未设', () => {
    const lower: CellStyle = { fg: { kind: 'palette', index: 3 }, box: 'framed', underline: 'double' };
    const merged = mergeStyle<CellStyle>(lower, { fg: 'default', box: 'none', underline: 'none' });
    expect(merged.fg).toBe('default');
    expect(merged.box).toBe('none');
    expect(merged.underline).toBe('none');
  });

  it('整份样式引用不会原样透传或覆盖', () => {
    const lower: CellStyle = { presetId: 'style', bold: true };
    expect(mergeStyle(lower, { fg: 'default' })).toEqual({ bold: true, fg: 'default' });
  });
});

// 填充笔跨格：上一格要按收边后的档位重盖，不能跟着当前格跳成 1/8
describe('填充笔跨格落点', () => {
  it('指针进到下一格后，上一格的 fy 收到 1，盖成整格', () => {
    const prev = fracInCell(2.4, 5.02, { x: 2, y: 4 });
    expect(prev.fy).toBe(1);
    expect(fillStamp({ kind: 'height' }, 2, 4, prev.fx, prev.fy, 'top'))
      .toEqual({ rect: { x: 2, y: 4, w: 1, h: 1 }, glyph: '█', inverse: false });
  });

  it('指针仍在本格内时按格内位置取档', () => {
    const cur = fracInCell(2.4, 5.02, { x: 2, y: 5 });
    expect(cur.fy).toBeCloseTo(0.02, 5);
    expect(fillStamp({ kind: 'height' }, 2, 5, cur.fx, cur.fy, 'top').glyph).toBe('▇');
  });
});

// 手柄缩放：向内拖过最小尺寸时保底，另一角不动；拖出画布后夹回，尺寸仍不小于最小值
describe('resizeRect', () => {
  it('向内拖过最小尺寸后保底，东南角不动', () => {
    expect(resizeRect({ x: 1, y: 1, w: 3, h: 3 }, 'nw', 5, 5, 2, 2, 20, 10))
      .toEqual({ x: 2, y: 2, w: 2, h: 2 });
  });

  it('拖出画布边界后夹回，尺寸不小于最小值', () => {
    const rect = resizeRect({ x: 2, y: 2, w: 6, h: 4 }, 'nw', -10, -10, 2, 2, 20, 10);
    expect(rect).toEqual({ x: 0, y: 0, w: 8, h: 6 });
    expect(rect.w).toBeGreaterThanOrEqual(2);
    expect(rect.h).toBeGreaterThanOrEqual(2);
  });

  it('两个轴的最小尺寸各自独立，单格轴不会被另一轴抬高', () => {
    expect(resizeRect({ x: 2, y: 2, w: 5, h: 1 }, 'e', -10, 0, 2, 1, 20, 10))
      .toEqual({ x: 2, y: 2, w: 2, h: 1 });
    expect(resizeRect({ x: 2, y: 2, w: 1, h: 5 }, 's', 0, -10, 1, 2, 20, 10))
      .toEqual({ x: 2, y: 2, w: 1, h: 2 });
  });
});

describe('handlePoints', () => {
  it('单列竖线只给上下两个手柄', () => {
    expect(handlePoints({ x: 2, y: 1, w: 1, h: 5 }, 'vertical')).toEqual([
      { id: 'n', x: 2.5, y: 1 },
      { id: 's', x: 2.5, y: 6 },
    ]);
  });

  it('单行横线只给左右两个手柄', () => {
    expect(handlePoints({ x: 2, y: 3, w: 6, h: 1 }, 'horizontal')).toEqual([
      { id: 'w', x: 2, y: 3.5 },
      { id: 'e', x: 8, y: 3.5 },
    ]);
  });
});

describe('选中框外扩命中', () => {
  const layer: RasterLayer = {
    id: 'raster', name: '栅格', visible: true, locked: false, type: 'raster',
    cells: { '5,5': { ch: 'A' } },
  };
  const project: ProjectDoc = {
    id: 'project', name: '项目', createdAt: 0, updatedAt: 0,
    canvases: [{ id: 'canvas', name: '画布', cols: 20, rows: 10, fontSize: 16, theme: 'default', layers: [layer] }],
    components: [],
    presets: emptyPresetLibrary(),
    activeCanvasId: 'canvas',
  };
  // 8 × 16 的格下，8px 对应 1 / 0.5 格
  const pad = { x: SELECT_SLOP / 8, y: SELECT_SLOP / 16 };

  it('框外容差内仍命中，两个轴各自按像素换算', () => {
    expect(selectedUnder(project, ['raster'], { x: 4.6, y: 5.5 }, pad)?.id).toBe('raster');
    expect(selectedUnder(project, ['raster'], { x: 5.5, y: 6.2 }, pad)?.id).toBe('raster');
  });

  it('超出容差即不命中', () => {
    expect(selectedUnder(project, ['raster'], { x: 3.9, y: 5.5 }, pad)).toBeNull();
    expect(selectedUnder(project, ['raster'], { x: 5.5, y: 6.6 }, pad)).toBeNull();
  });
});

describe('悬挂移动手柄', () => {
  it('大选区不出手柄', () => {
    expect(moveHandlePoint({ x: 1, y: 1, w: 6, h: 4 }, 10, 20, 1, 400, 400)).toBeNull();
  });

  it('短边过小就挂到框下，长条也算', () => {
    expect(moveHandlePoint({ x: 1, y: 1, w: 1, h: 1 }, 10, 20, 1, 400, 400))
      .toEqual({ x: 17, y: 78, side: 'below' });
    expect(moveHandlePoint({ x: 0, y: 1, w: 16, h: 1 }, 10, 20, 1, 400, 400)?.side).toBe('below');
  });

  it('框底放不下时翻到上方', () => {
    expect(moveHandlePoint({ x: 1, y: 19, w: 1, h: 1 }, 10, 20, 1, 400, 400))
      .toEqual({ x: 17, y: 342, side: 'above' });
  });

  it('贴左边时手柄向内收', () => {
    expect(moveHandlePoint({ x: 0, y: 1, w: 1, h: 1 }, 10, 20, 1, 400, 400)?.x).toBe(17);
  });
});

// 直线 Shift 吸附：水平 / 垂直 / 对角三档，靠近画布边缘时收在可用空间内
describe('snapLineEnd', () => {
  it('偏横取水平线', () => {
    expect(snapLineEnd({ x: 5, y: 5 }, { x: 10, y: 6 }, 20, 10)).toEqual({ x: 10, y: 5 });
  });

  it('偏竖取垂直线', () => {
    expect(snapLineEnd({ x: 5, y: 5 }, { x: 6, y: 9 }, 20, 10)).toEqual({ x: 5, y: 9 });
  });

  it('接近 45° 取对角线', () => {
    expect(snapLineEnd({ x: 5, y: 5 }, { x: 8, y: 7 }, 20, 10)).toEqual({ x: 8, y: 8 });
    expect(snapLineEnd({ x: 5, y: 5 }, { x: 2, y: 3 }, 20, 10)).toEqual({ x: 2, y: 2 });
  });

  it('画布边缘不越界', () => {
    expect(snapLineEnd({ x: 8, y: 8 }, { x: 12, y: 11 }, 10, 10)).toEqual({ x: 9, y: 9 });
    expect(snapLineEnd({ x: 9, y: 5 }, { x: 12, y: 5 }, 10, 10)).toEqual({ x: 9, y: 5 });
  });
});
