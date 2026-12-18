import { newProject, snapshot } from '../src/editor/store/runtime';
import type { EditorState } from '../src/editor/store/types';
import type { DesignHost, PreviewImageInput, SelectionPatch } from '../src/editor/api/core';
import type { ProjectDoc, Rect } from '../src/types';

export interface TestHostSnapshot {
  project: ProjectDoc;
  selectedIds: string[];
  activeLayerId: string | null;
  region: Rect | null;
  groupPath: string[];
}

export interface TestDesignHostOptions {
  /** 覆盖默认的图片写入；默认只记录并返回自增名字，不碰虚拟文件 */
  writeImage?: DesignHost['writeImage'];
}

export interface TestDesignHost extends DesignHost {
  readonly activeCanvasCalls: string[];
  readonly images: PreviewImageInput[];
  undo(): void;
  pastCount(): number;
  markCount(): number;
  current(): TestHostSnapshot;
}

const base64Bytes = (base64: string): number => {
  const padding = base64.endsWith('==') ? 2 : base64.endsWith('=') ? 1 : 0;
  return Math.floor((base64.length * 3) / 4) - padding;
};

/** 内存宿主：验证 Design API 与事务边界，不依赖浏览器 store */
export const createTestDesignHost = (options: TestDesignHostOptions = {}): TestDesignHost => {
  let state: TestHostSnapshot = {
    project: newProject(),
    selectedIds: [],
    activeLayerId: null,
    region: null,
    groupPath: [],
  };
  let pending: ProjectDoc | null = null;
  const past: ProjectDoc[] = [];
  const activeCanvasCalls: string[] = [];
  const images: PreviewImageInput[] = [];
  let imageCount = 0;
  let markCount = 0;

  return {
    state: () => state as unknown as EditorState,
    setProject: (project) => {
      state = { ...state, project };
    },
    setActiveCanvas: (canvasId) => {
      state = { ...state, project: { ...state.project, activeCanvasId: canvasId } };
      if (pending && pending.canvases.some((canvas) => canvas.id === canvasId)) {
        pending = { ...pending, activeCanvasId: canvasId };
      }
      activeCanvasCalls.push(canvasId);
      markCount += 1;
    },
    setSelection: (patch: SelectionPatch) => {
      state = {
        ...state,
        selectedIds: patch.layerIds,
        activeLayerId: patch.activeLayerId,
        region: patch.region,
        groupPath: patch.groupPath,
      };
    },
    begin: () => {
      if (!pending) pending = snapshot(state.project);
    },
    commit: () => {
      if (pending && JSON.stringify(pending) !== JSON.stringify(state.project)) past.push(pending);
      pending = null;
    },
    mark: () => {
      markCount += 1;
    },
    writeImage: async (input) => {
      images.push(input);
      if (options.writeImage) return options.writeImage(input);
      imageCount += 1;
      return { name: `preview-${imageCount}.png`, bytes: base64Bytes(input.base64) };
    },
    undo: () => {
      const previous = past.pop();
      if (previous) state = { ...state, project: previous };
    },
    markCount: () => markCount,
    pastCount: () => past.length,
    current: () => state,
    activeCanvasCalls,
    images,
  };
};
