import { describe, expect, it, vi } from 'vitest';
import type {
  CanvasDoc, ComponentDef, GroupLayer, Layer, ProjectDoc, RasterLayer, ShapeLayer,
} from '../src/types';
import { layerBounds } from '../src/core/composite';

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

const raster = (id: string, cells: RasterLayer['cells'], patch: Partial<RasterLayer> = {}): RasterLayer => ({
  id, name: id, visible: true, locked: false, type: 'raster', cells, ...patch,
});
const shape = (id: string, patch: Partial<ShapeLayer> = {}): ShapeLayer => ({
  id, name: id, visible: true, locked: false, type: 'shape', kind: 'rect',
  x: 3, y: 2, w: 2, h: 2, variant: 'single', frame: null, fill: null, ...patch,
});
const group = (id: string, children: Layer[], patch: Partial<GroupLayer> = {}): GroupLayer => ({
  id, name: id, visible: true, locked: false, type: 'group', children, ...patch,
});

const boot = (
  layers: Layer[],
  options: { selectedIds?: string[]; components?: ComponentDef[]; groupPath?: string[] } = {},
) => {
  const selectedIds = options.selectedIds ?? [];
  const canvas: CanvasDoc = { id: 'c1', name: 'main', cols: 20, rows: 10, fontSize: 16, theme: 'xterm', layers };
  const project: ProjectDoc = {
    id: 'p', name: 'p', createdAt: 0, updatedAt: 0, canvases: [canvas],
    components: options.components ?? [], presets: { colors: [], styles: [] }, activeCanvasId: 'c1',
  };
  useEditor.setState({
    project,
    selectedIds,
    activeLayerId: selectedIds[selectedIds.length - 1] ?? null,
    groupPath: options.groupPath ?? [],
    region: null,
    status: '',
    past: [],
    future: [],
    pending: null,
    editingTextId: null,
    hoverLayerId: null,
  });
  return useEditor.getState();
};

const pack = (name = '组件') => useEditor.getState().createComponentFromSelection(name);
const layersNow = () => useEditor.getState().project.canvases[0].layers;

describe('createComponentFromSelection', () => {
  it('散层存为组件，源图层与选择保持原样', () => {
    boot([raster('a', { '2,2': { ch: 'A' } }), shape('s')], { selectedIds: ['a', 's'] });
    pack('卡片');

    const state = useEditor.getState();
    const def = state.project.components[0];
    expect(def.name).toBe('卡片');
    expect(def.group.type).toBe('group');
    expect(def.group.name).toBe('卡片');
    expect(def.group.children.map((layer) => layer.type)).toEqual(['raster', 'shape']);
    expect(state.selectedIds).toEqual(['a', 's']);
    expect(layersNow().map((layer) => layer.id)).toEqual(['a', 's']);
    expect((layersNow()[0] as RasterLayer).cells).toEqual({ '2,2': { ch: 'A' } });
    expect(state.past).toHaveLength(1);
    expect(state.status).toContain('已存为组件');
  });

  it('选中组整体存为组件，结构与名字独立', () => {
    const source = group('g', [raster('a', { '1,1': { ch: 'A' } }), shape('s')]);
    boot([source], { selectedIds: ['g'] });
    pack('卡片');

    const def = useEditor.getState().project.components[0];
    const saved = layersNow()[0] as GroupLayer;
    expect(def.group.children).toHaveLength(2);
    expect(saved.name).toBe('g');
    expect(def.group.id).not.toBe(saved.id);
    expect(def.group.children[0].id).not.toBe(saved.children[0].id);
    expect(def.group.name).toBe('卡片');
  });

  it('单层也包成组，成员数为 1', () => {
    boot([raster('a', { '2,2': { ch: 'A' } })], { selectedIds: ['a'] });
    pack();

    const def = useEditor.getState().project.components[0];
    expect(def.group.children).toHaveLength(1);
    expect(def.group.children[0].type).toBe('raster');
  });

  it('隐藏与锁定对象可以保存，源对象与标志都不动', () => {
    boot([
      raster('h', { '2,2': { ch: 'H' } }, { visible: false }),
      shape('l', { locked: true }),
    ], { selectedIds: ['h', 'l'] });
    pack();

    const def = useEditor.getState().project.components[0];
    expect(def.group.visible).toBe(true);
    expect(def.group.locked).toBe(false);
    expect((def.group.children[0] as RasterLayer).visible).toBe(false);
    expect((def.group.children[1] as ShapeLayer).locked).toBe(true);
    expect(layersNow()[0].visible).toBe(false);
    expect(layersNow()[1].locked).toBe(true);
  });

  it('空选择拒绝，不写历史', () => {
    boot([raster('a', { '2,2': { ch: 'A' } })]);
    pack();

    const state = useEditor.getState();
    expect(state.project.components).toHaveLength(0);
    expect(state.past).toHaveLength(0);
    expect(state.status).toContain('先选中');
  });

  it('组件是深拷贝，改源图层不会改库里的快照', () => {
    boot([raster('a', { '2,2': { ch: 'A' } })], { selectedIds: ['a'] });
    pack();

    (layersNow()[0] as RasterLayer).cells['2,2'] = { ch: 'B' };
    expect((useEditor.getState().project.components[0].group.children[0] as RasterLayer).cells['2,2']).toEqual({ ch: 'A' });
  });
});

