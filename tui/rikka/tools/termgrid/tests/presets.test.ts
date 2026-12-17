import { describe, expect, it, vi } from 'vitest';
import type {
  CellStyle,
  ColorRef,
  Layer,
  PresetColor,
  PresetStyle,
  ProjectDoc,
  RasterLayer,
} from '../src/types';
import {
  TEXT_PRESET_DEFAULT,
  applyStyle,
  colorRefKey,
  withColorRefId,
} from '../src/types';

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
const { activeColorId } = await import('../src/editor/store/presetColors');
const { activeStyleId } = await import('../src/editor/store/presetStyles');

const palette = (index: number): ColorRef => ({ kind: 'palette', index });
const rgb = (r: number): ColorRef => ({ kind: 'rgb', r, g: 0, b: 0 });

const colorEntry = (id: string, ref: ColorRef): PresetColor => ({
  id, ref, pinned: false, locked: false,
});

const styleEntry = (id: string, style: PresetStyle['style']): PresetStyle => ({
  id, style, pinned: false, locked: false,
});

const raster = (cells: RasterLayer['cells']): RasterLayer => ({
  id: 'raster', name: '栅格', visible: true, locked: false, type: 'raster', cells,
});

const colored = (ref: ColorRef, id = 'c1'): ColorRef => withColorRefId(ref, id);

const boot = (options: {
  colors?: PresetColor[];
  styles?: PresetStyle[];
  layers?: Layer[];
  components?: ProjectDoc['components'];
  defaultFg?: ColorRef;
}) => {
  const canvas = {
    id: 'c1',
    name: 'main',
    cols: 20,
    rows: 10,
    fontSize: 16,
    theme: 'xterm',
    layers: options.layers ?? [],
    ...(options.defaultFg ? { defaultFg: options.defaultFg } : {}),
  };
  const project: ProjectDoc = {
    id: 'p',
    name: 'p',
    createdAt: 0,
    updatedAt: 0,
    canvases: [canvas],
    components: options.components ?? [],
    presets: { colors: options.colors ?? [], styles: options.styles ?? [] },
    activeCanvasId: 'c1',
  };
  useEditor.setState({
    project,
    activeLayerId: canvas.layers[0]?.id ?? null,
    selectedIds: [],
    groupPath: [],
    region: null,
    editingTextId: null,
    hoverLayerId: null,
    past: [],
    future: [],
    pending: null,
    status: '',
    brush: {},
    fillBrush: {},
    frameBrush: {},
    fillPen: { nib: { kind: 'square', size: 1 } },
    shadePen: { glyph: '░' },
    textPreset: TEXT_PRESET_DEFAULT,
  });
  clipboard.layers = [];
  clipboard.region = null;
};

const layerCell = (project: ProjectDoc, id: string, key: string): CellStyle => {
  const layer = project.canvases[0].layers.find((item) => item.id === id) as RasterLayer;
  return layer.cells[key];
};

