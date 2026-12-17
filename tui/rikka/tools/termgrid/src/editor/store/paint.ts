import type { CellStyle, ColorRef } from '../../types';
import { applyStyle, attrsOf, cellKey, clearStyle, isBlankStyle, plainColorRef, STYLE_FIELDS } from '../../types';
import { clamp, unionRect } from '../../core/geometry';
import { mergeQuadrantGlyph } from '../../core/blocks';
import { compositeCanvas } from '../../core/composite';
import { aggregateRegionStyle } from '../model/regionStyle';
import { brushRectInCanvas } from '../model/brush';
import { edgeFor, fillStamp, isFillComplementGlyph, type FillLevel } from '../model/fillPen';
import { isShadeGlyph } from '../model/shade';
import { findLayer, isLocked } from '../model/tree';
import { activeCanvasOf, activeLayerOf } from './selectors';
import { CLEAR_VALUES } from './types';
import { type Runtime } from './runtime';
import type { EditorSlice } from './types';

type PaintKeys =
  | 'paintStamp'
  | 'eraseCell'
  | 'pickCell'
  | 'deleteRegionContent'
  | 'patchRegionStyle'
  | 'applyRegionDrag';

// 画笔、橡皮、吸管、区域内容与选区样式：直接读写栅格图层的单元格
export const createPaintActions = (rt: Runtime): EditorSlice<PaintKeys> => {
  const { set, get, mark, setStatus, scheduleCommit } = rt;
  return {
    paintStamp: (x, y, fracX, fracY, opts) => {
      const layer = get().ensureRaster();
      if (!layer) return;
      const canvas = activeCanvasOf(get().project);
      if (isLocked(canvas, layer.id)) {
        setStatus('当前图层已锁定');
        return;
      }
      const mode = opts?.mode ?? get().penMode;
      if (mode === 'fill') {
        const pen = opts?.pen ?? get().fillPen;
        const nib = pen.nib;
        const edge = opts?.edge ?? edgeFor(nib, fracX, fracY);
        let level: FillLevel | undefined;
        if (opts?.first && (nib.kind === 'height' || nib.kind === 'width')) {
          const existing = layer.cells[cellKey(x, y)];
          if (!existing || isBlankStyle(existing) || existing.ch === ' ' || existing.ch === '') level = 1;
        }
        const stamp = fillStamp(nib, x, y, fracX, fracY, edge, level);
        const left = Math.max(0, stamp.rect.x);
        const top = Math.max(0, stamp.rect.y);
        const right = Math.min(canvas.cols, stamp.rect.x + stamp.rect.w);
        const bottom = Math.min(canvas.rows, stamp.rect.y + stamp.rect.h);
        if (right <= left || bottom <= top) return;
        for (let cy = top; cy < bottom; cy += 1) {
          for (let cx = left; cx < right; cx += 1) {
            const key = cellKey(cx, cy);
            const existing = layer.cells[key];
            let glyph = stamp.glyph;
            let inverse = stamp.inverse;
            if (nib.kind === 'quadrant') {
              const merged = mergeQuadrantGlyph(existing?.ch, stamp.glyph, existing?.inverse === true);
              glyph = merged.glyph;
              inverse = merged.inverse;
            }
            const next: CellStyle = { ch: glyph };
            if (pen.color) next.fg = pen.color;
            if (inverse) next.inverse = true;
            layer.cells[key] = next;
          }
        }
        mark({ x: left, y: top, w: right - left, h: bottom - top });
        return;
      }
      if (mode === 'shade') {
        const pen = opts?.shade ?? get().shadePen;
        const area = brushRectInCanvas(get().brushSize, x, y, canvas.cols, canvas.rows);
        if (area.w <= 0 || area.h <= 0) return;
        // 阴影笔与填充一样整格替换：只留字符与一个前景色，不带走旧格的 bg 与属性
        for (let cy = area.y; cy < area.y + area.h; cy += 1) {
          for (let cx = area.x; cx < area.x + area.w; cx += 1) {
            const next: CellStyle = { ch: pen.glyph };
            if (pen.color) next.fg = pen.color;
            layer.cells[cellKey(cx, cy)] = next;
          }
        }
        mark(area);
        return;
      }
      const brush = get().brush;
      const area = brushRectInCanvas(get().brushSize, x, y, canvas.cols, canvas.rows);
      if (area.w <= 0 || area.h <= 0) return;
      const attrs = attrsOf(brush);
      // 非实心块按 N×N 方笔整格写；字符槽不设时只写属性，保留原字符
      if (brush.ch !== '█') {
        for (let cy = area.y; cy < area.y + area.h; cy += 1) {
          for (let cx = area.x; cx < area.x + area.w; cx += 1) {
            const key = cellKey(cx, cy);
            const next = applyStyle(layer.cells[key] ?? {}, brush);
            if (!isBlankStyle(next)) layer.cells[key] = next;
            else delete layer.cells[key];
          }
        }
        get().recordStyleSoon('brush', () => attrs);
        mark(area);
        return;
      }
      for (let cy = area.y; cy < area.y + area.h; cy += 1) {
        for (let cx = area.x; cx < area.x + area.w; cx += 1) {
          const key = cellKey(cx, cy);
          const base = layer.cells[key] ?? {};
          const next: CellStyle = { ...applyStyle(base, attrs), ch: '█' };
          if (!isBlankStyle(next)) layer.cells[key] = next;
          else delete layer.cells[key];
        }
      }
      get().recordStyleSoon('brush', () => attrs);
      mark(area);
    },

    eraseCell: (x, y, mode) => {
      const canvas = activeCanvasOf(get().project);
      const layer = activeLayerOf(get().project, get().activeLayerId);
      if (!layer || layer.type !== 'raster') {
        setStatus('橡皮只作用于栅格图层');
        return;
      }
      if (isLocked(canvas, layer.id)) return;
      const key = cellKey(x, y);
      if ((mode ?? get().eraserMode) === 'delete') {
        if (!layer.cells[key]) return;
        delete layer.cells[key];
      } else {
        layer.cells[key] = clearStyle();
      }
      mark({ x, y, w: 1, h: 1 });
    },

    pickCell: (x, y) => {
      const { project, pickFields } = get();
      const canvas = activeCanvasOf(project);
      const cell = compositeCanvas(canvas, canvas.fontSize)[y]?.[x];
      if (!cell) return;
      const mode = get().penMode;
      if (mode === 'fill' || mode === 'shade') {
        // 反向填充格的填充色写在 fg、求值后才落到 bg；普通反向格则取 bg
        const fillSlot = cell.inverse === true && isFillComplementGlyph(cell.ch) ? cell.fg : cell.inverse ? cell.bg : cell.fg;
        const color = typeof fillSlot === 'object' && fillSlot ? plainColorRef(fillSlot as ColorRef) : undefined;
        if (mode === 'shade') {
          const glyph = isShadeGlyph(cell.ch) ? cell.ch : undefined;
          set((s) => {
            const shadePen = { ...s.shadePen };
            if (color) shadePen.color = color;
            else delete shadePen.color;
            if (glyph) shadePen.glyph = glyph;
            return { shadePen };
          });
          setStatus(glyph ? '已拾取阴影' : color ? '已拾取阴影色' : '已拾取主题色');
          return;
        }
        set((s) => {
          const fillPen = { ...s.fillPen };
          if (color) fillPen.color = color;
          else delete fillPen.color;
          return { fillPen };
        });
        setStatus(color ? '已拾取填充色' : '已拾取主题色');
        return;
      }
      const patch: CellStyle = { presetId: undefined };
      let count = 0;
      let styleChanged = false;
      for (const field of STYLE_FIELDS) {
        if (!pickFields[field]) continue;
        const value = (cell as Record<string, unknown>)[field];
        (patch as Record<string, unknown>)[field] = field === 'fg' || field === 'bg' || field === 'underlineColor'
          ? typeof value === 'object' && value ? plainColorRef(value as ColorRef) : value ?? CLEAR_VALUES[field]
          : value ?? CLEAR_VALUES[field];
        count += 1;
        if (field !== 'ch') styleChanged = true;
      }
      // 吸管拾取的是格子内容，不再代表之前选中的预设；吸取到的整份样式与颜色断开引用，未吸取的字段保留
      if (!styleChanged) delete patch.presetId;
      set({ brush: applyStyle(get().brush, patch) });
      setStatus(`已拾取 ${count} 项属性`);
    },

    deleteRegionContent: () => {
      const region = get().region;
      if (!region) return;
      const canvas = activeCanvasOf(get().project);
      const layer = activeLayerOf(get().project, get().activeLayerId);
      if (!layer || layer.type !== 'raster') {
        setStatus('请先选中一个栅格图层');
        return;
      }
      if (isLocked(canvas, layer.id)) return;
      get().begin();
      for (let y = region.y; y < region.y + region.h; y += 1) {
        for (let x = region.x; x < region.x + region.w; x += 1) {
          delete layer.cells[cellKey(x, y)];
        }
      }
      get().commit();
      mark();
      setStatus('已删除选区内容');
    },

    patchRegionStyle: (patch) => {
      const region = get().region;
      if (!region) return;
      const canvas = activeCanvasOf(get().project);
      const layer = activeLayerOf(get().project, get().activeLayerId);
      if (!layer || layer.type !== 'raster') {
        setStatus('选区样式只写主选栅格图层');
        return;
      }
      if (isLocked(canvas, layer.id)) {
        setStatus('图层已锁定');
        return;
      }
      get().begin();
      for (let y = region.y; y < region.y + region.h; y += 1) {
        for (let x = region.x; x < region.x + region.w; x += 1) {
          const key = cellKey(x, y);
          const next = applyStyle(layer.cells[key] ?? {}, patch);
          if (!isBlankStyle(next)) layer.cells[key] = next;
          else delete layer.cells[key];
        }
      }
      const layerId = layer.id;
      const area = { ...region };
      get().recordStyleSoon('region', () => {
        const currentRegion = get().region;
        if (!currentRegion
          || currentRegion.x !== area.x || currentRegion.y !== area.y
          || currentRegion.w !== area.w || currentRegion.h !== area.h) return null;
        const current = findLayer(activeCanvasOf(get().project).layers, layerId);
        if (!current || current.type !== 'raster') return null;
        const aggregate = aggregateRegionStyle(current, area);
        if ([...aggregate.mixed].some((field) => field !== 'ch')) return null;
        return attrsOf(aggregate.value);
      });
      mark();
      scheduleCommit();
    },

    applyRegionDrag: (layerId, baseCells, region, dx, dy) => {
      const canvas = activeCanvasOf(get().project);
      const layer = findLayer(canvas.layers, layerId);
      if (!layer || layer.type !== 'raster' || isLocked(canvas, layerId)) return;
      const moveX = clamp(dx, -region.x, canvas.cols - region.x - region.w);
      const moveY = clamp(dy, -region.y, canvas.rows - region.y - region.h);
      const moved = { x: region.x + moveX, y: region.y + moveY, w: region.w, h: region.h };
      // 只复制条目：格子样式对象不会被原地改写，深拷贝整张映射纯属浪费
      const next: Record<string, CellStyle> = { ...baseCells };
      for (let y = region.y; y < region.y + region.h; y += 1) {
        for (let x = region.x; x < region.x + region.w; x += 1) {
          delete next[cellKey(x, y)];
        }
      }
      for (let y = moved.y; y < moved.y + moved.h; y += 1) {
        for (let x = moved.x; x < moved.x + moved.w; x += 1) {
          delete next[cellKey(x, y)];
        }
      }
      for (let y = region.y; y < region.y + region.h; y += 1) {
        for (let x = region.x; x < region.x + region.w; x += 1) {
          const cell = baseCells[cellKey(x, y)];
          if (cell && !isBlankStyle(cell)) next[cellKey(x + moveX, y + moveY)] = cell;
        }
      }
      layer.cells = next;
      set({ region: moved });
      mark(unionRect([region, moved]) ?? moved);
    },
  };
};
