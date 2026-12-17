import { describe, expect, it, vi } from 'vitest';
import type { CanvasDoc, CellStyle, FillPen, ProjectDoc, RasterLayer, ShadePen } from '../src/types';
import { stylePatch } from '../src/types';
import type { BrushSize } from '../src/editor/model/brush';
import type { FillEdge } from '../src/editor/model/fillPen';

// store 加载时就要 localStorage 与 canvas 度量，先装桩再动态引入
const metricsCtx = {
  font: '',
  measureText: () => ({ width: 9, fontBoundingBoxAscent: 15, fontBoundingBoxDescent: 4 }),
};
const storage = new Map<string, string>();
const localStorageStub = {
  getItem: (key: string) => storage.get(key) ?? null,
  setItem: (key: string, value: string) => { storage.set(key, String(value)); },
  removeItem: (key: string) => { storage.delete(key); },
};

vi.stubGlobal('localStorage', localStorageStub);
vi.stubGlobal('document', {
  createElement: () => ({ style: {}, width: 0, height: 0, getContext: () => metricsCtx }),
});
vi.stubGlobal('window', {
  devicePixelRatio: 1,
  localStorage: localStorageStub,
  setTimeout: globalThis.setTimeout,
  clearTimeout: globalThis.clearTimeout,
  addEventListener: () => {},
  removeEventListener: () => {},
  matchMedia: () => ({ matches: false }),
});

const { useEditor } = await import('../src/editor/store/index');

const boot = (cells: RasterLayer['cells'], patch: Partial<RasterLayer> = {}) => {
  const layer: RasterLayer = {
    id: 'raster', name: '画笔', visible: true, locked: false, type: 'raster', cells, ...patch,
  };
  const canvas: CanvasDoc = {
    id: 'c1', name: 'main', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers: [layer],
  };
  const project: ProjectDoc = {
    id: 'p', name: 'p', createdAt: 0, updatedAt: 0, canvases: [canvas], components: [],
    presets: { colors: [], styles: [] }, activeCanvasId: 'c1',
  };
  useEditor.setState({
    project,
    brush: {},
    brushSize: 1,
    penMode: 'custom',
    fillPen: { nib: { kind: 'square', size: 1 } },
    shadePen: { glyph: '░' },
    activeLayerId: 'raster',
    groupPath: [],
    region: null,
    status: '',
    hoverFrac: null,
    past: [],
    future: [],
    pending: null,
  });
};

const cellsNow = () => (useEditor.getState().project.canvases[0].layers[0] as RasterLayer).cells;

describe('区域移动', () => {
  it('移动空格时清除目标旧像素', () => {
    boot({
      '0,0': { ch: 'A' },
      '2,0': { ch: 'X' },
      '3,0': { ch: 'Y' },
    });
    const baseCells = structuredClone(cellsNow());
    const state = useEditor.getState();
    state.begin();
    state.applyRegionDrag('raster', baseCells, { x: 0, y: 0, w: 2, h: 1 }, 2, 0);
    state.commit();

    expect(cellsNow()).toEqual({ '2,0': { ch: 'A' } });
    expect(useEditor.getState().region).toEqual({ x: 2, y: 0, w: 2, h: 1 });
  });
});

const stroke = (
  brush: CellStyle,
  x = 1,
  y = 1,
  size: BrushSize = 1,
  fracX = 0.5,
  fracY = 0.5,
) => {
  useEditor.setState({ brush, brushSize: size });
  const state = useEditor.getState();
  state.begin();
  state.paintStamp(x, y, fracX, fracY);
  state.commit();
};

const fillStroke = (
  pen: FillPen,
  x = 1,
  y = 1,
  fracX = 0.5,
  fracY = 0.5,
  edge?: FillEdge,
  first = false,
) => {
  useEditor.setState({ penMode: 'fill', fillPen: pen });
  const state = useEditor.getState();
  state.begin();
  state.paintStamp(x, y, fracX, fracY, { mode: 'fill', pen, edge, first });
  state.commit();
};

