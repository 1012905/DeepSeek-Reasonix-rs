import { describe, expect, it, vi } from 'vitest';
import type { CanvasDoc, LineLayer } from '../src/types';
import { cellKey } from '../src/types';
import { compositeCanvas, layerBounds } from '../src/core/composite';
import {
  buildLineCells,
  linePathCells,
  normalizeLinePoints,
  scaleLinePoints,
  segmentCells,
} from '../src/core/line';

// 宽字符按两列，其余按一列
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

const line = (patch: Partial<LineLayer> = {}): LineLayer => ({
  id: 'l',
  name: '线',
  visible: true,
  locked: false,
  type: 'line',
  kind: 'straight',
  x: 0,
  y: 0,
  w: 4,
  h: 1,
  points: [{ x: 0, y: 0 }, { x: 3, y: 0 }],
  style: { ch: '─' },
  ...patch,
});

const isNeighbor8 = (a: { x: number; y: number }, b: { x: number; y: number }) =>
  Math.max(Math.abs(a.x - b.x), Math.abs(a.y - b.y)) === 1;

describe('取格直线', () => {
  it('水平与垂直都含两端', () => {
    expect(segmentCells({ x: 0, y: 0 }, { x: 4, y: 0 })).toEqual([
      { x: 0, y: 0 }, { x: 1, y: 0 }, { x: 2, y: 0 }, { x: 3, y: 0 }, { x: 4, y: 0 },
    ]);
    expect(segmentCells({ x: 2, y: 3 }, { x: 2, y: 6 })).toEqual([
      { x: 2, y: 3 }, { x: 2, y: 4 }, { x: 2, y: 5 }, { x: 2, y: 6 },
    ]);
  });

  it('非 45° 斜线也八连通，端点不丢', () => {
    const cells = segmentCells({ x: 0, y: 0 }, { x: 7, y: 3 });
    expect(cells[0]).toEqual({ x: 0, y: 0 });
    expect(cells[cells.length - 1]).toEqual({ x: 7, y: 3 });
    for (let i = 1; i < cells.length; i += 1) {
      expect(Math.max(Math.abs(cells[i].x - cells[i - 1].x), Math.abs(cells[i].y - cells[i - 1].y))).toBe(1);
    }
  });
});

describe('路径并集', () => {
  it('折线逐段去重，拐角只留一格', () => {
    const cells = linePathCells('polyline', [{ x: 0, y: 0 }, { x: 4, y: 0 }, { x: 4, y: 3 }]);
    expect(cells).toHaveLength(8);
    expect(cells.some((point) => point.x === 4 && point.y === 0)).toBe(true);
  });

  it('贝塞尔含端点且路径连通', () => {
    const cells = linePathCells('bezier', [{ x: 0, y: 0 }, { x: 6, y: 0 }, { x: 6, y: 6 }]);
    expect(cells[0]).toEqual({ x: 0, y: 0 });
    expect(cells).toContainEqual({ x: 6, y: 6 });
    // 从起点做八邻 BFS：整条路径必须是单连通，逐点找邻居会让断成两截也通过
    const reached = new Set([cellKey(cells[0].x, cells[0].y)]);
    const queue = [cells[0]];
    while (queue.length) {
      const current = queue.pop()!;
      for (const next of cells) {
        const key = cellKey(next.x, next.y);
        if (reached.has(key) || !isNeighbor8(current, next)) continue;
        reached.add(key);
        queue.push(next);
      }
    }
    expect(reached.size).toBe(cells.length);
  });

  it('点数不足直接返回空', () => {
    expect(linePathCells('straight', [{ x: 0, y: 0 }])).toEqual([]);
    expect(linePathCells('bezier', [{ x: 0, y: 0 }, { x: 4, y: 2 }])).toEqual([]);
  });
});

