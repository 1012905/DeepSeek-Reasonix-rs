import { describe, expect, it, vi } from 'vitest';
import type {
  CanvasDoc, GroupLayer, Layer, LineLayer, PresetStyle, ProjectDoc, RasterLayer, TextLayer,
} from '../src/types';
import { mergeSelectionPlan } from '../src/editor/model/tree';
import { artTextBounds, newArtText } from '../src/core/artText';
import { layoutText } from '../src/core/text';
import { layerLabel, layerMinSize } from '../src/editor/store/selectors';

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
const { clipboard } = await import('../src/editor/store/runtime');

const raster = (id: string, cells: RasterLayer['cells'], patch: Partial<RasterLayer> = {}): RasterLayer => ({
  id, name: id, visible: true, locked: false, type: 'raster', cells, ...patch,
});

const text = (patch: Partial<TextLayer> = {}): TextLayer => ({
  id: 'text', name: '文本', visible: true, locked: false, type: 'text',
  x: 1, y: 1, w: 0, text: 'A', align: 'left', wrap: false, style: {}, ...patch,
});

const art = (patch: Partial<TextLayer> = {}): TextLayer => text({
  id: 'art', name: '艺术字', x: 2, y: 2, art: newArtText('block'), ...patch,
});

const group = (id: string, children: Layer[], patch: Partial<GroupLayer> = {}): GroupLayer => ({
  id, name: id, visible: true, locked: false, type: 'group', children, ...patch,
});

const line = (patch: Partial<LineLayer> = {}): LineLayer => ({
  id: 'line', name: '线', visible: true, locked: false, type: 'line', kind: 'straight',
  x: 2, y: 2, w: 5, h: 1, points: [{ x: 0, y: 0 }, { x: 4, y: 0 }], style: { ch: '─' }, ...patch,
});

const boot = (
  layers: Layer[],
  active = layers[layers.length - 1]?.id ?? null,
  styles: PresetStyle[] = [],
) => {
  const canvas: CanvasDoc = { id: 'c1', name: 'main', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers };
  const project: ProjectDoc = {
    id: 'p', name: 'p', createdAt: 0, updatedAt: 0, canvases: [canvas], components: [],
    presets: { colors: [], styles }, activeCanvasId: 'c1',
  };
  useEditor.setState({
    project,
    activeLayerId: active,
    selectedIds: active ? [active] : [],
    groupPath: [],
    region: null,
    status: '',
    past: [],
    future: [],
    pending: null,
    editingTextId: null,
    hoverLayerId: null,
    expandedGroupIds: [],
  });
  clipboard.layers = [];
  clipboard.region = null;
  clipboard.pastes = 0;
};

const layersNow = () => useEditor.getState().project.canvases[0].layers;
const layerIds = () => layersNow().map((layer) => layer.id);

describe('图层剪贴板', () => {
  it('多图层复制按绘制顺序粘贴', () => {
    boot([raster('A', {}), raster('B', {}), raster('C', {})], 'C');
    useEditor.setState({ selectedIds: ['C', 'A'] });

    expect(useEditor.getState().copySelection()).toBe(true);
    useEditor.getState().pasteClipboard();
    expect(layersNow().map((layer) => layer.name)).toEqual(['A', 'B', 'C', 'A 副本', 'C 副本']);
  });

  it('栅格粘贴到右边缘时夹回画布', () => {
    boot([raster('edge', { '119,0': { ch: 'X' } })], 'edge');
    const canvas = useEditor.getState().project.canvases[0];
    canvas.cols = 120;
    canvas.rows = 30;

    useEditor.getState().copySelection();
    useEditor.getState().pasteClipboard();
    const copies = layersNow().slice(1) as RasterLayer[];
    expect(copies[0].cells).toEqual({ '119,1': { ch: 'X' } });
  });
});

describe('历史时序', () => {
  it('撤销先提交尚未提交的编辑', () => {
    boot([raster('r', { '0,0': { ch: 'A' } })], 'r');
    const state = useEditor.getState();
    state.begin();
    state.setLayerPosition('r', 'x', 1);
    state.commit();

    state.begin();
    state.setLayerPosition('r', 'x', 2);
    expect(useEditor.getState().pending).not.toBeNull();

    useEditor.getState().undo();
    expect((layersNow()[0] as RasterLayer).cells).toEqual({ '1,0': { ch: 'A' } });
    expect(useEditor.getState().pending).toBeNull();
    expect(useEditor.getState().past).toHaveLength(1);
    expect(useEditor.getState().future).toHaveLength(1);
  });
});

