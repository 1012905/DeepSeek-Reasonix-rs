import { describe, expect, it, vi } from 'vitest';
import type { ShapeLayer } from '../src/types';
import { cellKey } from '../src/types';
import { buildShapeCells, shapeMask, triangleSpans } from '../src/core/shape';
import { snapShapeRect } from '../src/editor/model/shapeRect';

// 宽字符填充要真实的列宽：中文按两列，其余按一列
vi.stubGlobal('document', {
  createElement: () => ({
    getContext: () => ({
      font: '',
      measureText: (text: string) => ({
        width: text === '中' ? 18 : 9,
        fontBoundingBoxAscent: 15,
        fontBoundingBoxDescent: 4,
      }),
    }),
  }),
});

const shape = (patch: Partial<ShapeLayer>): ShapeLayer => ({
  id: 's',
  name: 's',
  visible: true,
  locked: false,
  type: 'shape',
  kind: 'rect',
  x: 0,
  y: 0,
  w: 4,
  h: 2,
  variant: 'single',
  frame: {},
  fill: null,
  ...patch,
});

const render = (layer: ShapeLayer): string[] => {
  const cells = buildShapeCells(layer, layer.x + layer.w, 16);
  const mask = shapeMask(layer.kind, layer.w, layer.h);
  return Array.from({ length: layer.h }, (_, j) => {
    let line = '';
    for (let i = 0; i < layer.w; i += 1) {
      const cell = cells[cellKey(layer.x + i, layer.y + j)];
      line += cell?.ch ?? (mask(i, j) ? ' ' : '·');
    }
    return line;
  });
};

describe('矩形回归', () => {
  it('边框与内缩填充保持原有字形', () => {
    expect(render(shape({ w: 5, h: 3 }))).toEqual([
      '┌───┐',
      '│   │',
      '└───┘',
    ]);
    expect(render(shape({ w: 5, h: 4, fill: { ch: '#' } }))).toEqual([
      '┌───┐',
      '│###│',
      '│###│',
      '└───┘',
    ]);
  });

  it('退化尺寸：1×1 十字、单列竖线、单行左右角', () => {
    expect(render(shape({ w: 1, h: 1 }))).toEqual(['┼']);
    expect(render(shape({ w: 1, h: 4 }))).toEqual(['│', '│', '│', '│']);
    expect(render(shape({ w: 4, h: 1 }))).toEqual(['┌──┐']);
  });

  it('2 行 / 2 列只连边，不接内部臂', () => {
    expect(render(shape({ w: 6, h: 2 }))).toEqual(['┌────┐', '└────┘']);
    expect(render(shape({ w: 2, h: 6 }))).toEqual(['┌┐', '││', '││', '││', '││', '└┘']);
    expect(render(shape({ w: 3, h: 2 }))).toEqual(['┌─┐', '└─┘']);
    expect(render(shape({ w: 2, h: 2 }))).toEqual(['┌┐', '└┘']);
  });
});

describe('圆', () => {
  it('圆角线型生成闭合环', () => {
    expect(render(shape({ kind: 'ellipse', w: 12, h: 7, variant: 'round' }))).toEqual([
      '···╭────╮···',
      '·╭─╯    ╰─╮·',
      '╭╯        ╰╮',
      '│          │',
      '╰╮        ╭╯',
      '·╰─╮    ╭─╯·',
      '···╰────╯···',
    ]);
  });

  it('填充只铺形内且让开边框环', () => {
    const rows = render(shape({ kind: 'ellipse', w: 12, h: 7, variant: 'round', fill: { ch: '#' } }));
    expect(rows[2]).toBe('╭╯########╰╮');
    expect(rows[3]).toBe('│##########│');
  });

  it('2 行 / 2 列退化为横向 / 竖向胶囊', () => {
    expect(render(shape({ kind: 'ellipse', w: 12, h: 2, variant: 'round' }))).toEqual([
      '·╭────────╮·',
      '·╰────────╯·',
    ]);
    expect(render(shape({ kind: 'ellipse', w: 2, h: 7, variant: 'round' }))).toEqual([
      '╭╮',
      '││',
      '││',
      '││',
      '││',
      '││',
      '╰╯',
    ]);
  });
});