describe('包围盒与缩放', () => {
  it('归一化取所有点的极值，贝塞尔控制点也算', () => {
    const geometry = normalizeLinePoints([{ x: 5, y: 3 }, { x: 8, y: 5 }, { x: 6, y: 1 }]);
    expect({ x: geometry.x, y: geometry.y, w: geometry.w, h: geometry.h }).toEqual({
      x: 5, y: 1, w: 4, h: 5,
    });
    expect(geometry.points).toEqual([{ x: 0, y: 2 }, { x: 3, y: 4 }, { x: 1, y: 0 }]);
  });

  it('单点退化 1×1，空点集为 0', () => {
    expect(normalizeLinePoints([{ x: 3, y: 4 }])).toEqual({
      x: 3, y: 4, w: 1, h: 1, points: [{ x: 0, y: 0 }],
    });
    expect(normalizeLinePoints([])).toEqual({ x: 0, y: 0, w: 0, h: 0, points: [] });
  });

  it('按包围盒映射，极值贴新边', () => {
    expect(scaleLinePoints(
      [{ x: 0, y: 0 }, { x: 3, y: 3 }],
      { x: 0, y: 0, w: 4, h: 4 },
      { x: 0, y: 0, w: 7, h: 4 },
    )).toEqual([{ x: 0, y: 0 }, { x: 6, y: 3 }]);
  });

  it('单格轴不拉伸，收成一列/一行', () => {
    expect(scaleLinePoints(
      [{ x: 0, y: 0 }, { x: 0, y: 3 }],
      { x: 0, y: 0, w: 1, h: 4 },
      { x: 0, y: 0, w: 5, h: 4 },
    )).toEqual([{ x: 0, y: 0 }, { x: 0, y: 3 }]);
    expect(scaleLinePoints(
      [{ x: 0, y: 0 }, { x: 3, y: 3 }],
      { x: 0, y: 0, w: 4, h: 4 },
      { x: 0, y: 0, w: 1, h: 4 },
    )).toEqual([{ x: 0, y: 0 }, { x: 0, y: 3 }]);
  });
});

describe('落格', () => {
  it('逐格平铺字符与属性', () => {
    const cells = buildLineCells(line({ style: { ch: '─', fg: { kind: 'rgb', r: 255, g: 0, b: 0 } } }), 20, 16);
    expect(cells[cellKey(0, 0)]).toEqual({ ch: '─', fg: { kind: 'rgb', r: 255, g: 0, b: 0 } });
    expect(cells[cellKey(3, 0)]).toEqual({ ch: '─', fg: { kind: 'rgb', r: 255, g: 0, b: 0 } });
    expect(cells[cellKey(4, 0)]).toBeUndefined();
  });

  it('字符槽缺省落实心块', () => {
    const cells = buildLineCells(line({ style: {} }), 20, 16);
    expect(cells[cellKey(0, 0)]?.ch).toBe('█');
  });

  it('宽字符占两列，后一格跳过', () => {
    const cells = buildLineCells(line({ style: { ch: '中' } }), 20, 16);
    expect(cells[cellKey(0, 0)]?.ch).toBe('中');
    expect(cells[cellKey(1, 0)]).toBeUndefined();
    expect(cells[cellKey(2, 0)]?.ch).toBe('中');
    expect(cells[cellKey(3, 0)]).toBeUndefined();
  });

  it('宽字符贴末列照常落格，溢出由渲染裁切', () => {
    const cells = buildLineCells(line({
      x: 19,
      w: 1,
      points: [{ x: 0, y: 0 }, { x: 0, y: 0 }],
      style: { ch: '中' },
    }), 20, 16);
    expect(cells[cellKey(19, 0)]?.ch).toBe('中');
  });

  it('行带外不落格', () => {
    const cells = buildLineCells(line(), 20, 16, { y: 1, h: 1 });
    expect(cells).toEqual({});
  });
});

describe('合成', () => {
  it('线图层走同一条合成路径', () => {
    const layer = line({ x: 2, y: 1, w: 3, points: [{ x: 0, y: 0 }, { x: 2, y: 0 }] });
    const canvas: CanvasDoc = {
      id: 'c', name: 'c', cols: 20, rows: 5, fontSize: 16, theme: 'xterm', layers: [layer],
    };
    const grid = compositeCanvas(canvas, 16);
    expect(grid[1]?.[2]?.ch).toBe('─');
    expect(grid[1]?.[4]?.ch).toBe('─');
    expect(grid[1]?.[5]).toBeUndefined();
    expect(layerBounds(layer, 16)).toEqual({ x: 2, y: 1, w: 3, h: 1 });
  });
});