describe('文本几何', () => {
  it('终端字 Y 输入按完整高度夹取', () => {
    boot([text({ id: 't', x: 0, y: 0, text: 'A\nB\nC' })], 't');
    useEditor.getState().setLayerPosition('t', 'y', 9);
    expect((layersNow()[0] as TextLayer).y).toBe(7);
  });
});

describe('选择集', () => {
  it('范围选择可指定本次点击的图层为主选', () => {
    boot([raster('A', {}), raster('B', {}), raster('C', {})], 'C');
    useEditor.getState().setSelection(['A', 'B', 'C'], 'A');
    expect(useEditor.getState().selectedIds).toEqual(['A', 'B', 'C']);
    expect(useEditor.getState().activeLayerId).toBe('A');
  });
});

// 艺术字创建：单击自动宽，拖框定宽；创建即选中并打开内容框
describe('艺术字创建', () => {
  it('拖框建层取盒宽与预设折行，宽度进入固定列宽', () => {
    boot([]);
    const s = useEditor.getState();
    s.setTextFace('shadow');
    s.setTextPreset({ wrap: true });
    s.addLayerFromRect('text', { x: 2, y: 2, w: 10, h: 3 });
    const layer = layersNow()[0] as TextLayer;
    expect(layer.name).toMatch(/^艺术字 /);
    expect(layer.w).toBe(10);
    expect(layer.wrap).toBe(true);
    expect(layer.art).toMatchObject({ face: 'shadow', scale: 1 });
    expect(useEditor.getState().editingTextId).toBeNull();
    expect(useEditor.getState().textContentFocusId).toBe(layer.id);
    expect(useEditor.getState().panels.props).toBe(true);
  });

  it('单击艺术字自动宽；宽可改，高仍只读', () => {
    boot([]);
    useEditor.getState().setTextFace('block');
    useEditor.getState().addLayerFromRect('text', { x: 2, y: 2, w: 1, h: 1 });
    const id = layersNow()[0].id;
    expect((layersNow()[0] as TextLayer).w).toBe(0);
    const heightBefore = artTextBounds(layersNow()[0] as TextLayer).h;

    useEditor.getState().setLayerSize(id, 'w', 10);
    const resized = layersNow()[0] as TextLayer;
    expect(resized.w).toBe(10);
    expect(resized.wrap).toBe(true);

    useEditor.getState().setLayerSize(id, 'h', 5);
    expect(artTextBounds(layersNow()[0] as TextLayer).h).toBe(heightBefore);

    useEditor.getState().setLayerPosition(id, 'x', 5);
    expect((layersNow()[0] as TextLayer).x).toBe(5);
  });

  it('拖手柄改宽走盒宽，自动宽转固定开折行', () => {
    boot([art({ id: 'a', w: 0, text: 'A' })], 'a');
    const base = layersNow()[0] as TextLayer;
    useEditor.getState().applyLayerRect(base, { x: 4, y: 3, w: 6, h: 2 });
    expect(layersNow()[0]).toMatchObject({ x: 4, y: 3, w: 6, wrap: true });
  });

  it('终端字与艺术字互转，非 ASCII 保留原文', () => {
    boot([text({ id: 't', text: 'ABC' })], 't');
    useEditor.getState().setLayerTextFace('t', 'shadow');
    expect((layersNow()[0] as TextLayer).art?.face).toBe('shadow');
    useEditor.getState().setLayerTextFace('t', 'terminal');
    expect((layersNow()[0] as TextLayer).art).toBeUndefined();

    boot([text({ id: 'cn', text: '中文' })], 'cn');
    useEditor.getState().setLayerTextFace('cn', 'block');
    const converted = layersNow()[0] as TextLayer;
    expect(converted.art?.face).toBe('block');
    expect(converted.text).toBe('中文');

    boot([text({ id: 'box', text: 'AB', w: 8, wrap: true })], 'box');
    useEditor.getState().setLayerTextFace('box', 'shadow');
    expect(layersNow()[0]).toMatchObject({ w: 8, wrap: true });
    useEditor.getState().setLayerTextFace('box', 'terminal');
    expect(layersNow()[0]).toMatchObject({ w: 8, wrap: true });
  });

  it('新建与互转按墨迹下沿夹进画布', () => {
    boot([]);
    useEditor.getState().setTextFace('block');
    useEditor.getState().addLayerFromRect('text', { x: 2, y: 9, w: 1, h: 1 });
    const created = layersNow()[0] as TextLayer;
    const createdBounds = artTextBounds(created);
    expect(created.y).toBe(3);
    expect(createdBounds.y + createdBounds.h).toBe(10);

    boot([text({ id: 't', x: 2, y: 9, text: 'a' })], 't');
    useEditor.getState().setLayerTextFace('t', 'block');
    const converted = layersNow()[0] as TextLayer;
    const convertedBounds = artTextBounds(converted);
    expect(converted.y).toBe(3);
    expect(convertedBounds.y + convertedBounds.h).toBe(10);
  });
});

