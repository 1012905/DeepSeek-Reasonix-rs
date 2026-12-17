import { describe, expect, it, vi } from 'vitest';
import type { PointerEvent as ReactPointerEvent } from 'react';
import type { CanvasDoc, GroupLayer, ProjectDoc, RasterLayer, Rect, ShapeLayer, TextLayer } from '../src/types';
import { moveHandlePoint } from '../src/editor/model/handles';
import type { MoveHandlePoint } from '../src/editor/model/handles';
import type { Drag } from '../src/editor/stage/pointer';

const metricsCtx = {
  font: '',
  measureText: (text: string) => ({
    width: text === '中' ? 20 : 10,
    fontBoundingBoxAscent: 16,
    fontBoundingBoxDescent: 4,
  }),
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
const { createStagePointer } = await import('../src/editor/stage/pointer');
const { topLayerAt, selectedUnder, countIntersect } = await import('../src/editor/stage/hit');

const overlay = {
  focus() {},
  setPointerCapture() {},
  hasPointerCapture: () => true,
  releasePointerCapture() {},
  getBoundingClientRect: () => ({ left: 0, top: 0, width: 200, height: 200 }),
};

const eventAt = (x: number, y: number) => ({
  button: 0,
  pointerId: 1,
  clientX: x * 10 + 5,
  clientY: y * 20 + 5,
  shiftKey: false,
  altKey: false,
  currentTarget: overlay,
}) as unknown as ReactPointerEvent<HTMLCanvasElement>;

describe('wide glyph hit', () => {
  it('宽字符右半格命中字符所在图层', () => {
    const lower: RasterLayer = {
      id: 'lower', name: '下层', visible: true, locked: false, type: 'raster',
      cells: { '1,0': { ch: 'X' } },
    };
    const upper: RasterLayer = {
      id: 'upper', name: '上层', visible: true, locked: false, type: 'raster',
      cells: { '0,0': { ch: '中' } },
    };
    const canvas: CanvasDoc = {
      id: 'c', name: '画布', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers: [lower, upper],
    };

    expect(topLayerAt(canvas, 16, { x: 1, y: 0 })?.id).toBe('upper');
  });
});

describe('group content hit', () => {
  const canvasOf = (layers: CanvasDoc['layers']): CanvasDoc => ({
    id: 'c', name: '画布', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers,
  });
  const groupOf = (id: string, children: CanvasDoc['layers'], patch: Partial<GroupLayer> = {}): GroupLayer => ({
    id, name: '组', visible: true, locked: false, type: 'group', children, ...patch,
  });
  const rasterAt = (id: string, x: number, ch: string, visible = true, locked = false): RasterLayer => ({
    id, name: id, visible, locked, type: 'raster', cells: { [`${x},0`]: { ch } },
  });
  const text = (): TextLayer => ({
    id: 't', name: '字', visible: true, locked: false, type: 'text',
    x: 0, y: 0, w: 8, text: 'AB', align: 'left', wrap: false, style: {},
  });
  const shape = (): ShapeLayer => ({
    id: 's', name: '框', visible: true, locked: false, type: 'shape',
    kind: 'rect', x: 0, y: 0, w: 6, h: 4, variant: 'single', frame: {}, fill: null,
  });

  it('成员之间的空隙不命中组', () => {
    const group = groupOf('g', [rasterAt('a', 0, 'A'), rasterAt('b', 4, 'B')]);
    const canvas = canvasOf([group]);
    expect(topLayerAt(canvas, 16, { x: 2, y: 0 })).toBeNull();
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })?.id).toBe('g');
  });

  it('图形的未填充内部不命中组，边框命中', () => {
    const canvas = canvasOf([groupOf('g', [shape()])]);
    expect(topLayerAt(canvas, 16, { x: 3, y: 2 })).toBeNull();
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })?.id).toBe('g');
  });

  it('文本的盒内留白不命中组，字形命中', () => {
    const canvas = canvasOf([groupOf('g', [text()])]);
    expect(topLayerAt(canvas, 16, { x: 5, y: 0 })).toBeNull();
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })?.id).toBe('g');
  });

  it('嵌套组的空隙不命中，内层内容命中外层组', () => {
    const inner = groupOf('inner', [rasterAt('a', 0, 'A')]);
    const outer = groupOf('outer', [inner, rasterAt('b', 6, 'B')]);
    const canvas = canvasOf([outer]);
    expect(topLayerAt(canvas, 16, { x: 3, y: 0 })).toBeNull();
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })?.id).toBe('outer');
  });

  it('隐藏成员不算组内容', () => {
    const canvas = canvasOf([groupOf('g', [rasterAt('a', 0, 'A', false)])]);
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })).toBeNull();
  });

  it('锁定成员不撑起组，点击穿透到下层', () => {
    const group = groupOf('g', [rasterAt('a', 0, 'A'), rasterAt('b', 4, 'B', true, true)]);
    const canvas = canvasOf([rasterAt('below', 4, 'C'), group]);
    expect(topLayerAt(canvas, 16, { x: 4, y: 0 })?.id).toBe('below');
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })?.id).toBe('g');
  });

  it('锁定组整棵子树都不命中', () => {
    const canvas = canvasOf([rasterAt('below', 0, 'C'), groupOf('g', [rasterAt('a', 0, 'A')], { locked: true })]);
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 })?.id).toBe('below');
  });

  it('框选按未锁定内容相交，锁定背景不吸附整组', () => {
    const group = groupOf('g', [rasterAt('a', 0, 'A'), rasterAt('bg', 10, 'B', true, true)]);
    const canvas = canvasOf([group]);
    expect(countIntersect(canvas, 16, { x: 10, y: 0, w: 2, h: 1 })).toBe(0);
    expect(countIntersect(canvas, 16, { x: 0, y: 0, w: 2, h: 1 })).toBe(1);
  });

  it('已选中组的锁定成员不算拖动抓点', () => {
    const group = groupOf('g', [rasterAt('a', 0, 'A'), rasterAt('b', 4, 'B', true, true)]);
    const canvas = canvasOf([group]);
    const project: ProjectDoc = {
      id: 'p', name: 'p', createdAt: 0, updatedAt: 0, canvases: [canvas], components: [],
      presets: { colors: [], styles: [] }, activeCanvasId: 'c',
    };
    expect(selectedUnder(project, ['g'], { x: 4.5, y: 0.5 })).toBeNull();
    expect(selectedUnder(project, ['g'], { x: 0.5, y: 0.5 })?.id).toBe('g');
  });

  it('组内宽字符的右半格命中组', () => {
    const canvas = canvasOf([groupOf('g', [rasterAt('a', 0, '中')])]);
    expect(topLayerAt(canvas, 16, { x: 1, y: 0 })?.id).toBe('g');
  });

  it('根层单体文本的留白仍按包围盒命中', () => {
    const canvas = canvasOf([text()]);
    expect(topLayerAt(canvas, 16, { x: 5, y: 0 })?.id).toBe('t');
  });

  it('进入组后直接子层也按内容命中', () => {
    const group = groupOf('g', [text()]);
    const canvas = canvasOf([group]);
    expect(topLayerAt(canvas, 16, { x: 5, y: 0 }, group.children, true)).toBeNull();
    expect(topLayerAt(canvas, 16, { x: 0, y: 0 }, group.children, true)?.id).toBe('t');
  });
});