describe('insertComponent', () => {
  const def = (): ComponentDef => ({
    id: 'def', name: '卡片', group: group('root', [shape('box', { x: 3, y: 2, w: 2, h: 2 })], { name: '卡片' }),
  });

  it('落成普通组，居中、换新 id，库里的定义不动', () => {
    boot([], { components: [def()] });
    useEditor.getState().insertComponent('def');

    const state = useEditor.getState();
    const inserted = layersNow()[0];
    expect(inserted.type).toBe('group');
    if (inserted.type !== 'group') throw new Error('expected group');
    expect(inserted.name).toBe('卡片');
    expect(inserted.id).not.toBe('root');
    expect(inserted.children[0].id).not.toBe('box');
    expect(layerBounds(inserted, 16)).toEqual({ x: 9, y: 4, w: 2, h: 2 });
    expect((state.project.components[0].group.children[0] as ShapeLayer).x).toBe(3);
    expect(state.selectedIds).toEqual([inserted.id]);
    expect(state.past).toHaveLength(1);
  });

  it('插入后的组独立可改，删组件不影响画布', () => {
    boot([], { components: [def()] });
    useEditor.getState().insertComponent('def');
    const inserted = layersNow()[0] as GroupLayer;
    (inserted.children[0] as ShapeLayer).x = 0;

    useEditor.getState().deleteComponent('def');
    const state = useEditor.getState();
    expect(state.project.components).toHaveLength(0);
    expect(layersNow()).toHaveLength(1);
    expect((((layersNow()[0] as GroupLayer).children[0]) as ShapeLayer).x).toBe(0);
  });

  it('在当前组内插入，落到该组的孩子上', () => {
    const outer = group('outer', [shape('s')]);
    boot([outer], { groupPath: ['outer'], components: [def()] });
    useEditor.getState().insertComponent('def');

    const inserted = (layersNow()[0] as GroupLayer).children;
    expect(inserted).toHaveLength(2);
    expect(inserted[1].type).toBe('group');
    expect(useEditor.getState().groupPath).toEqual(['outer']);
  });
});

describe('deleteComponent', () => {
  it('没有实例概念，直接删除库条目', () => {
    boot([], { components: [{
      id: 'def', name: '卡片', group: group('root', [shape('box')]),
    }] });
    useEditor.getState().deleteComponent('def');
    expect(useEditor.getState().project.components).toHaveLength(0);
  });

  it('存入、插入与删除都可撤销', () => {
    boot([shape('s')], { selectedIds: ['s'] });
    pack();
    const defId = useEditor.getState().project.components[0].id;

    useEditor.getState().undo();
    expect(useEditor.getState().project.components).toHaveLength(0);
    useEditor.getState().redo();
    expect(useEditor.getState().project.components).toHaveLength(1);

    useEditor.getState().insertComponent(defId);
    expect(layersNow()).toHaveLength(2);
    useEditor.getState().undo();
    expect(layersNow()).toHaveLength(1);

    useEditor.getState().deleteComponent(defId);
    expect(useEditor.getState().project.components).toHaveLength(0);
    useEditor.getState().undo();
    expect(useEditor.getState().project.components).toHaveLength(1);
  });
});