describe('艺术字排版原点', () => {
  it('按包围盒定位与移动时原点不为负，改内容或切终端字仍可见', () => {
    boot([art({ id: 'a', x: 0, y: 3, text: 'a' })], 'a');
    useEditor.getState().moveSelectionBy(0, -20);
    const layer = layersNow()[0] as TextLayer;
    expect(layer.y).toBe(0);

    useEditor.getState().setLayerPosition('a', 'y', 0);
    expect(layer.y).toBe(0);
    useEditor.getState().setTextValue('a', 'A');
    useEditor.getState().commit();
    expect(layer.y).toBe(0);
    expect(Object.keys(layoutText(layer, 20, 16).cells).length).toBeGreaterThan(0);

    useEditor.getState().setLayerTextFace('a', 'terminal');
    expect(layer.y).toBe(0);
    expect(layoutText(layer, 20, 16).cells).toHaveProperty('0,0');
  });

  it('layerLabel 区分文本与艺术字', () => {
    expect(layerLabel(text({ text: 'A' }))).toBe('文本');
    expect(layerLabel(art({ text: 'A' }))).toBe('艺术字');
  });

  it('组内艺术字移动同样受原点下界约束', () => {
    const child = art({ id: 'inside', x: 0, y: 3, text: 'a' });
    boot([group('g', [child])], 'g');
    useEditor.getState().moveSelectionBy(0, -20);
    expect(child.y).toBe(0);
  });
});

