import type { CellStyle, ColorRef, RasterLayer, Rect, StyleFieldKey } from '../../types';
import { STYLE_FIELDS, cellKey, colorRefOf, isBlankStyle, plainColorRef, withColorRefId } from '../../types';

// 样式聚合：value 只保留全一致的字段，mixed 记录不一致的字段
export interface StyleAggregate {
  value: CellStyle;
  mixed: Set<StyleFieldKey>;
}

const isColorRef = (value: unknown): value is ColorRef =>
  typeof value === 'object' && value !== null && 'kind' in value;

const sameColorRef = (a: ColorRef, b: ColorRef): boolean => {
  if (a.kind !== b.kind) return false;
  if (a.kind === 'palette') return b.kind === 'palette' && a.index === b.index;
  return b.kind === 'rgb' && a.r === b.r && a.g === b.g && a.b === b.b;
};

const sameValue = (a: unknown, b: unknown): boolean => {
  if (a === b) return true;
  if (isColorRef(a) && isColorRef(b)) return sameColorRef(a, b);
  return false;
};

const aggregateCells = (cells: Array<CellStyle | undefined>): StyleAggregate => {
  const mixed = new Set<StyleFieldKey>();
  const value: CellStyle = {};
  if (!cells.length) return { value, mixed };

  for (const field of STYLE_FIELDS) {
    const first = cells[0]?.[field];
    let differs = false;
    for (let i = 1; i < cells.length; i += 1) {
      if (!sameValue(first, cells[i]?.[field])) {
        differs = true;
        break;
      }
    }
    if (differs) {
      mixed.add(field);
      continue;
    }
    if (first === undefined) continue;
    if (!isColorRef(first)) {
      (value as Record<string, unknown>)[field] = first;
      continue;
    }
    // 颜色一致但引用的预设不同时，值退化成纯色，不算字段不一致
    const id = colorRefOf(first);
    const sameId = id !== undefined && cells.every((cell) => {
      const slot = cell?.[field];
      return isColorRef(slot) && colorRefOf(slot) === id;
    });
    (value as Record<string, unknown>)[field] = sameId ? withColorRefId(first, id) : plainColorRef(first);
  }

  // 整份样式引用的预设也要求每一格一致
  const styleId = cells[0]?.presetId;
  if (styleId && cells.every((cell) => cell?.presetId === styleId)) value.presetId = styleId;

  return { value, mixed };
};

// 选区按矩形逐格取，空格以 undefined 参与比较
export const aggregateRegionStyle = (layer: RasterLayer | null, region: Rect | null): StyleAggregate => {
  if (!layer || !region) return { value: {}, mixed: new Set() };
  const cells: Array<CellStyle | undefined> = [];
  for (let y = region.y; y < region.y + region.h; y += 1) {
    for (let x = region.x; x < region.x + region.w; x += 1) {
      const cell = layer.cells[cellKey(x, y)];
      cells.push(cell && !isBlankStyle(cell) ? cell : undefined);
    }
  }
  return aggregateCells(cells);
};

// 栅格图层只聚合有数据的格子，空格与只剩预设引用的条目都不参与
export const aggregateRasterStyle = (layer: RasterLayer): StyleAggregate =>
  aggregateCells(Object.values(layer.cells).filter((cell) => !isBlankStyle(cell)));