describe('三角形', () => {
  it('顶点朝上，两侧斜线收分，底边满宽', () => {
    expect(render(shape({ kind: 'triangle', w: 11, h: 6 }))).toEqual([
      '·····╳·····',
      '····╱ ╲····',
      '···╱   ╲···',
      '··╱     ╲··',
      '·╱       ╲·',
      '└─────────┘',
    ]);
  });

  it('每一行左右边界单调外扩，底行满宽', () => {
    const spans = triangleSpans(11, 6);
    for (let j = 1; j < spans.length; j += 1) {
      expect(spans[j][0]).toBeLessThanOrEqual(spans[j - 1][0]);
      expect(spans[j][1]).toBeGreaterThanOrEqual(spans[j - 1][1]);
    }
    expect(spans[5]).toEqual([0, 10]);
  });

  it('ASCII 线型用 / \\ 与底边 _', () => {
    expect(render(shape({ kind: 'triangle', w: 7, h: 4, variant: 'ascii' }))).toEqual([
      '···*···',
      '··/ \\··',
      '·/   \\·',
      '+_____+',
    ]);
  });

  it('宽字符填充按两列步进，不越出形内', () => {
    const cells = buildShapeCells(shape({ kind: 'triangle', w: 11, h: 6, fill: { ch: '中' } }), 11, 16);
    const row = Array.from({ length: 11 }, (_, i) => cells[cellKey(i, 4)]);
    const filled = row.flatMap((cell, i) => (cell?.ch === '中' ? [i] : []));
    const diffs = filled.slice(1).map((x, index) => x - filled[index]);
    expect(diffs.every((diff) => diff === 2)).toBe(true);
  });
});

describe('图形裁剪', () => {
  it('超大图形只遍历可见行带与列范围', () => {
    const rect = buildShapeCells(
      shape({ w: 1_000_000_000, h: 1_000_000_000 }),
      200,
      16,
      { y: 0, h: 2 },
    );
    expect(Object.keys(rect).length).toBeGreaterThan(0);
    expect(Object.keys(rect).length).toBeLessThanOrEqual(400);

    const triangle = buildShapeCells(
      shape({ kind: 'triangle', x: -500_000_000, w: 1_000_000_000, h: 1_000_000_000 }),
      200,
      16,
      { y: 0, h: 2 },
    );
    expect(Object.keys(triangle).length).toBeLessThanOrEqual(400);
  });

  it('裁剪宽字符填充时保持原始平铺相位', () => {
    const cells = buildShapeCells(
      shape({ x: -1, w: 6, h: 1, frame: null, fill: { ch: '中' } }),
      5,
      16,
    );
    expect(Object.keys(cells).sort()).toEqual(['1,0', '3,0']);
  });

  it('圆填充裁掉左缘时保持宽字符平铺相位', () => {
    const full = buildShapeCells(
      shape({ kind: 'ellipse', x: 0, w: 12, h: 7, frame: null, fill: { ch: '中' } }),
      12,
      16,
    );
    const clipped = buildShapeCells(
      shape({ kind: 'ellipse', x: -1, w: 12, h: 7, frame: null, fill: { ch: '中' } }),
      11,
      16,
    );
    for (const [key, cell] of Object.entries(full)) {
      const [x, y] = key.split(',').map(Number);
      if (x === 0) continue;
      expect(clipped[cellKey(x - 1, y)]).toEqual(cell);
    }
  });
});

describe('Shift 吸附', () => {
  it('圆与三角都落 2:1，并按拖拽方向展开', () => {
    expect(snapShapeRect({ x: 2, y: 2 }, { x: 11, y: 3 }, 20, 10)).toEqual({ x: 2, y: 2, w: 10, h: 5 });
    expect(snapShapeRect({ x: 11, y: 6 }, { x: 2, y: 5 }, 20, 10)).toEqual({ x: 2, y: 2, w: 10, h: 5 });
  });

  it('贴边时收缩并按画布夹取，尺寸仍保持 2:1', () => {
    expect(snapShapeRect({ x: 18, y: 9 }, { x: 30, y: 12 }, 20, 10)).toEqual({
      x: 16, y: 8, w: 4, h: 2,
    });
    expect(snapShapeRect({ x: 14, y: 2 }, { x: 30, y: 12 }, 20, 10)).toEqual({
      x: 14, y: 2, w: 6, h: 3,
    });
    expect(snapShapeRect({ x: 0, y: 0 }, { x: 2, y: 40 }, 20, 80)).toEqual({
      x: 0, y: 0, w: 20, h: 10,
    });
  });
});
