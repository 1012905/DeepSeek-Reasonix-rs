import { describe, expect, it, vi } from 'vitest';
import {
  AI_DEFAULT_WIDTH,
  AI_MAX_WIDTH,
  AI_MIN_WIDTH,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
} from '../src/editor/store/types';
import type { BrushSize } from '../src/editor/model/brush';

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
const { loadPrefs, preferencesOf } = await import('../src/editor/store/prefs');

describe('侧栏宽度', () => {
  it('左右 setter 各自按自己的上下限夹取', () => {
    useEditor.setState({ leftWidth: SIDEBAR_DEFAULT_WIDTH, rightWidth: SIDEBAR_DEFAULT_WIDTH });
    useEditor.getState().setLeftWidth(-1);
    expect(useEditor.getState().leftWidth).toBe(SIDEBAR_MIN_WIDTH.left);
    useEditor.getState().setLeftWidth(999);
    expect(useEditor.getState().leftWidth).toBe(SIDEBAR_MAX_WIDTH);
    useEditor.getState().setRightWidth(-1);
    expect(useEditor.getState().rightWidth).toBe(SIDEBAR_MIN_WIDTH.right);
    useEditor.getState().setRightWidth(999);
    expect(useEditor.getState().rightWidth).toBe(SIDEBAR_MAX_WIDTH);
  });

  it('偏好读回按左右各自上下限夹取，缺省用统一默认值', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({ leftWidth: 999, rightWidth: -1 }));
    const clamped = loadPrefs();
    expect(clamped.leftWidth).toBe(SIDEBAR_MAX_WIDTH);
    expect(clamped.rightWidth).toBe(SIDEBAR_MIN_WIDTH.right);

    storage.delete('termgrid.prefs.v1');
    const fallback = loadPrefs();
    expect(fallback.leftWidth).toBe(SIDEBAR_DEFAULT_WIDTH);
    expect(fallback.rightWidth).toBe(SIDEBAR_DEFAULT_WIDTH);
  });
});

describe('AI 面板宽度', () => {
  it('setter 按上下限夹取，宽度可写回偏好', () => {
    useEditor.getState().setAiWidth(-1);
    expect(useEditor.getState().aiWidth).toBe(AI_MIN_WIDTH);
    useEditor.getState().setAiWidth(9999);
    expect(useEditor.getState().aiWidth).toBe(AI_MAX_WIDTH);
    useEditor.getState().setAiWidth(444);
    expect(preferencesOf(useEditor.getState()).aiWidth).toBe(444);
  });

  it('偏好读回夹取非法值，缺省用默认宽度', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({ aiWidth: 9999 }));
    expect(loadPrefs().aiWidth).toBe(AI_MAX_WIDTH);
    storage.set('termgrid.prefs.v1', JSON.stringify({ aiWidth: 0 }));
    expect(loadPrefs().aiWidth).toBe(AI_MIN_WIDTH);

    storage.delete('termgrid.prefs.v1');
    expect(loadPrefs().aiWidth).toBe(AI_DEFAULT_WIDTH);
  });
});

describe('侧栏显隐', () => {
  it('偏好读回逐项验布尔，缺省都显示', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({ sideHidden: { left: true, right: 'yes' } }));
    expect(loadPrefs().sideHidden).toEqual({ left: true, right: false });

    storage.delete('termgrid.prefs.v1');
    expect(loadPrefs().sideHidden).toEqual({ left: false, right: false });
  });

  it('翻转只改显隐，不动宽度', () => {
    useEditor.setState({ leftWidth: 321, sideHidden: { left: false, right: false } });
    useEditor.getState().setSideHidden('left', true);
    expect(useEditor.getState().sideHidden).toEqual({ left: true, right: false });
    expect(useEditor.getState().leftWidth).toBe(321);

    useEditor.getState().setSideHidden('left', false);
    expect(useEditor.getState().sideHidden.left).toBe(false);
  });
});

describe('字体样式偏好', () => {
  it('读回合法样式，非法值回终端字', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({ textFace: 'shadow' }));
    expect(loadPrefs().textFace).toBe('shadow');
    storage.set('termgrid.prefs.v1', JSON.stringify({ textFace: 'nope' }));
    expect(loadPrefs().textFace).toBe('terminal');
    storage.delete('termgrid.prefs.v1');
  });
});

