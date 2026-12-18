import type { CanvasDoc, Rect, RowBand } from '../../../types';
import { compositeCanvas } from '../../../core/composite';
import { renderCanvasToCanvas } from '../../../core/export';
import { clamp, metricsFor } from '../../../core/geometry';
import { themeOf } from '../../../themes';
import { gridFromCells, type ResolvedCell } from '../../../term/buffer';
import { activeCanvasOf } from '../../store/selectors';
import { DesignError, requireCanvas } from '../core';
import { defineMethod } from '../define';
import { previewSchema } from '../schema';
import { LIMITS } from '../types';
import type { PreviewResult } from '../types';

interface Range {
  x0: number;
  x1: number;
  y0: number;
  y1: number;
}

const rangeOf = (canvas: CanvasDoc, rect?: Rect): Range => {
  if (!rect) return { x0: 0, x1: canvas.cols, y0: 0, y1: canvas.rows };
  if (rect.w < 0 || rect.h < 0) {
    throw new DesignError('invalid-argument', '矩形宽高不能为负');
  }
  return {
    x0: clamp(rect.x, 0, canvas.cols),
    x1: clamp(rect.x + rect.w, 0, canvas.cols),
    y0: clamp(rect.y, 0, canvas.rows),
    y1: clamp(rect.y + rect.h, 0, canvas.rows),
  };
};

const rulerLine = (range: Range): string => {
  const width = Math.max(0, range.x1 - range.x0);
  const chars = new Array<string>(width).fill(' ');
  const start = Math.ceil(range.x0 / 10) * 10;
  for (let x = start; x < range.x1; x += 10) {
    const label = String(x);
    for (let i = 0; i < label.length; i += 1) {
      const offset = x - range.x0 + i;
      if (offset >= width) break;
      chars[offset] = label[i];
    }
  }
  return chars.join('');
};

const textOf = (canvas: CanvasDoc, grid: ReturnType<typeof gridFromCells>, range: Range, ruler: boolean) => {
  const gutter = String(Math.max(0, canvas.rows - 1)).length;
  const lines: string[] = [];
  if (ruler) lines.push(`${' '.repeat(gutter + 1)}${rulerLine(range)}`);
  for (let y = range.y0; y < range.y1; y += 1) {
    let line = '';
    for (let x = range.x0; x < range.x1; x += 1) {
      const cell = grid.cells[y * canvas.cols + x];
      if (cell?.cont) {
        if (x === range.x0) line += ' ';
        continue;
      }
      line += cell?.ch || ' ';
    }
    if (ruler) lines.push(`${String(y).padStart(gutter, ' ')} ${line}`);
    else lines.push(line);
  }
  return lines.join('\n');
};

const styleLabel = (cell: ResolvedCell): string => {
  const parts = [`fg=${cell.fg}`];
  if (cell.bg) parts.push(`bg=${cell.bg}`);
  if (cell.bold) parts.push('bold');
  if (cell.dim) parts.push('dim');
  if (cell.italic) parts.push('italic');
  if (cell.conceal) parts.push('conceal');
  if (cell.strikethrough) parts.push('strike');
  if (cell.overline) parts.push('overline');
  if (cell.underline !== 'none') parts.push(`underline=${cell.underline}`);
  if (cell.box !== 'none') parts.push(`box=${cell.box}`);
  if (cell.blink !== 'none') parts.push(`blink=${cell.blink}`);
  if (cell.script !== 'none') parts.push(`script=${cell.script}`);
  return parts.join(' ');
};

const runsOf = (
  canvas: CanvasDoc,
  grid: ReturnType<typeof gridFromCells>,
  range: Range,
  maxChars: number,
): { runs: string[]; truncated: boolean } => {
  const runs: string[] = [];
  let used = 0;
  for (let y = range.y0; y < range.y1; y += 1) {
    let start = -1;
    let end = -1;
    let label = '';
    const flush = () => {
      if (start < 0) return;
      runs.push(`r${y}: x=${start}..${end} ${label}`);
      used += runs[runs.length - 1].length + 1;
    };
    for (let x = range.x0; x < range.x1; x += 1) {
      const cell = grid.cells[y * canvas.cols + x];
      if (!cell) {
        flush();
        start = -1;
        continue;
      }
      if (cell.cont) {
        if (start >= 0) end = x;
        continue;
      }
      if (!cell.hasData && cell.ch === '') {
        flush();
        start = -1;
        continue;
      }
      const next = styleLabel(cell);
      if (start >= 0 && next === label && x === end + 1) {
        end = x;
        continue;
      }
      flush();
      if (used >= maxChars) {
        return { runs, truncated: true };
      }
      start = x;
      end = x;
      label = next;
    }
    flush();
    if (used >= maxChars) {
      return { runs, truncated: true };
    }
  }
  return { runs, truncated: false };
};

