import { describe, expect, it } from 'vitest';
import { canvasReferenceText, layerReferenceText } from '../src/editor/ai/reference';
import { newCanvas, newGroup, newRaster } from '../src/editor/store/runtime';
import type { ShapeLayer, TextLayer } from '../src/types';
import { stubCanvasDocument } from './fakeCanvas';

stubCanvasDocument();

const textLayer = (id: string, name: string, y: number, text: string): TextLayer => ({
  id,
  name,
  visible: true,
  locked: false,
  type: 'text',
  x: 2,
  y,
  w: 0,
  text,
  align: 'left',
  wrap: false,
  style: {},
});

const shapeLayer = (id: string, name: string): ShapeLayer => ({
  id,
  name,
  visible: true,
  locked: false,
  type: 'shape',
  kind: 'rect',
  x: 1,
  y: 1,
  w: 8,
  h: 4,
  variant: 'round',
  frame: {},
  fill: { ch: '█' },
});

describe('AI 引用文本', () => {
  it('单层给出身份、位置与内容', () => {
    const canvas = newCanvas('主界面');
    canvas.layers = [textLayer('l-head', '标题', 1, '设置')];

    const out = layerReferenceText(canvas, ['l-head']);

    expect(out).toContain('引用图层 · 画布「主界面」');
    expect(out).toContain('文本「标题」');
    expect(out).toContain('id=l-head');
    expect(out).toContain('type=text');
    expect(out).toContain('位置=2,1');
    expect(out).toContain('内容=「设置」');
    expect(out).toContain('完整属性可用 termgrid.layer.get');
  });

  it('组内层带祖先路径，祖先与后代同选只留最外层', () => {
    const canvas = newCanvas('主界面');
    const child = textLayer('l-child', '按钮', 5, 'OK');
    const group = newGroup('播放器', [child]);
    group.id = 'g-player';
    canvas.layers = [group];

    const nested = layerReferenceText(canvas, ['l-child']);
    expect(nested).toContain('组「播放器」 › 文本「按钮」');

    const topmost = layerReferenceText(canvas, ['g-player', 'l-child']);
    expect(topmost).toContain('引用图层 · 画布「主界面」');
    expect(topmost).toContain('type=group');
    expect(topmost).toContain('成员=1');
    expect(topmost).not.toContain('按钮');
  });

  it('图形给出描边与填充', () => {
    const canvas = newCanvas('主界面');
    canvas.layers = [shapeLayer('l-card', '卡片')];

    const out = layerReferenceText(canvas, ['l-card']);

    expect(out).toContain('矩形「卡片」');
    expect(out).toContain('描边=round');
    expect(out).toContain('填充=有');
  });

  it('多选超过上限时截断并指向 selection.get', () => {
    const canvas = newCanvas('主界面');
    canvas.layers = Array.from({ length: 20 }, (_, index) => newRaster(`栅格 ${index + 1}`));

    const out = layerReferenceText(canvas, canvas.layers.map((layer) => layer.id));

    expect(out).toContain('引用图层（20 个）');
    expect(out.match(/^- /gm)).toHaveLength(12);
    expect(out).toContain('还有 8 个未列出');
    expect(out).toContain('termgrid.selection.get');
  });

  it('画布引用带尺寸、字号与活动标记', () => {
    const canvas = newCanvas('主界面');
    canvas.cols = 100;
    canvas.rows = 40;
    canvas.layers = [textLayer('l-head', '标题', 1, '设置')];

    const active = canvasReferenceText(canvas, true);

    expect(active).toContain('引用画布 · 「主界面」（活动画布）');
    expect(active).toContain(`id=${canvas.id}`);
    expect(active).toContain('100×40');
    expect(active).toContain('字号 16');
    expect(active).toContain('1 个图层');
    expect(active).toContain('termgrid.canvas.get');

    expect(canvasReferenceText(canvas, false)).not.toContain('活动画布');
  });

  it('空选择不产出引用', () => {
    expect(layerReferenceText(newCanvas('主界面'), [])).toBe('');
  });
});
