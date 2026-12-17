import type { CanvasDoc, ProjectDoc, RasterLayer, Rect } from '../../../types';
import { applyStyle, cellKey, clearStyle, isBlankStyle } from '../../../types';
import { layerBounds } from '../../../core/composite';
import { isLocked } from '../../model/tree';
import {
  DesignError,
  assertLimit,
  cellStyleOfInput,
  cellValueOfStyle,
  requireLayer,
} from '../core';
import { defineMethod } from '../define';
import {
  cellEraseSchema,
  cellFillSchema,
  cellPaintSchema,
  cellReadSchema,
} from '../schema';
import { LIMITS } from '../types';
import type { CellReadResult, PaintResult } from '../types';

interface RasterTarget {
  canvas: CanvasDoc;
  layer: RasterLayer;
}

const requireRaster = (project: ProjectDoc, id: string): RasterTarget => {
  const found = requireLayer(project, id);
  if (found.location.layer.type !== 'raster') {
    throw new DesignError('layer-type', '该操作只支持栅格图层');
  }
  return { canvas: found.canvas, layer: found.location.layer };
};

const assertWritable = (target: RasterTarget) => {
  if (isLocked(target.canvas, target.layer.id)) {
    throw new DesignError('layer-locked', `图层 ${target.layer.name} 已锁定`);
  }
};

const clipRect = (canvas: CanvasDoc, rect: Rect): Rect => {
  if (rect.w < 0 || rect.h < 0) {
    throw new DesignError('invalid-argument', '矩形宽高不能为负');
  }
  const x = Math.max(0, rect.x);
  const y = Math.max(0, rect.y);
  const right = Math.min(canvas.cols, rect.x + rect.w);
  const bottom = Math.min(canvas.rows, rect.y + rect.h);
  return { x, y, w: Math.max(0, right - x), h: Math.max(0, bottom - y) };
};

const assertCellPoint = (canvas: CanvasDoc, x: number, y: number) => {
  if (x < 0 || y < 0 || x >= canvas.cols || y >= canvas.rows) {
    throw new DesignError('out-of-bounds', `坐标 (${x}, ${y}) 超出画布 ${canvas.cols}×${canvas.rows}`);
  }
};

const applyCell = (
  layer: RasterLayer,
  x: number,
  y: number,
  style: ReturnType<typeof cellStyleOfInput>,
  mode: 'merge' | 'replace',
) => {
  const key = cellKey(x, y);
  const next = mode === 'replace' ? style : applyStyle(layer.cells[key] ?? {}, style);
  if (isBlankStyle(next)) delete layer.cells[key];
  else layer.cells[key] = next;
};

const boundsOfPoints = (points: Array<{ x: number; y: number }>): Rect => {
  if (!points.length) return { x: 0, y: 0, w: 0, h: 0 };
  let minX = points[0].x;
  let minY = points[0].y;
  let maxX = points[0].x;
  let maxY = points[0].y;
  for (const point of points) {
    minX = Math.min(minX, point.x);
    minY = Math.min(minY, point.y);
    maxX = Math.max(maxX, point.x);
    maxY = Math.max(maxY, point.y);
  }
  return { x: minX, y: minY, w: maxX - minX + 1, h: maxY - minY + 1 };
};