const shadeStroke = (
  pen: ShadePen,
  x = 1,
  y = 1,
  size: BrushSize = 1,
) => {
  useEditor.setState({ penMode: 'shade', shadePen: pen, brushSize: size });
  const state = useEditor.getState();
  state.begin();
  state.paintStamp(x, y, 0.5, 0.5, { mode: 'shade', shade: pen });
  state.commit();
};

// 落笔是逐属性 patch：画笔没设的槽不动原格子，置空的槽写终端默认
describe('paintStamp', () => {
  it('字符槽不设时只改属性，原字符保留', () => {
    boot({ '1,1': { ch: 'A', bold: true } });
    stroke({ fg: { kind: 'palette', index: 1 } });
    expect(cellsNow()['1,1']).toEqual({ ch: 'A', bold: true, fg: { kind: 'palette', index: 1 } });
  });

  it('属性槽不设时只改字符，原属性保留', () => {
    boot({ '1,1': { ch: 'A', bold: true, fg: { kind: 'palette', index: 3 } } });
    stroke({ ch: 'B' });
    expect(cellsNow()['1,1']).toEqual({ ch: 'B', bold: true, fg: { kind: 'palette', index: 3 } });
  });

  it('置空的槽写终端默认，盖住原值', () => {
    boot({ '1,1': { ch: 'A', bold: true, fg: { kind: 'palette', index: 3 } } });
    stroke({ ch: ' ', fg: 'default' });
    expect(cellsNow()['1,1']).toEqual({ ch: ' ', bold: true, fg: 'default' });
  });

  it('一格没写任何槽时不留空条目', () => {
    boot({});
    stroke({});
    expect(cellsNow()).toEqual({});
  });

  it('只剩预设样式引用时也不留条目', () => {
    boot({});
    stroke({ presetId: 'style' });
    expect(cellsNow()).toEqual({});
  });

  it('没有实际写入时 commit 不入撤销栈', () => {
    boot({});
    stroke({});
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('锁定图层落笔不入撤销栈', () => {
    boot({}, { locked: true });
    stroke({ ch: 'A' });
    expect(cellsNow()).toEqual({});
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('实际写入只记一条历史', () => {
    boot({});
    stroke({ ch: 'A' });
    expect(cellsNow()['1,1']).toEqual({ ch: 'A' });
    expect(useEditor.getState().past).toHaveLength(1);
  });

  it('重复涂同样式不新增历史', () => {
    boot({ '1,1': { ch: 'A', bold: true } });
    stroke({ ch: 'A', bold: true });
    expect(cellsNow()['1,1']).toEqual({ ch: 'A', bold: true });
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('2 档按 2×2 整格方笔落下', () => {
    boot({});
    stroke({ ch: '█' }, 1, 1, 2);
    expect(cellsNow()).toEqual({
      '1,1': { ch: '█' },
      '2,1': { ch: '█' },
      '1,2': { ch: '█' },
      '2,2': { ch: '█' },
    });
  });

  it('非实心块按 N×N 落同字符方笔', () => {
    boot({});
    stroke({ ch: 'A' }, 1, 1, 2);
    expect(cellsNow()).toEqual({
      '1,1': { ch: 'A' },
      '2,1': { ch: 'A' },
      '1,2': { ch: 'A' },
      '2,2': { ch: 'A' },
    });
  });

  it('5 档落 5×5 方笔', () => {
    boot({});
    stroke({ ch: 'A' }, 3, 3, 5);
    expect(Object.keys(cellsNow())).toHaveLength(25);
  });

  it('非实心块字符槽不设时只写属性，原字符保留', () => {
    boot({ '2,2': { ch: 'B' } });
    stroke({ fg: { kind: 'palette', index: 1 } }, 2, 2, 2);
    expect(cellsNow()).toEqual({
      '2,2': { ch: 'B', fg: { kind: 'palette', index: 1 } },
      '3,2': { fg: { kind: 'palette', index: 1 } },
      '2,3': { fg: { kind: 'palette', index: 1 } },
      '3,3': { fg: { kind: 'palette', index: 1 } },
    });
  });

  it('切字符不改整格粗细，细档由 setter 吸附到 1', () => {
    boot({});
    useEditor.setState({ brush: { ch: '█' }, brushSize: 2 });
    useEditor.getState().setBrush({ ch: 'A' });
    expect(useEditor.getState().brushSize).toBe(2);
    useEditor.getState().setBrushSize(0.1 as BrushSize);
    expect(useEditor.getState().brushSize).toBe(1);
  });

  it('吸管换字符时保留当前整格粗细', () => {
    boot({ '1,1': { ch: 'A' } });
    useEditor.setState({ brush: { ch: '█' }, brushSize: 3 });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().brush.ch).toBe('A');
    expect(useEditor.getState().brushSize).toBe(3);
  });
});

// 填充笔只写块字形、单色与自动 inverse；不再合并旧格子的属性
describe('填充笔落笔', () => {
  const color = { kind: 'palette' as const, index: 4 };
  const pen = (nib: FillPen['nib']): FillPen => ({ nib, color });

  it('高笔正向贴底，1/8 落到 fg', () => {
    boot({});
    fillStroke(pen({ kind: 'height' }), 1, 1, 0.5, 0.99, 'bottom');
    expect(cellsNow()['1,1']).toEqual({ ch: '▁', fg: color });
  });

  it('高笔反向贴顶，补字形加 inverse', () => {
    boot({});
    fillStroke(pen({ kind: 'height' }), 1, 1, 0.5, 0.01, 'top');
    expect(cellsNow()['1,1']).toEqual({ ch: '▇', fg: color, inverse: true });
  });

  it('宽笔反向贴右，用 ▉ 补右侧 1/8', () => {
    boot({});
    fillStroke(pen({ kind: 'width' }), 1, 1, 0.99, 0.5, 'right');
    expect(cellsNow()['1,1']).toEqual({ ch: '▉', fg: color, inverse: true });
  });

  it('空块首笔强制最薄档，后续移动按指针级别覆盖', () => {
    boot({});
    fillStroke(pen({ kind: 'height' }), 1, 1, 0.5, 0.5, 'bottom', true);
    expect(cellsNow()['1,1']).toEqual({ ch: '▁', fg: color });
    fillStroke(pen({ kind: 'height' }), 1, 1, 0.5, 0.5, 'bottom');
    expect(cellsNow()['1,1']).toEqual({ ch: '▄', fg: color });
  });

  it('方笔整格替换，不保留旧字符与属性', () => {
    boot({ '1,1': { ch: 'A', bold: true }, '2,1': { ch: 'B' } });
    fillStroke(pen({ kind: 'square', size: 2 }), 1, 1);
    expect(cellsNow()).toEqual({
      '1,1': { ch: '█', fg: color },
      '2,1': { ch: '█', fg: color },
      '1,2': { ch: '█', fg: color },
      '2,2': { ch: '█', fg: color },
    });
  });

  it('象限笔在象限族内并集', () => {
    boot({ '1,1': { ch: '▌' } });
    fillStroke(pen({ kind: 'quadrant' }), 1, 1, 0.75, 0.25);
    expect(cellsNow()['1,1']).toEqual({ ch: '▛', fg: color });

    boot({ '1,1': { ch: '▚' } });
    fillStroke(pen({ kind: 'quadrant' }), 1, 1, 0.25, 0.75);
    expect(cellsNow()['1,1']).toEqual({ ch: '▙', fg: color });
  });

  it('象限笔遇到 1/8 条带时后写覆盖', () => {
    boot({ '1,1': { ch: '▁' } });
    fillStroke(pen({ kind: 'quadrant' }), 1, 1, 0.25, 0.25);
    expect(cellsNow()['1,1']).toEqual({ ch: '▘', fg: color });
  });

  it('象限笔并到反向填充格时按可见区域并集', () => {
    // 高笔顶半区落出的 ▄ + inverse 实际显示上半格，再点右下象限应得到上半格 + 右下
    boot({ '1,1': { ch: '▄', fg: color, inverse: true } });
    fillStroke(pen({ kind: 'quadrant' }), 1, 1, 0.75, 0.75);
    expect(cellsNow()['1,1']).toEqual({ ch: '▖', fg: color, inverse: true });
  });

  it('锁定图层不落笔也不入历史', () => {
    boot({}, { locked: true });
    fillStroke(pen({ kind: 'height' }), 1, 1, 0.5, 0.5, 'bottom');
    expect(cellsNow()).toEqual({});
    expect(useEditor.getState().past).toHaveLength(0);
  });
});

describe('填充笔吸管', () => {
  const color = { kind: 'palette' as const, index: 4 };
  const other = { kind: 'palette' as const, index: 6 };

  it('只吸颜色，笔头保留', () => {
    boot({ '1,1': { ch: '▁', fg: color } });
    useEditor.setState({ penMode: 'fill', fillPen: { nib: { kind: 'width' }, color: other } });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().fillPen).toEqual({ nib: { kind: 'width' }, color });
  });

  it('反向填充格吸 fg，普通反向格吸 bg', () => {
    boot({ '1,1': { ch: '▇', fg: color, inverse: true } });
    useEditor.setState({ penMode: 'fill', fillPen: { nib: { kind: 'height' } } });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().fillPen.color).toEqual(color);

    boot({ '1,1': { ch: 'A', fg: other, bg: color, inverse: true } });
    useEditor.setState({ penMode: 'fill', fillPen: { nib: { kind: 'height' } } });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().fillPen.color).toEqual(color);
  });
});

describe('阴影笔落笔', () => {
  const color = { kind: 'palette' as const, index: 5 };

  it('整格替换，不保留旧字符、bg 与属性', () => {
    boot({ '1,1': { ch: 'A', bold: true, bg: color } });
    shadeStroke({ glyph: '▒', color });
    expect(cellsNow()['1,1']).toEqual({ ch: '▒', fg: color });
  });

  it('颜色不设时只写字形，旧前景也清掉', () => {
    boot({ '1,1': { ch: 'A', fg: color, bold: true, inverse: true } });
    shadeStroke({ glyph: '░' });
    expect(cellsNow()['1,1']).toEqual({ ch: '░' });
  });

  it('2 档按 2×2 铺同一个阴影字', () => {
    boot({});
    shadeStroke({ glyph: '▓', color }, 1, 1, 2);
    expect(cellsNow()).toEqual({
      '1,1': { ch: '▓', fg: color },
      '2,1': { ch: '▓', fg: color },
      '1,2': { ch: '▓', fg: color },
      '2,2': { ch: '▓', fg: color },
    });
  });

  it('锁定图层不落笔也不入历史', () => {
    boot({}, { locked: true });
    shadeStroke({ glyph: '█', color });
    expect(cellsNow()).toEqual({});
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('一笔只记一条历史', () => {
    boot({});
    shadeStroke({ glyph: '░', color });
    expect(useEditor.getState().past).toHaveLength(1);
  });
});

describe('阴影笔吸管', () => {
  const color = { kind: 'palette' as const, index: 5 };
  const other = { kind: 'palette' as const, index: 7 };

  it('取颜色与阴影字', () => {
    boot({ '1,1': { ch: '▒', fg: color } });
    useEditor.setState({ penMode: 'shade', shadePen: { glyph: '▓', color: other } });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().shadePen).toEqual({ glyph: '▒', color });
  });

  it('非阴影字只取颜色，字形保留', () => {
    boot({ '1,1': { ch: 'A', fg: color } });
    useEditor.setState({ penMode: 'shade', shadePen: { glyph: '▓', color: other } });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().shadePen).toEqual({ glyph: '▓', color });
  });

  it('反向阴影格取可见的填充色', () => {
    boot({ '1,1': { ch: '▒', fg: other, bg: color, inverse: true } });
    useEditor.setState({ penMode: 'shade', shadePen: { glyph: '▓' } });
    useEditor.getState().pickCell(1, 1);
    expect(useEditor.getState().shadePen).toEqual({ glyph: '▒', color });
  });
});

// 选区套用没有属性的预设样式时只清空，不在空位落 id
describe('patchRegionStyle', () => {
  it('空选区套默认样式后仍然是空', () => {
    boot({});
    useEditor.setState({ region: { x: 1, y: 1, w: 2, h: 2 } });
    const state = useEditor.getState();
    state.patchRegionStyle({ ...stylePatch({}), presetId: 'style' });
    expect(cellsNow()).toEqual({});
  });
});
