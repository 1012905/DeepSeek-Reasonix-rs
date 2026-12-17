import { describe, expect, it } from 'vitest';

import {
  DESIGN_METHODS,
  bindProgramTransaction,
  createTermgridCodeApis,
  type ProgramEvent,
  type ProgramSubscriptions,
  type TermgridCodeApiNamespace,
} from '../src/editor/api';
import { createDesignContext } from '../src/editor/api/core';
import { createTestDesignHost } from './designHost';

type AsyncApi = Record<string, any>;

const toObject = (nodes: TermgridCodeApiNamespace[]): AsyncApi => {
  const build = (node: TermgridCodeApiNamespace): AsyncApi => {
    const output: AsyncApi = {};
    for (const [name, method] of Object.entries(node.methods ?? {})) {
      output[name] = (args?: unknown) => method.execute(args);
    }
    for (const child of node.namespaces ?? []) output[child.name] = build(child);
    return output;
  };
  return Object.fromEntries(nodes.map((node) => [node.name, build(node)]));
};

const collectPaths = (nodes: TermgridCodeApiNamespace[], prefix = ''): string[] => {
  const paths: string[] = [];
  for (const node of nodes) {
    const root = prefix ? `${prefix}.${node.name}` : node.name;
    for (const name of Object.keys(node.methods ?? {})) paths.push(`${root}.${name}`);
    paths.push(...collectPaths(node.namespaces ?? [], root));
  }
  return paths.sort();
};

interface TestSubscriptions extends ProgramSubscriptions {
  call(event: ProgramEvent): void;
  result(event: ProgramEvent): void;
  end(): void;
}

const createSubscriptions = (): TestSubscriptions => {
  const calls: Array<(event: ProgramEvent) => void> = [];
  const results: Array<(event: ProgramEvent) => void> = [];
  const ends: Array<() => void> = [];
  return {
    onToolCall: (listener) => {
      calls.push(listener);
      return () => {};
    },
    onToolResult: (listener) => {
      results.push(listener);
      return () => {};
    },
    onTurnEnd: (listener) => {
      ends.push(listener);
      return () => {};
    },
    call: (event) => calls.forEach((listener) => listener(event)),
    result: (event) => results.forEach((listener) => listener(event)),
    end: () => ends.forEach((listener) => listener()),
  };
};

const setup = () => {
  const host = createTestDesignHost();
  const apis = createTermgridCodeApis(createDesignContext(host));
  const termgrid = toObject(apis)[apis[0].name] as AsyncApi;
  const subscriptions = createSubscriptions();
  const off = bindProgramTransaction(host, subscriptions);
  return { host, apis, termgrid, subscriptions, off };
};

describe('Code API', () => {
  it('由 registry 生成完整命名空间树', () => {
    const { apis } = setup();
    expect(apis.map((node) => node.name)).toEqual(['termgrid']);
    expect(collectPaths(apis)).toEqual(
      DESIGN_METHODS.map((method) => `termgrid.${method.path}`).sort(),
    );
  });

  it('脚本经命名空间完成设计并一步撤销', async () => {
    const { host, termgrid, subscriptions, off } = setup();
    subscriptions.call({ name: 'run_code', nested: false });

    await termgrid.project.update({ name: 'AI 项目' });
    const canvas = await termgrid.canvas.get();
    await termgrid.layer.create({
      canvasId: canvas.id,
      specs: [{ type: 'shape', x: 1, y: 1, w: 10, h: 5 }],
    });
    const [raster] = await termgrid.layer.create({
      canvasId: canvas.id,
      specs: [{ type: 'raster' }],
    });
    await termgrid.cell.paint({
      layerId: raster.id,
      cells: [{ x: 2, y: 2, value: { ch: 'A', fg: 1 } }],
    });
    const read = await termgrid.cell.read({ layerId: raster.id });
    expect(read.cells).toHaveLength(1);

    subscriptions.result({ name: 'run_code', nested: false });
    off();

    expect(host.pastCount()).toBe(1);
    host.undo();
    expect(host.current().project.name).toBe('未命名项目');
    expect(host.current().project.canvases[0].layers).toHaveLength(0);
  });

  it('run 文件程序同样一步撤销', async () => {
    const { host, termgrid, subscriptions } = setup();
    subscriptions.call({ name: 'run', nested: false });

    await termgrid.project.update({ name: 'AI 项目' });
    subscriptions.result({ name: 'run', nested: false });

    expect(host.pastCount()).toBe(1);
  });

  it('嵌套 run_code 不触发事务，turnend 兜底提交', async () => {
    const { host, termgrid, subscriptions } = setup();
    subscriptions.call({ name: 'run_code', nested: true });
    subscriptions.call({ name: 'run_code', nested: false });

    await termgrid.project.update({ name: '未提交' });
    subscriptions.end();

    expect(host.pastCount()).toBe(1);
  });

  it('程序出错时保留已落地编辑', async () => {
    const { host, termgrid, subscriptions } = setup();
    subscriptions.call({ name: 'run_code', nested: false });
    const canvas = await termgrid.canvas.get();
    await termgrid.layer.create({
      canvasId: canvas.id,
      specs: [{ type: 'shape', x: 1, y: 1, w: 8, h: 4 }],
    });

    await expect(
      termgrid.cell.paint({
        layerId: 'missing',
        cells: [{ x: 0, y: 0, value: { ch: 'X' } }],
      }),
    ).rejects.toThrow(/layer-not-found/);

    subscriptions.result({ name: 'run_code', nested: false });
    expect(host.current().project.canvases[0].layers).toHaveLength(1);
    expect(host.pastCount()).toBe(1);
    host.undo();
    expect(host.current().project.canvases[0].layers).toHaveLength(0);
  });

  it('切换活动画布走宿主入口且不进撤销', async () => {
    const { host, termgrid } = setup();
    await termgrid.canvas.create({ name: '第二屏', activate: false });
    const second = (await termgrid.canvas.list())[1];
    host.commit();
    const before = host.pastCount();

    await termgrid.canvas.activate({ id: second.id });

    expect(host.activeCanvasCalls).toContain(second.id);
    expect(host.pastCount()).toBe(before);
    expect((await termgrid.project.get()).activeCanvasId).toBe(second.id);
  });

  it('参数错误以错误码抛出', async () => {
    const { termgrid } = setup();
    await expect(
      termgrid.layer.create({
        canvasId: null,
        specs: [{ type: 'shape', x: 0, y: 0, w: 1, h: 1 }],
      }),
    ).rejects.toThrow(/\[invalid-argument\]/);
  });
});
