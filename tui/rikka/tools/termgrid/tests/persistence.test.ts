import { describe, expect, it } from 'vitest';
import type { Layer, LineLayer, RasterLayer } from '../src/types';
import { decodeStoredProject, sanitizeProject } from '../src/editor/store/persistence';

const FAMILY = '👨‍👩‍👧‍👦';

const project = sanitizeProject({
  name: '导入',
  canvases: [{
    cols: 20,
    rows: 10,
    layers: [{
      id: 'raster', name: '栅格', type: 'raster',
      cells: {
        '1,1': { ch: FAMILY, bold: true },
        'a': { ch: 'X' },
        '1,2,3': { ch: 'X' },
        '-1,2': { ch: 'X' },
        '01,2': { ch: 'X' },
        '3,3': { presetId: 'style' },
        '4,4': { ch: '' },
        '5,5': { ch: 123, bold: true },
        '6,6': { ch: 'AB' },
        '7,7': null,
      },
    }],
  }],
  components: [{
    id: 'def', name: '组件',
    group: {
      id: 'grp', name: '组', type: 'group',
      children: [
        { type: 'raster', cells: { '0,0': { ch: '❤️' }, '1,0': { presetId: 'style' }, 'x': { ch: 'X' } } },
        { id: 'box', type: 'shape', x: 0, y: 0, w: 2, h: 1 },
      ],
    },
  }, {
    id: 'old', name: '旧组件', cols: 2, rows: 1, cells: { '0,0': { ch: 'X' } },
  }, {
    id: 'empty', name: '空组',
    group: { id: 'empty-group', type: 'group', children: [] },
  }],
})!;

// 导入 / 本地存档逐格校正：坏 key、空条目、非法字符都在这一层清掉
describe('sanitizeProject cells', () => {
  it('栅格 cells 只保留合法 key 与非空样式', () => {
    const raster = project.canvases[0].layers.find((layer) => layer.id === 'raster') as RasterLayer;
    expect(raster.cells).toEqual({
      '1,1': { ch: FAMILY, bold: true },
      '4,4': { ch: ' ' },
      '5,5': { bold: true },
      '6,6': { ch: 'B' },
    });
  });

  it('组件组内的 cells 走同一套校正，旧 cells 定义与空组丢弃', () => {
    expect(project.components).toHaveLength(1);
    const def = project.components[0];
    expect(def.group.children).toHaveLength(2);
    expect((def.group.children[0] as RasterLayer).cells).toEqual({ '0,0': { ch: '❤️' } });
  });
});

// 缺尺寸的图形 / 组件实例丢掉，不再补成 0×0 图层
describe('sanitizeLayer skeleton', () => {
  const skeleton = sanitizeProject({
    name: '图层',
    canvases: [{
      cols: 20,
      rows: 10,
      layers: [
        { id: 'shape-ok', type: 'shape', x: 1, y: 1, w: 2, h: 2 },
        { id: 'shape-bad', type: 'shape', x: 1, y: 1 },
        { id: 'component-ok', type: 'component', x: 0, y: 0, w: 2, h: 2, defId: 'def' },
        { id: 'component-bad', type: 'component', x: 0, y: 0, defId: 'def' },
      ],
    }],
  })!;

  it('只保留有尺寸的图形，旧组件实例直接丢弃', () => {
    expect(skeleton.canvases[0].layers.map((layer) => layer.id)).toEqual(['shape-ok']);
  });

  it('图形缺 kind 回矩形，变体按种类吸附', () => {
    const clamped = sanitizeProject({
      name: '种类',
      canvases: [{
        cols: 20,
        rows: 10,
        layers: [
          { id: 'legacy', type: 'shape', x: 0, y: 0, w: 2, h: 2 },
          { id: 'triple', type: 'shape', kind: 'triangle', variant: 'double', x: 0, y: 0, w: 2, h: 2 },
          { id: 'weird', type: 'shape', kind: 'circle', variant: 'reverse', x: 0, y: 0, w: 2, h: 2 },
        ],
      }],
    })!;
    const layers = clamped.canvases[0].layers as Array<{ id: string; kind: string; variant: string }>;
    expect(layers.find((layer) => layer.id === 'legacy')?.kind).toBe('rect');
    expect(layers.find((layer) => layer.id === 'legacy')?.variant).toBe('single');
    expect(layers.find((layer) => layer.id === 'triple')?.variant).toBe('single');
    expect(layers.find((layer) => layer.id === 'weird')?.kind).toBe('rect');
  });
});