export const cellMethods = [
  defineMethod(
    'cell.read',
    '读取栅格图层的单元格；缺省读取内容包围盒，最多返回 2000 格',
    cellReadSchema,
    (ctx, input): CellReadResult => {
      const target = requireRaster(ctx.project(), input.layerId);
      const source = input.rect ?? layerBounds(target.layer, target.canvas.fontSize);
      const rect = clipRect(target.canvas, source);
      const cells: CellReadResult['cells'] = [];
      let truncated = false;
      if (rect.w > 0 && rect.h > 0) {
        outer:
        for (let y = rect.y; y < rect.y + rect.h; y += 1) {
          for (let x = rect.x; x < rect.x + rect.w; x += 1) {
            const value = target.layer.cells[cellKey(x, y)];
            if (!value || isBlankStyle(value)) continue;
            if (cells.length >= LIMITS.readCells) {
              truncated = true;
              break outer;
            }
            cells.push({ x, y, value: cellValueOfStyle(value) });
          }
        }
      }
      return { layerId: input.layerId, rect, cells, truncated };
    },
  ),

  defineMethod(
    'cell.paint',
    '逐格写入栅格图层；merge 按字段合并，replace 整格替换',
    cellPaintSchema,
    (ctx, input): PaintResult => {
      assertLimit(input.cells.length, LIMITS.paintCells, 'cell.paint');
      const target = requireRaster(ctx.project(), input.layerId);
      assertWritable(target);
      for (const cell of input.cells) {
        assertCellPoint(target.canvas, cell.x, cell.y);
      }
      const mode = input.mode ?? 'merge';
      const points: Array<{ x: number; y: number }> = [];
      const seen = new Set<string>();
      ctx.write((draft) => {
        const layer = requireRaster(draft, input.layerId).layer;
        for (const cell of input.cells) {
          applyCell(layer, cell.x, cell.y, cellStyleOfInput(cell.value), mode);
          const key = cellKey(cell.x, cell.y);
          if (!seen.has(key)) {
            seen.add(key);
            points.push({ x: cell.x, y: cell.y });
          }
        }
      });
      return { layerId: input.layerId, count: points.length, bounds: boundsOfPoints(points) };
    },
  ),

  defineMethod(
    'cell.fill',
    '把矩形区域填满指定样式；区域夹在画布内',
    cellFillSchema,
    (ctx, input): PaintResult => {
      const target = requireRaster(ctx.project(), input.layerId);
      assertWritable(target);
      const rect = clipRect(target.canvas, input.rect);
      if (rect.w <= 0 || rect.h <= 0) {
        throw new DesignError('out-of-bounds', '填充区域完全在画布外');
      }
      const mode = input.mode ?? 'merge';
      ctx.write((draft) => {
        const layer = requireRaster(draft, input.layerId).layer;
        for (let y = rect.y; y < rect.y + rect.h; y += 1) {
          for (let x = rect.x; x < rect.x + rect.w; x += 1) {
            applyCell(layer, x, y, cellStyleOfInput(input.value), mode);
          }
        }
      });
      return { layerId: input.layerId, count: rect.w * rect.h, bounds: rect };
    },
  ),

  defineMethod(
    'cell.erase',
    '擦除单元格；target 传 rect 或 cells 二选一，mode 缺省 delete',
    cellEraseSchema,
    (ctx, input): number => {
      const target = requireRaster(ctx.project(), input.layerId);
      assertWritable(target);
      const rect = input.target.rect ?? undefined;
      const points = input.target.cells;
      const hasRect = rect !== undefined;
      const hasCells = points !== undefined && points.length > 0;
      if (hasRect === hasCells) {
        throw new DesignError('invalid-argument', 'rect 与 cells 必须二选一');
      }
      const mode = input.mode ?? 'delete';
      let clipped: Rect | null = null;
      if (rect) {
        clipped = clipRect(target.canvas, rect);
        if (clipped.w <= 0 || clipped.h <= 0) {
          throw new DesignError('out-of-bounds', '擦除区域完全在画布外');
        }
      }
      if (points) {
        for (const point of points) assertCellPoint(target.canvas, point.x, point.y);
      }
      let count = 0;
      ctx.write((draft) => {
        const layer = requireRaster(draft, input.layerId).layer;
        const erase = (x: number, y: number) => {
          const key = cellKey(x, y);
          if (mode === 'delete') {
            if (layer.cells[key]) {
              delete layer.cells[key];
              count += 1;
            }
            return;
          }
          layer.cells[key] = clearStyle();
          count += 1;
        };
        if (clipped) {
          for (let y = clipped.y; y < clipped.y + clipped.h; y += 1) {
            for (let x = clipped.x; x < clipped.x + clipped.w; x += 1) erase(x, y);
          }
        } else if (points) {
          for (const point of points) erase(point.x, point.y);
        }
      });
      return count;
    },
  ),
];