describe('文本新建预设偏好', () => {
  it('读回时夹取字距 / 行距，缺省保持左对齐与折行', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      textPreset: { scale: 2, tracking: 9, lineGap: -1, align: 'center', wrap: false, fill: { kind: 'rgb', r: 1, g: 2, b: 3 } },
    }));
    expect(loadPrefs().textPreset).toMatchObject({
      scale: 2, tracking: 3, lineGap: 0, align: 'center', wrap: false,
      fill: { kind: 'rgb', r: 1, g: 2, b: 3 },
    });
    storage.set('termgrid.prefs.v1', JSON.stringify({ textPreset: { align: 'nope' } }));
    expect(loadPrefs().textPreset).toMatchObject({ scale: 1, tracking: 1, lineGap: 0, align: 'left', wrap: true });
    storage.delete('termgrid.prefs.v1');
  });
});

describe('填充笔偏好', () => {
  it('读回合法模式、笔头与单色', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      penMode: 'fill',
      fillPen: { nib: { kind: 'square', size: 3 }, color: { kind: 'rgb', r: 1, g: 2, b: 3, presetId: 'c1' } },
    }));
    const prefs = loadPrefs();
    expect(prefs.penMode).toBe('fill');
    expect(prefs.fillPen).toEqual({
      nib: { kind: 'square', size: 3 },
      color: { kind: 'rgb', r: 1, g: 2, b: 3, presetId: 'c1' },
    });
    storage.delete('termgrid.prefs.v1');
  });

  it('非法模式回自定义，非法笔头回方 1，非法颜色回跟随主题', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      penMode: 'spray',
      fillPen: { nib: { kind: 'square', size: 9 }, color: 'red' },
    }));
    const prefs = loadPrefs();
    expect(prefs.penMode).toBe('custom');
    expect(prefs.fillPen).toEqual({ nib: { kind: 'square', size: 1 } });
    storage.delete('termgrid.prefs.v1');
  });

  it('setter 吸附笔头并保留颜色', () => {
    useEditor.setState({ penMode: 'custom', fillPen: { nib: { kind: 'height' }, color: { kind: 'palette', index: 2 } } });
    useEditor.getState().setPenMode('fill');
    useEditor.getState().setFillPen({ nib: { kind: 'square', size: 4 } });
    expect(useEditor.getState().penMode).toBe('fill');
    expect(useEditor.getState().fillPen).toEqual({
      nib: { kind: 'square', size: 4 },
      color: { kind: 'palette', index: 2 },
    });
  });
});

describe('阴影笔偏好', () => {
  it('读回合法模式、字形与单色', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      penMode: 'shade',
      shadePen: { glyph: '▓', color: { kind: 'rgb', r: 4, g: 5, b: 6, presetId: 'c2' } },
    }));
    const prefs = loadPrefs();
    expect(prefs.penMode).toBe('shade');
    expect(prefs.shadePen).toEqual({
      glyph: '▓',
      color: { kind: 'rgb', r: 4, g: 5, b: 6, presetId: 'c2' },
    });
    storage.delete('termgrid.prefs.v1');
  });

  it('非法模式回自定义，非法字形回浅档，非法颜色回跟随主题', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      penMode: 'spray',
      shadePen: { glyph: 'A', color: 'red' },
    }));
    const prefs = loadPrefs();
    expect(prefs.penMode).toBe('custom');
    expect(prefs.shadePen).toEqual({ glyph: '░' });
    storage.delete('termgrid.prefs.v1');
  });

  it('setter 吸附字形并保留颜色', () => {
    useEditor.setState({ penMode: 'custom', shadePen: { glyph: '░', color: { kind: 'palette', index: 2 } } });
    useEditor.getState().setPenMode('shade');
    useEditor.getState().setShadePen({ glyph: '█' });
    expect(useEditor.getState().penMode).toBe('shade');
    expect(useEditor.getState().shadePen).toEqual({
      glyph: '█',
      color: { kind: 'palette', index: 2 },
    });
  });
});

