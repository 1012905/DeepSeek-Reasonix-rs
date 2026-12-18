import type { CanvasDoc, ComponentDef, Layer } from '../../types';
import { layerBounds } from '../../core/composite';
import type {
  CanvasDetail,
  CanvasSummary,
  ComponentSummary,
  LayerBaseInfo,
  LayerDetail,
  LayerNode,
} from './types';
import {
  artValueOfText,
  attrValueOfStyle,
  cellValueOfStyle,
  colorRefInputOfRef,
} from './core';
import type { ProjectLayer } from './core';

const TEXT_PREVIEW_CHARS = 80;

const baseInfo = (layer: Layer, fontSize: number, parentId: string | null): LayerBaseInfo => ({
  id: layer.id,
  name: layer.name,
  visible: layer.visible,
  locked: layer.locked,
  parentId,
  bounds: layerBounds(layer, fontSize),
});

export const layerNode = (
  layer: Layer,
  fontSize: number,
  parentId: string | null,
): LayerNode => {
  const base = baseInfo(layer, fontSize, parentId);
  switch (layer.type) {
    case 'raster':
      return { ...base, type: 'raster', cellCount: Object.keys(layer.cells).length };
    case 'text':
      return {
        ...base,
        type: 'text',
        text: layer.text.length > TEXT_PREVIEW_CHARS
          ? layer.text.slice(0, TEXT_PREVIEW_CHARS)
          : layer.text,
        art: artValueOfText(layer.art),
        align: layer.align,
        wrap: layer.wrap,
      };
    case 'shape':
      return {
        ...base,
        type: 'shape',
        kind: layer.kind,
        variant: layer.variant,
        frame: layer.frame !== null,
        fill: layer.fill !== null,
      };
    case 'line':
      return {
        ...base,
        type: 'line',
        kind: layer.kind,
        pointCount: layer.points.length,
      };
    case 'group':
      return {
        ...base,
        type: 'group',
        children: layer.children.map((child) => layerNode(child, fontSize, layer.id)),
      };
  }
};

export const layerDetail = (
  layer: Layer,
  fontSize: number,
  index: number,
  parentId: string | null,
): LayerDetail => {
  const base = baseInfo(layer, fontSize, parentId);
  switch (layer.type) {
    case 'raster':
      return { ...base, type: 'raster', index, cellCount: Object.keys(layer.cells).length };
    case 'text':
      return {
        ...base,
        type: 'text',
        index,
        x: layer.x,
        y: layer.y,
        w: layer.w,
        text: layer.text,
        align: layer.align,
        wrap: layer.wrap,
        style: attrValueOfStyle(layer.style),
        art: artValueOfText(layer.art),
      };
    case 'shape':
      return {
        ...base,
        type: 'shape',
        index,
        x: layer.x,
        y: layer.y,
        w: layer.w,
        h: layer.h,
        kind: layer.kind,
        variant: layer.variant,
        frame: layer.frame ? attrValueOfStyle(layer.frame) : null,
        fill: layer.fill ? cellValueOfStyle(layer.fill) : null,
      };
    case 'line':
      return {
        ...base,
        type: 'line',
        index,
        x: layer.x,
        y: layer.y,
        w: layer.w,
        h: layer.h,
        kind: layer.kind,
        points: layer.points.map((point) => ({ x: layer.x + point.x, y: layer.y + point.y })),
        style: cellValueOfStyle(layer.style),
      };
    case 'group':
      return {
        ...base,
        type: 'group',
        index,
        children: layer.children.map((child) => layerNode(child, fontSize, layer.id)),
      };
  }
};

export const projectLayerDetail = (found: ProjectLayer): LayerDetail =>
  layerDetail(
    found.location.layer,
    found.canvas.fontSize,
    found.location.index,
    found.location.parent?.id ?? null,
  );

export const canvasSummary = (canvas: CanvasDoc): CanvasSummary => ({
  id: canvas.id,
  name: canvas.name,
  cols: canvas.cols,
  rows: canvas.rows,
  fontSize: canvas.fontSize,
  theme: canvas.theme,
  layerCount: canvas.layers.length,
});

export const canvasDetail = (canvas: CanvasDoc): CanvasDetail => ({
  ...canvasSummary(canvas),
  ...(canvas.defaultFg ? { defaultFg: colorRefInputOfRef(canvas.defaultFg) } : {}),
  layers: canvas.layers.map((layer) => layerNode(layer, canvas.fontSize, null)),
});

export const componentSummary = (def: ComponentDef, fontSize: number): ComponentSummary => {
  const bounds = layerBounds(def.group, fontSize);
  return {
    id: def.id,
    name: def.name,
    width: bounds.w,
    height: bounds.h,
    memberCount: def.group.children.length,
  };
};