describe('预设引用', () => {
  it('改颜色预设会同步项目、偏好与剪贴板里的所有引用', () => {
    const ref = colored(palette(3));
    boot({
      colors: [colorEntry('c1', palette(3))],
      layers: [
        raster({ '0,0': { ch: 'A', fg: ref } }),
        {
          id: 'text', name: '文本', visible: true, locked: false, type: 'text',
          x: 0, y: 0, w: 3, text: 'A', align: 'left', wrap: false,
          style: { bold: true, fg: ref },
        },
        {
          id: 'shape', name: '图形', visible: true, locked: false, type: 'shape',
          kind: 'rect', x: 2, y: 2, w: 2, h: 2, variant: 'single',
          frame: { fg: ref },
          fill: { fg: ref, ch: '#' },
        },
        {
          id: 'line', name: '线', visible: true, locked: false, type: 'line',
          kind: 'straight', x: 2, y: 2, w: 3, h: 1,
          points: [{ x: 0, y: 0 }], style: { ch: '─', fg: ref },
        },
      ],
      components: [{
        id: 'def', name: '组件',
        group: {
          id: 'cg', name: '组', visible: true, locked: false, type: 'group',
          children: [{ id: 'cr', name: '栅格', visible: true, locked: false, type: 'raster', cells: { '0,0': { fg: ref } } }],
        },
      }],
      defaultFg: ref,
    });
    useEditor.setState({
      brush: { fg: ref },
      fillBrush: { fg: ref },
      frameBrush: { fg: ref },
      fillPen: { color: ref, nib: { kind: 'square', size: 1 } },
      shadePen: { glyph: '░', color: ref },
      textPreset: { ...TEXT_PRESET_DEFAULT, fill: ref },
    });
    clipboard.region = { w: 1, h: 1, cells: { '0,0': { fg: ref } } };

    const current = colored(palette(3));
    const next = rgb(9);
    useEditor.getState().commitColorSlot(current, next);

    const state = useEditor.getState();
    expect(state.project.presets.colors[0].ref).toEqual(next);
    expect(colorRefKey(layerCell(state.project, 'raster', '0,0').fg as ColorRef)).toBe(colorRefKey(next));
    expect(layerCell(state.project, 'raster', '0,0').fg).toMatchObject({ presetId: 'c1' });
    expect((state.project.canvases[0].layers[1] as { style: CellStyle }).style.fg).toMatchObject({ presetId: 'c1' });
    expect((state.project.canvases[0].layers[2] as { frame: CellStyle }).frame?.fg).toMatchObject({ presetId: 'c1' });
    expect((state.project.canvases[0].layers[2] as { fill: CellStyle }).fill?.fg).toMatchObject({ presetId: 'c1' });
    expect((state.project.canvases[0].layers[3] as { style: CellStyle }).style.fg).toMatchObject({ presetId: 'c1' });
    expect(((state.project.components[0].group.children[0] as RasterLayer).cells['0,0'].fg)).toMatchObject({ presetId: 'c1' });
    expect(state.project.canvases[0].defaultFg).toMatchObject({ presetId: 'c1' });
    expect(state.brush.fg).toMatchObject({ presetId: 'c1' });
    expect(state.fillBrush.fg).toMatchObject({ presetId: 'c1' });
    expect(state.frameBrush.fg).toMatchObject({ presetId: 'c1' });
    expect(state.fillPen.color).toMatchObject({ presetId: 'c1' });
    expect(state.shadePen.color).toMatchObject({ presetId: 'c1' });
    expect(state.textPreset.fill).toMatchObject({ presetId: 'c1' });
    expect(clipboard.region?.cells['0,0'].fg).toMatchObject({ presetId: 'c1' });

    useEditor.getState().commit();
    useEditor.getState().undo();
    const restored = useEditor.getState();
    expect(restored.project.presets.colors[0].ref).toEqual(palette(3));
    expect(layerCell(restored.project, 'raster', '0,0').fg)
      .toMatchObject({ kind: 'palette', index: 3, presetId: 'c1' });
    expect(restored.brush.fg).toMatchObject({ kind: 'palette', index: 3, presetId: 'c1' });
    expect(clipboard.region?.cells['0,0'].fg)
      .toMatchObject({ kind: 'palette', index: 3, presetId: 'c1' });
  });

  it('锁定的预设不随槽值继续编辑', () => {
    boot({
      colors: [{ ...colorEntry('c1', palette(3)), locked: true }],
      styles: [{ ...styleEntry('s1', { bold: true }), locked: true }],
    });
    expect(useEditor.getState().commitColorSlot(colored(palette(3)), rgb(9))).toEqual(rgb(9));
    expect(useEditor.getState().commitStyleSlot(
      { bold: true, presetId: 's1' },
      { bold: false },
    )).toEqual({ bold: false });
    expect(useEditor.getState().project.presets.colors[0].ref).toEqual(palette(3));
    expect(useEditor.getState().project.presets.styles[0].style).toEqual({ bold: true });
  });

  it('改样式预设会整份同步，并保留字符槽', () => {
    boot({
      styles: [styleEntry('s1', { bold: true, fg: 'default' })],
      layers: [
        raster({ '0,0': { ch: 'A', bold: true, fg: 'default', presetId: 's1' } }),
        {
          id: 'text', name: '文本', visible: true, locked: false, type: 'text',
          x: 0, y: 0, w: 3, text: 'A', align: 'left', wrap: false,
          style: { bold: true, fg: 'default', presetId: 's1' },
        },
        {
          id: 'line', name: '线', visible: true, locked: false, type: 'line',
          kind: 'straight', x: 2, y: 2, w: 3, h: 1,
          points: [{ x: 0, y: 0 }], style: { ch: '─', bold: true, fg: 'default', presetId: 's1' },
        },
      ],
    });
    useEditor.setState({ brush: { bold: true, fg: 'default', presetId: 's1' } });
    clipboard.region = { w: 1, h: 1, cells: { '0,0': { ch: 'X', bold: true, presetId: 's1' } } };

    const current = { bold: true, fg: 'default' as const, presetId: 's1' };
    const next = { bold: true, fg: 'default' as const, italic: true };
    const resolved = useEditor.getState().commitStyleSlot(current, next);

    expect(resolved).toEqual({ bold: true, fg: 'default', italic: true, presetId: 's1' });
    const project = useEditor.getState().project;
    expect(project.presets.styles[0].style).toEqual({ bold: true, fg: 'default', italic: true });
    expect(layerCell(project, 'raster', '0,0')).toEqual({
      ch: 'A', bold: true, fg: 'default', italic: true, presetId: 's1',
    });
    expect((project.canvases[0].layers[1] as { style: CellStyle }).style).toEqual({
      bold: true, fg: 'default', italic: true, presetId: 's1',
    });
    expect((project.canvases[0].layers[2] as { style: CellStyle }).style).toEqual({
      ch: '─', bold: true, fg: 'default', italic: true, presetId: 's1',
    });
    expect(useEditor.getState().brush).toEqual({ bold: true, fg: 'default', italic: true, presetId: 's1' });
    expect(clipboard.region?.cells['0,0']).toEqual({
      ch: 'X', bold: true, fg: 'default', italic: true, presetId: 's1',
    });
  });

  it('跨项目粘贴断开同 ID 不同值的预设引用', () => {
    boot({
      colors: [colorEntry('c1', rgb(9))],
      styles: [styleEntry('s1', { italic: true, underline: 'single' })],
    });
    clipboard.layers = [raster({
      '0,0': { ch: 'A', bold: true, presetId: 's1', fg: colored(palette(3), 'c1') },
    })];

    useEditor.getState().pasteClipboard();
    const pasted = useEditor.getState().project.canvases[0].layers[0] as RasterLayer;
    expect(pasted.cells['1,1']).toEqual({
      ch: 'A', bold: true, fg: { kind: 'palette', index: 3 },
    });

    useEditor.getState().commitStyleSlot(
      { italic: true, underline: 'single', presetId: 's1' },
      { bold: true },
    );
    useEditor.getState().commitColorSlot(colored(rgb(9), 'c1'), rgb(10));
    expect(pasted.cells['1,1']).toEqual({
      ch: 'A', bold: true, fg: { kind: 'palette', index: 3 },
    });
  });

  it('删除预设后引用悬空，撤销后重新接上', () => {
    boot({
      colors: [colorEntry('c1', palette(3))],
      layers: [raster({ '0,0': { fg: colored(palette(3)) } })],
    });
    useEditor.getState().removePreset('colors', 'c1');
    useEditor.getState().commit();

    let project = useEditor.getState().project;
    expect(project.presets.colors).toEqual([]);
    expect(layerCell(project, 'raster', '0,0').fg).toEqual({ kind: 'palette', index: 3, presetId: 'c1' });
    expect(activeColorId(layerCell(project, 'raster', '0,0').fg, project.presets.colors)).toBeNull();

    useEditor.getState().undo();
    project = useEditor.getState().project;
    expect(project.presets.colors).toEqual([colorEntry('c1', palette(3))]);
    expect(layerCell(project, 'raster', '0,0').fg).toEqual({ kind: 'palette', index: 3, presetId: 'c1' });
    expect(activeColorId(layerCell(project, 'raster', '0,0').fg, project.presets.colors)).toBe('c1');
  });

  it('收录自动、去重并保持 16 条上限', () => {
    boot({});
    for (let index = 0; index < 16; index += 1) {
      useEditor.getState().recordColorPreset(rgb(index));
    }
    expect(useEditor.getState().project.presets.colors).toHaveLength(16);
    expect(useEditor.getState().recordColorPreset(rgb(0))).toBeNull();
    expect(useEditor.getState().recordStylePreset({})).toBeNull();
  });

  it('非预设写入会断链，字符槽写入保留引用', () => {
    const base: CellStyle = { bold: true, presetId: 's1' };
    expect(applyStyle(base, { italic: true })).toEqual({ bold: true, italic: true });
    expect(applyStyle(base, { presetId: 's1', italic: true })).toEqual({ bold: true, italic: true, presetId: 's1' });
    expect(applyStyle({ ...base, ch: 'A' }, { ch: 'B' })).toEqual({ bold: true, presetId: 's1', ch: 'B' });
  });

  it('样式引用判定按值匹配，悬空时为自定义', () => {
    const style = { bold: true, presetId: 's1' };
    expect(activeStyleId(style, [styleEntry('s1', { bold: true })])).toBe('s1');
    expect(activeStyleId(style, [])).toBeNull();
    expect(activeStyleId(style, [styleEntry('s1', { italic: true })])).toBeNull();
  });
});