it('导入 ID 在画布、组件与图层树内分别保持唯一', () => {
  const project = sanitizeProject({
    name: '重复 ID',
    canvases: [{
      id: 'same', cols: 20, rows: 10,
      layers: [
        { id: 'same', type: 'raster', cells: { '0,0': { ch: 'A' } } },
        {
          id: 'group', type: 'group', children: [
            { id: 'same', type: 'raster', cells: { '1,0': { ch: 'B' } } },
          ],
        },
      ],
    }, {
      id: 'same', cols: 20, rows: 10, layers: [],
    }],
    components: [{
      id: 'same', name: '组件 A',
      group: { id: 'same', type: 'group', children: [{ id: 'same', type: 'raster', cells: {} }] },
    }, {
      id: 'same', name: '组件 B',
      group: { id: 'same', type: 'group', children: [{ id: 'same', type: 'raster', cells: {} }] },
    }],
  })!;

  expect(new Set(project.canvases.map((canvas) => canvas.id)).size).toBe(2);
  expect(new Set(project.components.map((component) => component.id)).size).toBe(2);
  const layerIds: string[] = [];
  const visit = (layers: Layer[]) => {
    for (const layer of layers) {
      layerIds.push(layer.id);
      if (layer.type === 'group') visit(layer.children);
    }
  };
  visit(project.canvases[0].layers);
  expect(new Set(layerIds).size).toBe(layerIds.length);
});

// 画布缺行数时跟默认画布一致
it('rows 缺省为 30', () => {
  const canvas = sanitizeProject({ name: '画布', canvases: [{ cols: 20 }] })!;
  expect(canvas.canvases[0].rows).toBe(30);
});

// 线图层读回：点数按种类收口，包围盒以点重算，陈旧宽高不采信
describe('sanitizeLayer line', () => {
  const project = sanitizeProject({
    name: '线',
    canvases: [{
      cols: 20,
      rows: 10,
      layers: [
        { id: 'ok', type: 'line', kind: 'polyline', x: 2, y: 3, points: [{ x: 0, y: 0 }, { x: 3, y: 0 }, { x: 3, y: 3 }], style: { ch: '─', bold: true } },
        { id: 'kind', type: 'line', kind: 'weird', x: 1, y: 1, points: [{ x: 0, y: 0 }, { x: 2, y: 2 }] },
        { id: 'short', type: 'line', kind: 'bezier', x: 1, y: 1, points: [{ x: 0, y: 0 }, { x: 2, y: 0 }] },
        { id: 'same', type: 'line', kind: 'straight', x: 1, y: 1, points: [{ x: 0, y: 0 }, { x: 0, y: 0 }] },
        { id: 'bad', type: 'line', x: 1, y: 1, points: 'nope' },
        { id: 'loose', type: 'line', kind: 'straight', x: 1, y: 1, w: 9, h: 9, points: [{ x: 0, y: 0 }, { x: 2, y: 2 }] },
      ],
    }],
  })!;

  it('合法线保留点与样式，包围盒按点重算', () => {
    const layer = project.canvases[0].layers.find((item) => item.id === 'ok') as LineLayer;
    expect(layer).toMatchObject({ type: 'line', kind: 'polyline', x: 2, y: 3, w: 4, h: 4 });
    expect(layer.points).toEqual([{ x: 0, y: 0 }, { x: 3, y: 0 }, { x: 3, y: 3 }]);
    expect(layer.style).toEqual({ ch: '─', bold: true });
  });

  it('缺种类回直线，点数不足 / 坏点集整层丢弃，单格线保留', () => {
    expect(project.canvases[0].layers.map((item) => item.id)).toEqual(['ok', 'kind', 'same', 'loose']);
    const kind = project.canvases[0].layers.find((item) => item.id === 'kind') as LineLayer;
    expect(kind).toMatchObject({ kind: 'straight', x: 1, y: 1, w: 3, h: 3 });
    expect(kind.points).toEqual([{ x: 0, y: 0 }, { x: 2, y: 2 }]);
    const same = project.canvases[0].layers.find((item) => item.id === 'same') as LineLayer;
    expect(same).toMatchObject({ kind: 'straight', x: 1, y: 1, w: 1, h: 1 });
    expect(same.points).toEqual([{ x: 0, y: 0 }, { x: 0, y: 0 }]);
  });

  it('导入的宽高不覆盖按点算出的包围盒', () => {
    const loose = project.canvases[0].layers.find((item) => item.id === 'loose') as LineLayer;
    expect(loose).toMatchObject({ w: 3, h: 3, points: [{ x: 0, y: 0 }, { x: 2, y: 2 }] });
  });
});

