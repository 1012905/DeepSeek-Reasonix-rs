import type { CanvasDoc, Layer, ProjectDoc } from '../../types';
import { SHAPE_KIND_LABEL } from '../../core/shape';
import { findLayer } from '../model/tree';

// 只读查询：所有 slice 与界面共用，不含副作用

export const activeCanvasOf = (project: ProjectDoc): CanvasDoc =>
  project.canvases.find((c) => c.id === project.activeCanvasId) ?? project.canvases[0];

export const fontSizeOf = (project: ProjectDoc): number => activeCanvasOf(project).fontSize;

export const activeLayerOf = (project: ProjectDoc, layerId: string | null): Layer | null => {
  if (!layerId) return null;
  return findLayer(activeCanvasOf(project).layers, layerId);
};

export const layerLabel = (layer: Layer): string => {
  switch (layer.type) {
    case 'raster':
      return '栅格';
    case 'text':
      return layer.art ? '艺术字' : '文本';
    case 'shape':
      return SHAPE_KIND_LABEL[layer.kind];
    case 'line':
      return '线';
    case 'group':
      return '组';
  }
};

// 线的非单格轴至少留 2 格：压到 1 格会把点集压平，再缩放无法还原
const lineAxisMin = (size: number) => (size <= 1 ? 1 : 2);

export const layerMinSize = (layer: Layer, axis: 'w' | 'h'): number => {
  if (layer.type === 'shape') return 2;
  if (layer.type === 'line') return lineAxisMin(axis === 'w' ? layer.w : layer.h);
  return 1;
};
export const selectedLayersOf = (canvas: CanvasDoc, ids: string[]): Layer[] =>
  ids
    .map((id) => findLayer(canvas.layers, id))
    .filter((layer): layer is Layer => Boolean(layer));