describe('锁定图层不能调整层级', () => {
  it('上移与置顶拒绝锁定图层', () => {
    boot([raster('locked', {}, { locked: true }), raster('other', {})], 'locked');
    const before = layerIds();
    useEditor.getState().moveLayerOrder('locked', 1);
    expect(layerIds()).toEqual(before);
    expect(useEditor.getState().status).toBe('锁定的图层不能调整层级');
    useEditor.getState().bringToFront('locked');
    expect(layerIds()).toEqual(before);
    expect(useEditor.getState().status).toBe('锁定的图层不能调整层级');
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('下移与置底拒绝锁定图层', () => {
    boot([raster('other', {}), raster('locked', {}, { locked: true })], 'locked');
    const before = layerIds();
    useEditor.getState().moveLayerOrder('locked', -1);
    expect(layerIds()).toEqual(before);
    useEditor.getState().sendToBack('locked');
    expect(layerIds()).toEqual(before);
    expect(useEditor.getState().status).toBe('锁定的图层不能调整层级');
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('拖拽锁定图层与拖进锁定组都拒绝', () => {
    boot([raster('locked', {}, { locked: true }), raster('target', {})], 'locked');
    useEditor.getState().reorderLayer('locked', 'target', 'above');
    expect(layerIds()).toEqual(['locked', 'target']);
    expect(useEditor.getState().status).toBe('锁定的图层不能调整层级');

    const group: GroupLayer = {
      id: 'group', name: '组', visible: true, locked: true, type: 'group',
      children: [raster('inside', {})],
    };
    boot([raster('moving', {}), group], 'moving');
    useEditor.getState().reorderLayer('moving', 'group', 'inside');
    expect((layersNow()[1] as GroupLayer).children.map((layer) => layer.id)).toEqual(['inside']);
    expect(useEditor.getState().status).toBe('不能把图层拖进锁定组');
    expect(useEditor.getState().past).toHaveLength(0);
  });
});

describe('预设样式引用', () => {
  const entry = { id: 'style', pinned: false, locked: false, style: { bold: true } };

  it('合并后属性不再匹配条目时丢掉引用', () => {
    boot([
      raster('lower', { '0,0': { ch: 'A', bold: true, presetId: 'style' } }),
      raster('upper', { '0,0': { ch: 'B', fg: 'default', presetId: 'style' } }),
    ], 'upper', [entry]);
    useEditor.setState({ selectedIds: ['lower', 'upper'] });
    useEditor.getState().mergeLayers();
    expect((layersNow()[0] as RasterLayer).cells['0,0']).toEqual({ ch: 'B', bold: true, fg: 'default' });
  });

  it('合并结果与条目一致时保留引用', () => {
    boot([
      raster('lower', { '0,0': { ch: 'A', bold: true, presetId: 'style' } }),
      raster('upper', { '0,0': { ch: 'B' } }),
    ], 'upper', [entry]);
    useEditor.setState({ selectedIds: ['lower', 'upper'] });
    useEditor.getState().mergeLayers();
    expect((layersNow()[0] as RasterLayer).cells['0,0']).toEqual({ ch: 'B', bold: true, presetId: 'style' });
  });

  it('栅格化按同一规则校验引用', () => {
    boot([
      text({ style: { bold: true, presetId: 'style' } }),
      text({ id: 'stale', style: { bold: true, fg: 'default', presetId: 'style' } }),
    ], 'text', [entry]);
    useEditor.getState().rasterizeLayer('text');
    useEditor.getState().rasterizeLayer('stale');
    const exact = layersNow()[0] as RasterLayer;
    const stale = layersNow()[1] as RasterLayer;
    expect(exact.cells['1,1']).toEqual({ ch: 'A', bold: true, presetId: 'style' });
    expect(stale.cells['1,1']).toEqual({ ch: 'A', bold: true, fg: 'default' });
  });
});

describe('隐藏图层', () => {
  it('隐藏栅格不参与合并，动作不写入', () => {
    const hidden = raster('hidden', { '0,0': { ch: 'H' } }, { visible: false });
    const visible = raster('visible', { '1,1': { ch: 'V' } });
    const canvas: CanvasDoc = {
      id: 'c1', name: 'main', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers: [hidden, visible],
    };
    expect(mergeSelectionPlan(canvas, ['hidden', 'visible'])).toEqual({
      ok: false, reason: '隐藏的图层不能合并',
    });

    boot([hidden, visible], 'visible');
    useEditor.setState({ selectedIds: ['hidden', 'visible'] });
    useEditor.getState().mergeLayers();
    expect(layerIds()).toEqual(['hidden', 'visible']);
    expect(useEditor.getState().status).toBe('隐藏的图层不能合并');
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('隐藏组只剩一个子层时保留组与隐藏状态', () => {
    const hidden = group('hidden-group', [raster('a', {}), raster('b', {})], { visible: false });
    boot([hidden], 'hidden-group');

    useEditor.getState().deleteLayer('a');
    expect(layersNow()[0]).toMatchObject({
      id: 'hidden-group', type: 'group', visible: false,
      children: [{ id: 'b' }],
    });
  });

  it('隐藏文本栅格化仍保留内容，结果继续隐藏', () => {
    boot([text({ visible: false })], 'text');
    useEditor.getState().rasterizeLayer('text');
    const layer = layersNow()[0] as RasterLayer;
    expect(layer).toMatchObject({ type: 'raster', visible: false, cells: { '1,1': { ch: 'A' } } });
    expect(useEditor.getState().past).toHaveLength(1);
  });

  it('非栅格上橡皮不写入，也不留空历史', () => {
    boot([text()], 'text');
    const state = useEditor.getState();
    state.begin();
    state.eraseCell(1, 1, 'clear');
    state.commit();
    expect(useEditor.getState().past).toHaveLength(0);
    expect(useEditor.getState().status).toBe('橡皮只作用于栅格图层');
  });
});

// 第二栏是新建预设：改预设不碰已有图层，只在创建时生效
describe('文本新建预设', () => {
  it('新建艺术字吃预设，已有艺术字保持原值', () => {
    boot([art({ id: 'old' })], 'old');
    const s = useEditor.getState();
    s.setTextPreset({ scale: 2, tracking: 3, lineGap: 2, align: 'center', wrap: true, fill: { kind: 'rgb', r: 255, g: 0, b: 0 } });
    expect((layersNow()[0] as TextLayer).align).toBe('left');
    expect((layersNow()[0] as TextLayer).art).toMatchObject({ scale: 1, tracking: 1, lineGap: 0 });

    s.setTextFace('block');
    s.addLayerFromRect('text', { x: 2, y: 2, w: 10, h: 3 });
    const made = layersNow().find((layer) => layer.id !== 'old') as TextLayer;
    expect(made.align).toBe('center');
    expect(made.w).toBe(10);
    expect(made.wrap).toBe(true);
    expect(made.art).toMatchObject({ scale: 2, tracking: 3, lineGap: 2 });
    expect(made.art?.fill).toMatchObject({ kind: 'rgb', r: 255, g: 0, b: 0 });
  });

  it('终端字按预设落对齐与折行', () => {
    boot([]);
    const s = useEditor.getState();
    s.setTextPreset({ align: 'right', wrap: false });
    s.setTextFace('terminal');
    s.addLayerFromRect('text', { x: 1, y: 1, w: 5, h: 2 });
    const made = layersNow()[0] as TextLayer;
    expect(made.align).toBe('right');
    expect(made.wrap).toBe(false);
  });
});

// 线图层：新建时归一化点集、取画笔快照，之后按包围盒缩放
describe('线图层', () => {
  it('新建直线取画笔快照并落层', () => {
    boot([]);
    useEditor.setState({ brush: { ch: '─', fg: { kind: 'rgb', r: 1, g: 2, b: 3 } } });
    expect(useEditor.getState().addLineLayer('straight', [{ x: 2, y: 2 }, { x: 6, y: 2 }])).toBe(true);
    const made = layersNow()[0] as LineLayer;
    expect(made).toMatchObject({
      type: 'line', kind: 'straight', name: '直线 1', x: 2, y: 2, w: 5, h: 1,
    });
    expect(made.points).toEqual([{ x: 0, y: 0 }, { x: 4, y: 0 }]);
    expect(made.style).toEqual({ ch: '─', fg: { kind: 'rgb', r: 1, g: 2, b: 3 } });
    expect(useEditor.getState().tool).toBe('select');
    expect(useEditor.getState().past).toHaveLength(1);
  });

  it('折线按极值取包围盒，点转为相对坐标', () => {
    boot([]);
    useEditor.getState().addLineLayer('polyline', [
      { x: 2, y: 3 }, { x: 5, y: 3 }, { x: 5, y: 6 },
    ]);
    const made = layersNow()[0] as LineLayer;
    expect(made).toMatchObject({ name: '折线 1', x: 2, y: 3, w: 4, h: 4 });
    expect(made.points).toEqual([{ x: 0, y: 0 }, { x: 3, y: 0 }, { x: 3, y: 3 }]);
  });

  it('贝塞尔控制点也进包围盒', () => {
    boot([]);
    useEditor.getState().addLineLayer('bezier', [
      { x: 2, y: 3 }, { x: 6, y: 1 }, { x: 2, y: 5 },
    ]);
    const made = layersNow()[0] as LineLayer;
    expect(made).toMatchObject({ name: '曲线 1', kind: 'bezier', x: 2, y: 1, w: 5, h: 5 });
    expect(made.points).toEqual([{ x: 0, y: 2 }, { x: 4, y: 0 }, { x: 0, y: 4 }]);
  });

  it('点数不足或退化成单格时拒绝落层', () => {
    boot([]);
    const s = useEditor.getState();
    s.addLineLayer('straight', [{ x: 1, y: 1 }]);
    expect(useEditor.getState().status).toBe('线至少 2 格');
    s.addLineLayer('bezier', [{ x: 1, y: 1 }, { x: 3, y: 3 }]);
    expect(useEditor.getState().status).toBe('曲线需要起点、控制点与终点');
    expect(s.addLineLayer('straight', [{ x: 1, y: 1 }, { x: 1, y: 1 }])).toBe(false);
    expect(useEditor.getState().status).toBe('线至少 2 格');
    expect(layersNow()).toHaveLength(0);
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('锁定组内拒绝新建线', () => {
    boot([group('g', [], { locked: true })], 'g');
    useEditor.setState({ groupPath: ['g'] });
    useEditor.getState().addLineLayer('straight', [{ x: 0, y: 0 }, { x: 3, y: 0 }]);
    expect(layersNow()).toHaveLength(1);
    expect(useEditor.getState().status).toBe('当前组已锁定');
    expect(useEditor.getState().past).toHaveLength(0);
  });

  it('包围盒缩放把点按比例映射，包围盒保持紧致', () => {
    boot([line({ id: 'l', points: [{ x: 0, y: 0 }, { x: 2, y: 0 }, { x: 4, y: 0 }] })], 'l');
    useEditor.getState().setLayerSize('l', 'w', 9);
    const scaled = layersNow()[0] as LineLayer;
    expect(scaled.points).toEqual([{ x: 0, y: 0 }, { x: 4, y: 0 }, { x: 8, y: 0 }]);
    expect(scaled.w).toBe(9);
    useEditor.getState().setLayerSize('l', 'w', 3);
    expect((layersNow()[0] as LineLayer).points).toEqual([{ x: 0, y: 0 }, { x: 1, y: 0 }, { x: 2, y: 0 }]);
    expect((layersNow()[0] as LineLayer).w).toBe(3);
  });

  it('单行线不沿高拉伸', () => {
    boot([line({ id: 'l' })], 'l');
    useEditor.getState().setLayerSize('l', 'h', 5);
    const layer = layersNow()[0] as LineLayer;
    expect(layer.h).toBe(1);
    expect(layer.points).toEqual([{ x: 0, y: 0 }, { x: 4, y: 0 }]);
  });

  it('线的非单格轴保底 2 格，不会压成单行或单列', () => {
    const vertical = line({
      id: 'v', x: 3, y: 1, w: 1, h: 3, points: [{ x: 0, y: 0 }, { x: 0, y: 2 }],
    });
    const horizontal = line({
      id: 'h', x: 2, y: 4, w: 5, h: 1, points: [{ x: 0, y: 0 }, { x: 4, y: 0 }],
    });
    boot([vertical, horizontal], 'v');

    expect(layerMinSize(vertical, 'w')).toBe(1);
    expect(layerMinSize(vertical, 'h')).toBe(2);
    expect(layerMinSize(horizontal, 'w')).toBe(2);
    expect(layerMinSize(horizontal, 'h')).toBe(1);

    useEditor.getState().setLayerSize('v', 'h', 1);
    const shrunk = layersNow()[0] as LineLayer;
    expect(shrunk.h).toBe(2);
    expect(shrunk.points).toEqual([{ x: 0, y: 0 }, { x: 0, y: 1 }]);

    useEditor.getState().setLayerSize('h', 'w', 1);
    const widened = layersNow()[1] as LineLayer;
    expect(widened.w).toBe(2);
    expect(widened.points).toEqual([{ x: 0, y: 0 }, { x: 1, y: 0 }]);
  });

  it('拖拽矩形缩放后宽高取点的紧致包围盒', () => {
    boot([line({ id: 'l' })], 'l');
    const base = structuredClone(layersNow()[0]);
    useEditor.getState().applyLayerRect(base, { x: 2, y: 2, w: 9, h: 1 });
    const layer = layersNow()[0] as LineLayer;
    expect(layer.points).toEqual([{ x: 0, y: 0 }, { x: 8, y: 0 }]);
    expect(layer).toMatchObject({ x: 2, y: 2, w: 9, h: 1 });
  });

  it('样式补丁写回线图层样式', () => {
    boot([line({ id: 'l', style: { ch: '█' } })], 'l');
    useEditor.getState().patchStyle('l', 'style', { ch: '─', fg: { kind: 'palette', index: 2 } });
    expect((layersNow()[0] as LineLayer).style).toEqual({
      ch: '─', fg: { kind: 'palette', index: 2 },
    });
  });

  it('layerLabel 统一叫「线」', () => {
    expect(layerLabel(line())).toBe('线');
    expect(layerLabel(line({ kind: 'polyline' }))).toBe('线');
    expect(layerLabel(line({ kind: 'bezier' }))).toBe('线');
  });
});

describe('组合与锁定', () => {
  it('锁定图层可以参与组合，组本身不继承锁', () => {
    boot([raster('a', {}), raster('b', {}, { locked: true })], 'b');
    useEditor.setState({ selectedIds: ['a', 'b'] });
    useEditor.getState().groupSelection();

    const group = layersNow()[0] as GroupLayer;
    expect(group.type).toBe('group');
    expect(group.locked).toBe(false);
    expect((group.children[1] as RasterLayer).locked).toBe(true);
    expect(useEditor.getState().status).toBe('已组合 2 个图层');
  });

  it('锁定组内的成员不能组合', () => {
    boot([group('g', [raster('a', {}), raster('b', {})], { locked: true })]);
    useEditor.setState({ selectedIds: ['a', 'b'] });
    useEditor.getState().groupSelection();

    expect(useEditor.getState().status).toBe('锁定组内的图层不能组合');
    expect((layersNow()[0] as GroupLayer).children).toHaveLength(2);
  });
});