describe('selected slop', () => {
  const raster: RasterLayer = {
    id: 'r', name: '栅格', visible: true, locked: false, type: 'raster',
    cells: { '2,0': { ch: 'A' } },
  };
  const canvas: CanvasDoc = {
    id: 'c', name: '画布', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers: [raster],
  };
  const project: ProjectDoc = {
    id: 'p', name: 'p', createdAt: 0, updatedAt: 0, canvases: [canvas], components: [],
    presets: { colors: [], styles: [] }, activeCanvasId: 'c',
  };
  // 格宽 10px：框左边缘 20px，13px 在 8px 容差内，11px 超出
  const atPixel = (clientX: number) => ({ ...eventAt(0, 0), clientX });
  const mount = (moveHandle: MoveHandlePoint | null = null, selectionUnion: Rect | null = null) => {
    raster.cells = { '2,0': { ch: 'A' } };
    useEditor.setState({
      project,
      activeLayerId: 'r',
      selectedIds: ['r'],
      groupPath: [],
      region: null,
      tool: 'select',
      past: [],
      future: [],
      pending: null,
    });
    const dragRef: { current: Drag | null } = { current: null };
    const pointer = createStagePointer({
      canvas,
      metrics: {
        fontSize: 16, cellW: 10, cellH: 20, baseline: 16, ascent: 16, descent: 4, fontFamily: 'test',
      },
      zoom: 1,
      overlayRef: { current: overlay as unknown as HTMLCanvasElement },
      dragRef,
      handles: null,
      activeLayer: raster,
      selectionUnion,
      moveHandle,
      context: [raster],
      spaceDown: false,
      pendingLineRef: { current: null },
      onHover() {},
      setPreview() {},
      setPenPreview() {},
      setCursor() {},
      insideGroup: false,
    });
    return { dragRef, pointer };
  };

  it('框外 8px 内按下进入移动，并按格位移', () => {
    const { pointer } = mount();
    pointer.onPointerDown(atPixel(13));
    pointer.onPointerMove(atPixel(23));
    expect(raster.cells).toEqual({ '3,0': { ch: 'A' } });
  });

  it('超出 8px 不进入移动，仍按空白起框选', () => {
    const { dragRef, pointer } = mount();
    pointer.onPointerDown(atPixel(11));
    expect(dragRef.current?.kind).toBe('marquee');
  });

  it('悬挂移动手柄按下即进入移动，并按格位移', () => {
    const handle = moveHandlePoint({ x: 2, y: 0, w: 1, h: 1 }, 10, 20, 1, 200, 200);
    expect(handle?.side).toBe('below');
    const { dragRef, pointer } = mount(handle, { x: 2, y: 0, w: 1, h: 1 });
    const down = { ...eventAt(0, 0), clientX: handle!.x, clientY: handle!.y };
    pointer.onPointerDown(down);
    expect(dragRef.current?.kind).toBe('move');
    pointer.onPointerMove({ ...down, clientY: handle!.y + 20 });
    expect(raster.cells).toEqual({ '2,1': { ch: 'A' } });
  });
});