/** data URL 只留 base64 载荷，mime 由调用方单独传递 */
const pngBase64Of = (dataUrl: string): string => {
  const comma = dataUrl.indexOf(',');
  return comma >= 0 ? dataUrl.slice(comma + 1) : dataUrl;
};

const base64BytesOf = (base64: string): number => {
  const padding = base64.endsWith('==') ? 2 : base64.endsWith('=') ? 1 : 0;
  return Math.floor((base64.length * 3) / 4) - padding;
};

export const previewMethods = [
  defineMethod(
    'canvas.preview',
    '渲染画布为字符网格；可选列标尺、行号与颜色区间，用于检查版面',
    previewSchema,
    async (ctx, input): Promise<PreviewResult> => {
      const project = ctx.project();
      const canvas = requireCanvas(project, input.canvasId ?? activeCanvasOf(project).id);
      const options = input.options ?? {};
      const maxChars = options.maxChars ?? LIMITS.previewChars;
      const ruler = options.ruler ?? true;
      const range = rangeOf(canvas, options.rect);
      const band: RowBand = { y: range.y0, h: Math.max(0, range.y1 - range.y0) };
      const cells = compositeCanvas(canvas, canvas.fontSize, { band });
      const grid = gridFromCells(
        cells,
        canvas.cols,
        canvas.rows,
        themeOf(canvas),
        metricsFor(canvas.fontSize),
        band,
      );
      const raw = textOf(canvas, grid, range, ruler);
      let truncated = false;
      let clipped = raw;
      if (clipped.length > maxChars) {
        clipped = clipped.slice(0, maxChars);
        truncated = true;
      }
      const result: PreviewResult = {
        canvasId: canvas.id,
        cols: canvas.cols,
        rows: canvas.rows,
        text: clipped,
        truncated,
      };
      if (options.image) {
        const host = ctx.host;
        if (!host.writeImage) {
          throw new DesignError('internal', '宿主未提供图片写入，无法生成预览图');
        }
        const scale = options.scale ?? 1;
        const metrics = metricsFor(canvas.fontSize);
        const width = Math.round(canvas.cols * metrics.cellW * scale);
        const height = Math.round(canvas.rows * metrics.cellH * scale);
        if (width * height > LIMITS.previewImagePixels) {
          throw new DesignError(
            'limit-exceeded',
            `图片预览最多 ${LIMITS.previewImagePixels} 像素，当前 ${width}×${height}，请降低 scale`,
          );
        }
        const rendered = renderCanvasToCanvas(
          canvas,
          themeOf(canvas),
          canvas.fontSize,
          scale,
          options.transparent ?? false,
          options.scanlines ?? false,
        );
        const base64 = pngBase64Of(rendered.toDataURL('image/png'));
        const bytes = base64BytesOf(base64);
        if (bytes > LIMITS.previewImageBytes) {
          throw new DesignError(
            'limit-exceeded',
            `图片 ${bytes} 字节，上限 ${LIMITS.previewImageBytes} 字节，请降低 scale`,
          );
        }
        const written = await host.writeImage({
          canvasId: canvas.id,
          base64,
          mime: 'image/png',
          width: rendered.width,
          height: rendered.height,
          scale,
        });
        result.image = {
          name: written.name,
          width: rendered.width,
          height: rendered.height,
          scale,
          bytes: written.bytes,
        };
      }
      if (options.styles === 'runs') {
        const runs = runsOf(canvas, grid, range, maxChars);
        result.styles = runs.runs;
        if (runs.truncated) result.truncated = true;
      }
      return result;
    },
  ),
];