describe('画笔粗细偏好', () => {
  it('读回时吸附到整格档，缺省为 1', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({ brushSize: 0.3 }));
    expect(loadPrefs().brushSize).toBe(1);

    storage.set('termgrid.prefs.v1', JSON.stringify({ brushSize: 2.6 }));
    expect(loadPrefs().brushSize).toBe(3);

    storage.delete('termgrid.prefs.v1');
    expect(loadPrefs().brushSize).toBe(1);
  });

  it('setter 把任意数值吸附到最近整格档', () => {
    useEditor.setState({ brush: { ch: '█' }, brushSize: 1 });
    useEditor.getState().setBrushSize(2.6 as BrushSize);
    expect(useEditor.getState().brushSize).toBe(3);
    useEditor.getState().setBrushSize(0.1 as BrushSize);
    expect(useEditor.getState().brushSize).toBe(1);
    useEditor.getState().setBrushSize(9 as BrushSize);
    expect(useEditor.getState().brushSize).toBe(5);
  });
});

describe('线条种类偏好', () => {
  it('读回合法种类，非法或缺失回直线', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({ lineKind: 'bezier' }));
    expect(loadPrefs().lineKind).toBe('bezier');
    storage.set('termgrid.prefs.v1', JSON.stringify({ lineKind: 'nope' }));
    expect(loadPrefs().lineKind).toBe('straight');
    storage.delete('termgrid.prefs.v1');
    expect(loadPrefs().lineKind).toBe('straight');
  });

  it('setLineKind 只改界面状态', () => {
    useEditor.setState({ lineKind: 'straight' });
    useEditor.getState().setLineKind('polyline');
    expect(useEditor.getState().lineKind).toBe('polyline');
  });
});

describe('图形种类与线型偏好', () => {
  it('读回合法种类与各形状的线型，非法值回默认', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      shapeKind: 'ellipse',
      shapeVariants: { rect: 'heavy', ellipse: 'double', triangle: 'heavy' },
    }));
    const prefs = loadPrefs();
    expect(prefs.shapeKind).toBe('ellipse');
    expect(prefs.shapeVariants).toEqual({
      rect: 'heavy',
      ellipse: 'double',
      triangle: 'single',
    });

    storage.set('termgrid.prefs.v1', JSON.stringify({ shapeKind: 'circle' }));
    expect(loadPrefs().shapeKind).toBe('rect');
    storage.delete('termgrid.prefs.v1');
  });

  it('setter 只改当前种类的线型，不覆盖其他形状', () => {
    useEditor.setState({
      shapeKind: 'rect',
      shapeVariants: { rect: 'single', ellipse: 'round', triangle: 'single' },
    });
    useEditor.getState().setShapeKind('triangle');
    useEditor.getState().setShapeVariant('ascii');
    expect(useEditor.getState().shapeVariants).toEqual({
      rect: 'single',
      ellipse: 'round',
      triangle: 'ascii',
    });
    useEditor.getState().setShapeKind('rect');
    expect(useEditor.getState().shapeVariants.rect).toBe('single');
  });
});

describe('画布滚动位置偏好', () => {
  it('读回逐条验数，负值夹到 0，坏项丢弃', () => {
    storage.set('termgrid.prefs.v1', JSON.stringify({
      canvasScroll: {
        a: { left: 12, top: 34 },
        b: { left: -5, top: 6 },
        c: 'x',
        '': { left: 1, top: 1 },
      },
    }));
    expect(loadPrefs().canvasScroll).toEqual({
      a: { left: 12, top: 34 },
      b: { left: 0, top: 6 },
    });
    storage.delete('termgrid.prefs.v1');
  });

  it('setter 按画布写入并写回偏好，同值不换对象', () => {
    useEditor.setState({ canvasScroll: {} });
    useEditor.getState().setCanvasScroll('a', 10, 20);
    expect(useEditor.getState().canvasScroll).toEqual({ a: { left: 10, top: 20 } });
    expect(preferencesOf(useEditor.getState()).canvasScroll).toEqual({ a: { left: 10, top: 20 } });

    const same = useEditor.getState().canvasScroll;
    useEditor.getState().setCanvasScroll('a', 10, 20);
    expect(useEditor.getState().canvasScroll).toBe(same);
    useEditor.setState({ canvasScroll: {} });
  });
});