describe('pointer cancel', () => {
  it('取消移动会恢复图层并丢弃历史', () => {
    const raster: RasterLayer = {
      id: 'r', name: '栅格', visible: true, locked: false, type: 'raster',
      cells: { '0,0': { ch: 'A' } },
    };
    const canvas: CanvasDoc = {
      id: 'c', name: '画布', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers: [raster],
    };
    const project: ProjectDoc = {
      id: 'p', name: 'p', createdAt: 0, updatedAt: 0, canvases: [canvas], components: [],
      presets: { colors: [], styles: [] }, activeCanvasId: 'c',
    };
    useEditor.setState({
      project,
      activeLayerId: 'r',
      selectedIds: ['r'],
      groupPath: [],
      region: null,
      tool: 'select',
      past: [],
      future: [],
      pending: null,
    });

    const dragRef: { current: Drag | null } = { current: null };
    const pointer = createStagePointer({
      canvas,
      metrics: {
        fontSize: 16, cellW: 10, cellH: 20, baseline: 16, ascent: 16, descent: 4, fontFamily: 'test',
      },
      zoom: 1,
      overlayRef: { current: overlay as unknown as HTMLCanvasElement },
      dragRef,
      handles: null,
      activeLayer: raster,
      selectionUnion: null,
      moveHandle: null,
      context: [raster],
      spaceDown: false,
      pendingLineRef: { current: null },
      onHover() {},
      setPreview() {},
      setPenPreview() {},
      setCursor() {},
      insideGroup: false,
    });

    pointer.onPointerDown(eventAt(0, 0));
    pointer.onPointerMove(eventAt(2, 0));
    expect(useEditor.getState().project.canvases[0].layers[0]).toMatchObject({
      cells: { '2,0': { ch: 'A' } },
    });

    pointer.onPointerCancel(eventAt(2, 0));
    expect(useEditor.getState().project.canvases[0].layers[0]).toMatchObject({
      cells: { '0,0': { ch: 'A' } },
    });
    expect(useEditor.getState().pending).toBeNull();
    expect(useEditor.getState().past).toHaveLength(0);
  });
});
