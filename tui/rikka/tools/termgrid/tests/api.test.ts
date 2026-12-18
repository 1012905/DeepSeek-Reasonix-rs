import { describe, expect, it, vi } from 'vitest';
import { DesignError, createDesignApi } from '../src/editor/api';
import { createTestDesignHost } from './designHost';

// 字符度量依赖 canvas 文本测量；测试只关心 ASCII 与结构，固定步进即可
vi.stubGlobal('document', {
  createElement: () => ({
    style: {},
    getContext: () => ({
      font: '',
      measureText: () => ({ width: 9.375, fontBoundingBoxAscent: 15, fontBoundingBoxDescent: 4 }),
    }),
  }),
});

describe('Design API', () => {
  it('读取项目、主题与限制', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const info = api.project.get();
    expect(info.name).toBe('未命名项目');
    expect(info.canvases).toHaveLength(1);
    expect(info.limits.cols).toEqual([20, 200]);
    expect(info.selection.canvasId).toBe(info.activeCanvasId);
    expect(api.theme.list().length).toBeGreaterThan(0);
    expect(api.theme.get().ansi).toHaveLength(16);
    expect(host.pastCount()).toBe(0);
  });

  it('创建画布时夹取尺寸并支持激活', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const created = api.canvas.create({
      name: '第二屏',
      cols: 400,
      rows: 1,
      fontSize: 30,
      theme: 'dracula',
      activate: false,
    });
    expect(created.cols).toBe(200);
    expect(created.rows).toBe(10);
    expect(created.fontSize).toBe(22);
    expect(created.theme).toBe('dracula');
    expect(api.canvas.list()).toHaveLength(2);
    expect(api.project.get().activeCanvasId).not.toBe(created.id);

    api.canvas.activate(created.id);
    expect(api.project.get().activeCanvasId).toBe(created.id);
    expect(host.pastCount()).toBe(0);
  });

  it('绘制边框与文字并可预览', async () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const created = api.layer.create(canvas.id, [
      { type: 'shape', kind: 'rect', x: 0, y: 0, w: 20, h: 6, variant: 'round' },
      { type: 'text', x: 2, y: 2, text: 'Hi' },
    ]);
    expect(created).toHaveLength(2);

    const preview = await api.canvas.preview(canvas.id, { ruler: false });
    expect(preview.text).toContain('Hi');
    expect(preview.text).toContain('╭');

    const detail = api.layer.get(created[1].id);
    expect(detail.type).toBe('text');
    if (detail.type === 'text') expect(detail.text).toBe('Hi');
  });

  it('写入与读取单元格，颜色按友好格式往返', async () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const [raster] = api.layer.create(canvas.id, [{ type: 'raster' }]);

    const painted = api.cell.paint(raster.id, [
      { x: 1, y: 1, value: { ch: 'A', fg: 1, bold: true } },
      { x: 2, y: 1, value: { ch: 'B', fg: '#ff0000' } },
    ]);
    expect(painted.count).toBe(2);
    expect(painted.bounds).toEqual({ x: 1, y: 1, w: 2, h: 1 });

    const read = api.cell.read(raster.id, { x: 0, y: 0, w: 5, h: 5 });
    expect(read.cells).toHaveLength(2);
    expect(read.cells[0].value).toEqual({ ch: 'A', fg: 1, bold: true });
    expect(read.cells[1].value).toEqual({ ch: 'B', fg: '#ff0000' });
    expect((await api.canvas.preview(canvas.id, { ruler: false })).text).toContain('AB');
  });

  it('批量修改图层时样式整份替换', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const [text] = api.layer.create(canvas.id, [{ type: 'text', x: 1, y: 1, text: 'A' }]);
    const [updated] = api.layer.update([{
      id: text.id,
      text: 'B',
      style: { fg: 3, bold: true },
    }]);
    expect(updated.type).toBe('text');
    if (updated.type === 'text') {
      expect(updated.text).toBe('B');
      expect(updated.style).toEqual({ fg: 3, bold: true });
    }
  });

  it('组合与解组保持层级', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const layers = api.layer.create(canvas.id, [
      { type: 'shape', x: 1, y: 1, w: 4, h: 4 },
      { type: 'shape', x: 6, y: 1, w: 4, h: 4 },
    ]);
    const group = api.layer.group([layers[0].id, layers[1].id], '卡片');
    expect(group.type).toBe('group');
    expect(api.canvas.get().layers).toHaveLength(1);

    const freed = api.layer.ungroup(group.id);
    expect(freed).toHaveLength(2);
    expect(api.canvas.get().layers).toHaveLength(2);
  });

  it('锁定图层可以组合', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const layers = api.layer.create(canvas.id, [
      { type: 'shape', x: 1, y: 1, w: 4, h: 4 },
      { type: 'shape', x: 6, y: 1, w: 4, h: 4 },
    ]);
    api.layer.update([{ id: layers[0].id, locked: true }]);

    const group = api.layer.group([layers[0].id, layers[1].id], '卡片');
    expect(group.type).toBe('group');
    expect(group.locked).toBe(false);
    expect(api.canvas.get().layers).toHaveLength(1);
  });

  it('组件保存、插入与删除', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const [shape] = api.layer.create(canvas.id, [
      { type: 'shape', x: 1, y: 1, w: 4, h: 4 },
    ]);
    const saved = api.component.save({ name: '按钮', layerIds: [shape.id] });
    expect(saved.name).toBe('按钮');
    expect(api.component.list()).toHaveLength(1);

    const inserted = api.component.insert({ id: saved.id, canvasId: canvas.id });
    expect(inserted.id).not.toBe(saved.id);
    expect(api.canvas.get().layers).toHaveLength(2);

    api.component.delete(saved.id);
    expect(api.component.list()).toHaveLength(0);
    expect(api.canvas.get().layers).toHaveLength(2);
  });

  it('设置选择只改界面状态', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const [shape] = api.layer.create(canvas.id, [
      { type: 'shape', x: 1, y: 1, w: 4, h: 4 },
    ]);
    const selected = api.selection.set({ layerIds: [shape.id] });
    expect(selected.layerIds).toEqual([shape.id]);
    expect(api.selection.get().activeLayerId).toBe(shape.id);
    expect(host.pastCount()).toBe(0);
  });

  it('一个程序只产生一步撤销', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const before = api.project.get().name;
    api.project.update({ name: '新名字' });
    const canvas = api.canvas.get();
    api.layer.create(canvas.id, [{ type: 'shape', x: 1, y: 1, w: 5, h: 5 }]);
    host.commit();

    expect(host.pastCount()).toBe(1);
    host.undo();
    expect(api.project.get().name).toBe(before);
    expect(api.canvas.get().layers).toHaveLength(0);
  });

  it('事务内切换画布不进撤销', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const first = api.canvas.get();
    const second = api.canvas.create({ name: '第二屏', activate: false });
    host.commit();

    host.begin();
    api.layer.create(first.id, [{ type: 'shape', x: 1, y: 1, w: 4, h: 4 }]);
    api.canvas.activate(second.id);
    host.commit();

    expect(host.pastCount()).toBe(2);
    host.undo();
    expect(api.project.get().activeCanvasId).toBe(second.id);
    expect(api.canvas.get(first.id).layers).toHaveLength(0);
  });

  it('越界与锁定按错误码拒绝', () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const [raster] = api.layer.create(canvas.id, [{ type: 'raster' }]);

    expect(() => api.cell.paint(raster.id, [
      { x: 999, y: 0, value: { ch: 'X' } },
    ])).toThrow(/out-of-bounds/);

    api.layer.update([{ id: raster.id, locked: true }]);
    expect(() => api.cell.paint(raster.id, [
      { x: 0, y: 0, value: { ch: 'X' } },
    ])).toThrow(/layer-locked/);

    expect(() => api.layer.get('missing')).toThrow(DesignError);
    expect(() => api.canvas.get('missing')).toThrow(/canvas-not-found/);
  });

  it('预览 runs 带出颜色与属性', async () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();
    const [raster] = api.layer.create(canvas.id, [{ type: 'raster' }]);
    api.cell.paint(raster.id, [
      { x: 0, y: 0, value: { ch: 'A', fg: 1, bold: true } },
    ]);
    const preview = await api.canvas.preview(canvas.id, { ruler: false, styles: 'runs' });
    expect(preview.styles?.some((run) => run.includes('bold'))).toBe(true);
    expect(preview.styles?.some((run) => run.startsWith('r0: x=0..0'))).toBe(true);
  });
});