it('文本艺术字逐字段校正，缺失即终端字', () => {
  const project = sanitizeProject({
    name: '艺术字',
    canvases: [{
      cols: 20,
      rows: 10,
      layers: [
        { id: 'art', type: 'text', text: 'A', w: 8, wrap: true, art: { face: 'nope', scale: 3, tracking: 9, lineGap: -1, fill: { kind: 'rgb', r: 255, g: 0, b: 0 } } },
        { id: 'plain', type: 'text', text: 'A' },
      ],
    }],
  })!;
  const layers = project.canvases[0].layers;
  const art = layers.find((layer) => layer.id === 'art');
  expect(art && 'art' in art ? art.art : undefined).toMatchObject({
    face: 'block',
    scale: 1,
    tracking: 3,
    lineGap: 0,
    fill: { kind: 'rgb', r: 255, g: 0, b: 0 },
  });
  expect(art).toMatchObject({ w: 8, wrap: true });
  const plain = layers.find((layer) => layer.id === 'plain');
  expect(plain && 'art' in plain ? plain.art : undefined).toBeUndefined();
});

it('预设库逐条验形、去重并截到 16 条', () => {
  const project = sanitizeProject({
    name: '预设',
    canvases: [{ cols: 20, rows: 10, layers: [] }],
    presets: {
      colors: Array.from({ length: 20 }, (_, index) => ({
        id: `c${index}`,
        ref: { kind: 'rgb', r: index, g: 0, b: 0 },
        pinned: index % 2 === 0,
        locked: false,
      })).concat([
        { id: 'dup', ref: { kind: 'rgb', r: 3, g: 0, b: 0 }, pinned: true, locked: true },
        { id: 'bad', ref: { kind: 'rgb', r: 300, g: 0, b: 0 }, pinned: false, locked: false },
      ]),
      styles: [
        { id: 's1', style: { bold: true }, pinned: false, locked: false, name: '  名字  ' },
        { id: 's2', style: { bold: true }, pinned: false, locked: false },
        { id: 's3', style: { italic: true, presetId: 'nested', fg: { kind: 'palette', index: 1, presetId: 'c1' } }, pinned: false, locked: false },
        { id: 'bad', style: 'nope' },
      ],
    },
  })!;
  expect(project.presets.colors).toHaveLength(16);
  expect(project.presets.colors.some((item) => item.id === 'dup')).toBe(false);
  expect(project.presets.styles.map((item) => item.id)).toEqual(['s1', 's3']);
  expect(project.presets.styles[0].name).toBe('名字');
  expect(project.presets.styles[1].style).toEqual({
    italic: true, fg: { kind: 'palette', index: 1 },
  });
});

describe('本地存档解码', () => {
  it('合法存档走项目校正，不标记损坏', () => {
    const raw = JSON.stringify({
      name: '存档',
      canvases: [{ cols: 20, rows: 10, layers: [{ type: 'raster', cells: { '1,1': { ch: 'X' } } }] }],
    });
    const stored = decodeStoredProject(raw);
    expect(stored.corrupt).toBeNull();
    expect(stored.project.name).toBe('存档');
    expect(stored.project.canvases[0].layers).toHaveLength(1);
  });

  it('坏 JSON 与校正后为空的存档都保留原始内容', () => {
    const broken = '{"name":"存档"';
    expect(decodeStoredProject(broken)).toMatchObject({ corrupt: broken });

    const empty = JSON.stringify({ name: '空存档', canvases: [] });
    expect(decodeStoredProject(empty)).toMatchObject({ corrupt: empty });
  });
});
