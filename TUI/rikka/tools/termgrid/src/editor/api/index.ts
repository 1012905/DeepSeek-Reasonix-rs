import { DesignError, createDesignContext, type DesignHost } from './core';
import { invokeDesignMethod } from './define';
import { DESIGN_METHODS_BY_PATH } from './registry';
import type {
  CanvasDetail,
  CanvasPatch,
  CanvasSpec,
  CanvasSummary,
  CellEraseTarget,
  CellReadResult,
  CellValue,
  ComponentInsertSpec,
  ComponentSaveSpec,
  ComponentSummary,
  CreatedLayer,
  IdBoundsResult,
  LayerDetail,
  LayerMoveTarget,
  LayerNode,
  LayerPatch,
  LayerSpec,
  PaintResult,
  PixelMode,
  Point,
  PreviewOptions,
  PreviewResult,
  ProjectInfo,
  Rect,
  Selection,
  SelectionInput,
  ThemePalette,
  ThemeSummary,
} from './types';

export const createDesignApi = (host: DesignHost) => {
  const ctx = createDesignContext(host);
  const call = <T,>(path: string, raw?: unknown): T => {
    const method = DESIGN_METHODS_BY_PATH.get(path);
    if (!method) throw new DesignError('internal', `未注册的方法 ${path}`);
    return invokeDesignMethod(ctx, method, raw) as T;
  };
  // 写文件类的只读方法要等异步落盘，返回值可能是 Promise
  const callAsync = <T,>(path: string, raw?: unknown): Promise<T> => {
    const method = DESIGN_METHODS_BY_PATH.get(path);
    if (!method) throw new DesignError('internal', `未注册的方法 ${path}`);
    return Promise.resolve(invokeDesignMethod(ctx, method, raw) as T | Promise<T>);
  };

  return {
    project: {
      get: () => call<ProjectInfo>('project.get'),
      update: (patch: { name: string }) => call<ProjectInfo>('project.update', patch),
    },

    theme: {
      list: () => call<ThemeSummary[]>('theme.list'),
      get: (id?: string) => call<ThemePalette>('theme.get', { id }),
    },

    canvas: {
      list: () => call<CanvasSummary[]>('canvas.list'),
      get: (id?: string) => call<CanvasDetail>('canvas.get', { id }),
      create: (spec: CanvasSpec) => call<CanvasSummary>('canvas.create', spec),
      update: (id: string, patch: CanvasPatch) => call<CanvasSummary>('canvas.update', { id, ...patch }),
      delete: (id: string) => call<void>('canvas.delete', { id }),
      activate: (id: string) => call<CanvasSummary>('canvas.activate', { id }),
      preview: (canvasId?: string | null, options?: PreviewOptions) =>
        callAsync<PreviewResult>('canvas.preview', { canvasId, options }),
    },

    layer: {
      get: (id: string) => call<LayerDetail>('layer.get', { id }),
      create: (canvasId: string | null, specs: LayerSpec[]) =>
        call<CreatedLayer[]>('layer.create', { canvasId, specs }),
      update: (patches: LayerPatch[]) => call<LayerDetail[]>('layer.update', { patches }),
      delete: (ids: string[]) => call<void>('layer.delete', { ids }),
      move: (id: string, target: LayerMoveTarget) => call<void>('layer.move', { id, target }),
      translate: (ids: string[], dx: number, dy: number) =>
        call<void>('layer.translate', { ids, dx, dy }),
      group: (ids: string[], name?: string) => call<LayerNode>('layer.group', { ids, name }),
      ungroup: (id: string) => call<string[]>('layer.ungroup', { id }),
      duplicate: (id: string, offset?: Point) => call<IdBoundsResult>('layer.duplicate', { id, offset }),
      rasterize: (id: string) => call<IdBoundsResult>('layer.rasterize', { id }),
      merge: (ids: string[]) => call<IdBoundsResult>('layer.merge', { ids }),
    },

    cell: {
      read: (layerId: string, rect?: Rect) => call<CellReadResult>('cell.read', { layerId, rect }),
      paint: (
        layerId: string,
        cells: Array<{ x: number; y: number; value: CellValue }>,
        mode?: PixelMode,
      ) => call<PaintResult>('cell.paint', { layerId, cells, mode }),
      fill: (
        layerId: string,
        rect: Rect,
        value: CellValue,
        mode?: PixelMode,
      ) => call<PaintResult>('cell.fill', { layerId, rect, value, mode }),
      erase: (
        layerId: string,
        target: CellEraseTarget,
        mode?: 'delete' | 'clear',
      ) => call<number>('cell.erase', { layerId, target, mode }),
    },

    component: {
      list: () => call<ComponentSummary[]>('component.list'),
      save: (spec: ComponentSaveSpec) => call<ComponentSummary>('component.save', spec),
      insert: (spec: ComponentInsertSpec) => call<IdBoundsResult>('component.insert', spec),
      delete: (id: string) => call<void>('component.delete', { id }),
    },

    selection: {
      get: () => call<Selection>('selection.get'),
      set: (input: SelectionInput) => call<Selection>('selection.set', input),
    },
  };
};

export type DesignApi = ReturnType<typeof createDesignApi>;

export * from './types';
export { DesignError, type DesignHost, type PreviewImageInput, type SelectionPatch, type WrittenImage } from './core';
export { DESIGN_METHODS } from './registry';
export type { DesignMethod } from './define';
export { createTermgridCodeApis } from './code-api';
export type { TermgridCodeApiMethod, TermgridCodeApiNamespace } from './code-api';
export { createStoreDesignHost } from './store-host';
export { PROGRAM_TOOLS, bindProgramTransaction } from './transaction';
export type { ProgramEvent, ProgramSubscriptions } from './transaction';
