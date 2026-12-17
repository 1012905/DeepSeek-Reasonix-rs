import type { Brush, FillPen, LineKind, LinePoint, PenMode, ProjectDoc, Rect, RowBand, ShadePen } from '../../types';
import type { Theme } from '../../themes';
import { resolveColor } from '../../themes';
import { compositeCanvas, fullBand } from '../../core/composite';
import { clamp, metricsFor } from '../../core/geometry';
import { gridFromCells } from '../../term/buffer';
import { renderTerminal } from '../../term/renderer';
import { drawSpecialGlyph } from '../../term/glyphs';
import { fontString, type TerminalMetrics } from '../../term/metrics';
import type { HandlePoint, MoveHandlePoint } from '../model/handles';
import { handlePixel, HANDLE_SIZE, MOVE_HANDLE_SIZE } from '../model/handles';
import { brushRectInCanvas, type BrushSize } from '../model/brush';
import { edgeFor, fillStamp, type FillEdge, type FillLevel } from '../model/fillPen';

export interface EditorRenderOptions {
  zoom: number;
  dpr: number;
  showGrid: boolean;
  scanlines: boolean;
  markEmpty: boolean;
  // 只重画这几行（横向整行），缺省整幅
  band?: RowBand;
}

export const renderEditorCanvas = (
  canvasEl: HTMLCanvasElement,
  project: ProjectDoc,
  canvasId: string,
  theme: Theme,
  opts: EditorRenderOptions,
): TerminalMetrics => {
  const canvas = project.canvases.find((c) => c.id === canvasId) ?? project.canvases[0];
  const metrics = metricsFor(canvas.fontSize);
  const band = opts.band ?? fullBand(canvas);
  const cells = compositeCanvas(canvas, canvas.fontSize, { band });
  const grid = gridFromCells(cells, canvas.cols, canvas.rows, theme, metrics, band);
  renderTerminal(canvasEl, grid, {
    theme,
    metrics,
    zoom: opts.zoom,
    dpr: opts.dpr,
    showGrid: opts.showGrid,
    scanlines: opts.scanlines,
    markEmpty: opts.markEmpty,
  });
  return metrics;
};

export interface OverlaySelection {
  rects: Rect[];
  union: Rect | null;
  handles: HandlePoint[] | null;
  moveHandle: MoveHandlePoint | null;
  label: string | null;
  multi: boolean;
}

export interface LinePreview {
  kind: LineKind;
  points: LinePoint[];
  cursor: LinePoint | null;
}

export type OverlayPreview =
  | { mode: 'shape' | 'marquee' | 'region'; rect: Rect; count?: number }
  | { mode: 'line'; line: LinePreview };

export interface OverlayOptions {
  cols: number;
  rows: number;
  metrics: TerminalMetrics;
  theme: Theme;
  zoom: number;
  dpr: number;
  brush: Brush;
  brushSize: BrushSize;
  penMode: PenMode;
  fillPen: FillPen;
  shadePen: ShadePen;
  tool: string;
  region: Rect | null;
  preview: OverlayPreview | null;
  hover: { x: number; y: number } | null;
  hoverFrac: { fx: number; fy: number } | null;
  hoverEdge: FillEdge | null;
  hoverLevel: FillLevel | null;
  hoverFirst: boolean;
  hoverEmpty: boolean;
  phase: number;
  ghost: boolean;
  selection: OverlaySelection;
  hoverRect: Rect | null;
}

const ACCENT = '#2d8cf0';
const HOVER_ACCENT = 'rgba(45, 140, 240, 0.55)';

const chipFont = '10px "Segoe UI", "Microsoft YaHei UI", sans-serif';

const pxRect = (rect: Rect, cellW: number, cellH: number, zoom: number) => ({
  x: rect.x * cellW * zoom,
  y: rect.y * cellH * zoom,
  w: rect.w * cellW * zoom,
  h: rect.h * cellH * zoom,
});

// 悬停预览共用：缩放后的终端度量与落格框，填充 / 阴影 / 自定义三条分支同源
const scaledMetrics = (metrics: TerminalMetrics, zoom: number): TerminalMetrics => ({
  ...metrics,
  fontSize: metrics.fontSize * zoom,
  cellW: metrics.cellW * zoom,
  cellH: metrics.cellH * zoom,
  baseline: metrics.baseline * zoom,
  ascent: metrics.ascent * zoom,
  descent: metrics.descent * zoom,
});

const strokeBrushFrame = (
  ctx: CanvasRenderingContext2D,
  area: Rect,
  cellW: number,
  cellH: number,
  zoom: number,
) => {
  if (area.w <= 0 || area.h <= 0) return;
  ctx.strokeStyle = 'rgba(255, 255, 255, 0.28)';
  ctx.lineWidth = 1;
  ctx.strokeRect(
    area.x * cellW * zoom + 0.5,
    area.y * cellH * zoom + 0.5,
    area.w * cellW * zoom - 1,
    area.h * cellH * zoom - 1,
  );
};

const drawChip = (
  ctx: CanvasRenderingContext2D,
  text: string,
  x: number,
  y: number,
  cssW: number,
  cssH: number,
) => {
  ctx.font = chipFont;
  const width = ctx.measureText(text).width + 10;
  const height = 17;
  const left = clamp(x, 2, Math.max(2, cssW - width - 2));
  const top = clamp(y, 2, Math.max(2, cssH - height - 2));
  ctx.fillStyle = 'rgba(22, 98, 173, 0.96)';
  ctx.fillRect(Math.round(left), Math.round(top), width, height);
  ctx.fillStyle = '#ffffff';
  ctx.textBaseline = 'alphabetic';
  ctx.fillText(text, Math.round(left) + 5, Math.round(top) + 12);
};

const drawFrame = (
  ctx: CanvasRenderingContext2D,
  rect: { x: number; y: number; w: number; h: number },
  color: string,
  dash: number[] | null,
  offset = 0,
) => {
  ctx.save();
  ctx.strokeStyle = color;
  ctx.lineWidth = 1;
  ctx.setLineDash(dash ?? []);
  ctx.lineDashOffset = offset;
  ctx.strokeRect(
    Math.round(rect.x) + 0.5,
    Math.round(rect.y) + 0.5,
    Math.max(0, Math.round(rect.w) - 1),
    Math.max(0, Math.round(rect.h) - 1),
  );
  ctx.restore();
};

const drawHandles = (
  ctx: CanvasRenderingContext2D,
  handles: HandlePoint[],
  cellW: number,
  cellH: number,
  zoom: number,
  cssW: number,
  cssH: number,
) => {
  const half = HANDLE_SIZE / 2;
  ctx.save();
  ctx.fillStyle = '#ffffff';
  ctx.strokeStyle = ACCENT;
  ctx.lineWidth = 1;
  for (const handle of handles) {
    const point = handlePixel(handle, cellW, cellH, zoom, cssW, cssH);
    const x = Math.round(point.x);
    const y = Math.round(point.y);
    ctx.fillRect(x - half, y - half, HANDLE_SIZE, HANDLE_SIZE);
    ctx.strokeRect(x - half + 0.5, y - half + 0.5, HANDLE_SIZE - 1, HANDLE_SIZE - 1);
  }
  ctx.restore();
};

const drawMoveHandle = (
  ctx: CanvasRenderingContext2D,
  rect: { x: number; y: number; w: number; h: number },
  handle: MoveHandlePoint,
) => {
  const half = MOVE_HANDLE_SIZE / 2;
  const x = Math.round(handle.x);
  const y = Math.round(handle.y);
  const edge = Math.round(handle.side === 'below' ? rect.y + rect.h : rect.y);
  const tip = handle.side === 'below' ? y - half : y + half;
  ctx.save();
  ctx.strokeStyle = 'rgba(45, 140, 240, 0.8)';
  ctx.lineWidth = 1.5;
  ctx.beginPath();
  ctx.moveTo(x, edge);
  ctx.lineTo(x, tip);
  ctx.stroke();

  // 仿 PPT 的四向手柄：四枚空心箭头，中心留一方形缺口
  const inner = 4;
  const stem = 2.5;
  const headW = 5.5;
  const headBase = half - 6;
  const arrows: [number, number][][] = [
    [
      [x, y - half],
      [x - headW, y - headBase],
      [x - stem, y - headBase],
      [x - stem, y - inner],
      [x + stem, y - inner],
      [x + stem, y - headBase],
      [x + headW, y - headBase],
    ],
    [
      [x, y + half],
      [x - headW, y + headBase],
      [x - stem, y + headBase],
      [x - stem, y + inner],
      [x + stem, y + inner],
      [x + stem, y + headBase],
      [x + headW, y + headBase],
    ],
    [
      [x - half, y],
      [x - headBase, y - headW],
      [x - headBase, y - stem],
      [x - inner, y - stem],
      [x - inner, y + stem],
      [x - headBase, y + stem],
      [x - headBase, y + headW],
    ],
    [
      [x + half, y],
      [x + headBase, y - headW],
      [x + headBase, y - stem],
      [x + inner, y - stem],
      [x + inner, y + stem],
      [x + headBase, y + stem],
      [x + headBase, y + headW],
    ],
  ];
  ctx.fillStyle = '#ffffff';
  ctx.strokeStyle = ACCENT;
  ctx.lineWidth = 1.5;
  ctx.lineJoin = 'round';
  for (const points of arrows) {
    ctx.beginPath();
    ctx.moveTo(points[0][0], points[0][1]);
    for (let i = 1; i < points.length; i += 1) {
      ctx.lineTo(points[i][0], points[i][1]);
    }
    ctx.closePath();
    ctx.fill();
    ctx.stroke();
  }
  ctx.restore();
};

const linePointPx = (point: LinePoint, cellW: number, cellH: number, zoom: number) => ({
  x: (point.x + 0.5) * cellW * zoom,
  y: (point.y + 0.5) * cellH * zoom,
});

const drawLineDot = (ctx: CanvasRenderingContext2D, point: { x: number; y: number }, size = 4) => {
  ctx.fillStyle = ACCENT;
  ctx.fillRect(Math.round(point.x) - size / 2, Math.round(point.y) - size / 2, size, size);
};

const sameLinePoint = (a: LinePoint, b: LinePoint | null) => Boolean(b && a.x === b.x && a.y === b.y);

// 线预览：拖拽 / 折线 / 贝塞尔都用格心连线；贝塞尔控制柄只连起点，终点跟随指针
const drawLinePreview = (
  ctx: CanvasRenderingContext2D,
  preview: LinePreview,
  cellW: number,
  cellH: number,
  zoom: number,
) => {
  const points = preview.points.map((point) => linePointPx(point, cellW, cellH, zoom));
  const cursor = preview.cursor ? linePointPx(preview.cursor, cellW, cellH, zoom) : null;
  ctx.save();
  ctx.strokeStyle = ACCENT;
  ctx.lineWidth = 1.5;

  if (preview.kind === 'bezier') {
    const start = points[0] ?? null;
    const control = points[1] ?? null;
    const end = points[2] ?? (
      points.length >= 2 && cursor && !sameLinePoint(preview.points[1], preview.cursor) ? cursor : null
    );
    if (start && control) {
      ctx.save();
      ctx.setLineDash([4, 3]);
      ctx.strokeStyle = 'rgba(45, 140, 240, 0.62)';
      ctx.beginPath();
      ctx.moveTo(start.x, start.y);
      ctx.lineTo(control.x, control.y);
      ctx.stroke();
      ctx.restore();
    }
    if (start && control && end) {
      ctx.beginPath();
      ctx.moveTo(start.x, start.y);
      for (let i = 1; i <= 32; i += 1) {
        const t = i / 32;
        const mt = 1 - t;
        ctx.lineTo(
          mt * mt * start.x + 2 * mt * t * control.x + t * t * end.x,
          mt * mt * start.y + 2 * mt * t * control.y + t * t * end.y,
        );
      }
      ctx.stroke();
    }
    for (const point of points) drawLineDot(ctx, point);
    if (control) drawLineDot(ctx, control, 5);
    if (cursor) drawLineDot(ctx, cursor);
    ctx.restore();
    return;
  }

  const path = [...points];
  const last = preview.points[preview.points.length - 1];
  if (cursor && preview.cursor && (!last || !sameLinePoint(last, preview.cursor))) path.push(cursor);
  if (path.length >= 2) {
    ctx.beginPath();
    ctx.moveTo(path[0].x, path[0].y);
    for (let i = 1; i < path.length; i += 1) ctx.lineTo(path[i].x, path[i].y);
    ctx.stroke();
  }
  for (const point of path) drawLineDot(ctx, point);
  ctx.restore();
};

export const paintOverlay = (canvas: HTMLCanvasElement, o: OverlayOptions) => {
  const { cols, rows, metrics, zoom, dpr } = o;
  const cellW = metrics.cellW;
  const cellH = metrics.cellH;
  const cssW = cols * cellW * zoom;
  const cssH = rows * cellH * zoom;
  // 赋值会重建位图：尺寸没变就不动，覆盖层整幅重画不受影响，只省一次分配
  const width = Math.round(cssW * dpr);
  const height = Math.round(cssH * dpr);
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  canvas.style.width = `${cssW}px`;
  canvas.style.height = `${cssH}px`;

  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.clearRect(0, 0, cssW, cssH);
  ctx.textBaseline = 'alphabetic';
  ctx.textAlign = 'left';

  if (o.preview) {
    if (o.preview.mode === 'line') {
      drawLinePreview(ctx, o.preview.line, cellW, cellH, zoom);
    } else {
      const rect = pxRect(o.preview.rect, cellW, cellH, zoom);
      ctx.fillStyle = 'rgba(45, 140, 240, 0.10)';
      ctx.fillRect(rect.x, rect.y, rect.w, rect.h);
      drawFrame(ctx, rect, ACCENT, o.preview.mode === 'shape' ? [4, 3] : [5, 4], -o.phase);
      const label = o.preview.mode === 'marquee'
        ? `${o.preview.count ?? 0} 个对象`
        : `${o.preview.rect.w} × ${o.preview.rect.h}`;
      drawChip(ctx, label, rect.x, rect.y + rect.h + 4, cssW, cssH);
    }
  }

  if (o.region) {
    const rect = pxRect(o.region, cellW, cellH, zoom);
    ctx.fillStyle = 'rgba(45, 140, 240, 0.09)';
    ctx.fillRect(rect.x, rect.y, rect.w, rect.h);
    drawFrame(ctx, rect, ACCENT, [5, 4], -o.phase);
    drawChip(ctx, `选区 ${o.region.w} × ${o.region.h}`, rect.x, rect.y + rect.h + 4, cssW, cssH);
  }

  if (o.selection.rects.length) {
    if (o.selection.multi) {
      for (const item of o.selection.rects) {
        drawFrame(ctx, pxRect(item, cellW, cellH, zoom), 'rgba(45, 140, 240, 0.5)', null);
      }
    }
    if (o.selection.union) {
      const rect = pxRect(o.selection.union, cellW, cellH, zoom);
      drawFrame(ctx, rect, ACCENT, [4, 3]);
      if (o.selection.handles) drawHandles(ctx, o.selection.handles, cellW, cellH, zoom, cssW, cssH);
      if (o.selection.moveHandle) drawMoveHandle(ctx, rect, o.selection.moveHandle);
      if (o.selection.label) {
        // 手柄在下方时优先把尺寸标签挪到框上方；顶部放不下就留在下方，让开竖线
        const labelAbove = o.selection.moveHandle?.side === 'below' && rect.y > 21;
        const labelY = labelAbove ? rect.y - 21 : rect.y + rect.h + 4;
        drawChip(ctx, o.selection.label, rect.x, labelY, cssW, cssH);
      }
    }
  }

  if (o.hoverRect) {
    drawFrame(ctx, pxRect(o.hoverRect, cellW, cellH, zoom), HOVER_ACCENT, null);
  }

  const hoverTools = new Set(['pencil', 'eraser', 'picker', 'shape', 'line', 'text', 'region']);
  if (o.hover && hoverTools.has(o.tool)) {
    const { x, y } = o.hover;
    if (x >= 0 && y >= 0 && x < cols && y < rows) {
      if (o.tool === 'pencil' && o.penMode === 'fill') {
        const frac = o.hoverFrac ?? { fx: 0.5, fy: 0.5 };
        const nib = o.fillPen.nib;
        const edge = o.hoverEdge ?? edgeFor(nib, frac.fx, frac.fy);
        const level = o.hoverLevel ?? (
          o.hoverFirst && o.hoverEmpty && (nib.kind === 'height' || nib.kind === 'width')
            ? 1 as FillLevel
            : undefined
        );
        const stamp = fillStamp(nib, x, y, frac.fx, frac.fy, edge, level);
        const left = Math.max(0, stamp.rect.x);
        const top = Math.max(0, stamp.rect.y);
        const right = Math.min(cols, stamp.rect.x + stamp.rect.w);
        const bottom = Math.min(rows, stamp.rect.y + stamp.rect.h);
        strokeBrushFrame(ctx, { x: left, y: top, w: right - left, h: bottom - top }, cellW, cellH, zoom);
        if (o.ghost) {
          const color = resolveColor(o.fillPen.color, o.theme, o.theme.fg) ?? o.theme.fg;
          const px = left * cellW * zoom;
          const py = top * cellH * zoom;
          const pw = (right - left) * cellW * zoom;
          const ph = (bottom - top) * cellH * zoom;
          ctx.save();
          ctx.globalAlpha = 0.42;
          if (nib.kind === 'square') {
            ctx.fillStyle = color;
            for (let cy = top; cy < bottom; cy += 1) {
              for (let cx = left; cx < right; cx += 1) {
                ctx.fillRect(cx * cellW * zoom, cy * cellH * zoom, cellW * zoom, cellH * zoom);
              }
            }
          } else {
            // 反向先铺满填充色，再用补字形把实区回落主题底色，和真实求值一致
            if (stamp.inverse) {
              ctx.fillStyle = color;
              ctx.fillRect(px, py, pw, ph);
            }
            const glyphColor = stamp.inverse ? o.theme.bg : color;
            const drawn = drawSpecialGlyph(ctx, stamp.glyph, px, py, pw, ph, glyphColor);
            if (!drawn) {
              const scaled = scaledMetrics(metrics, zoom);
              ctx.font = fontString(scaled, false, false, false);
              ctx.fillStyle = glyphColor;
              ctx.fillText(stamp.glyph, px, py + scaled.baseline);
            }
          }
          ctx.restore();
        }
      } else if (o.tool === 'pencil' && o.penMode === 'shade') {
        // 阴影笔同样按方笔边长画落格框；四种阴影字都由 drawSpecialGlyph 覆盖
        const area = brushRectInCanvas(o.brushSize, x, y, cols, rows);
        strokeBrushFrame(ctx, area, cellW, cellH, zoom);
        if (o.ghost) {
          const color = resolveColor(o.shadePen.color, o.theme, o.theme.fg) ?? o.theme.fg;
          ctx.globalAlpha = 0.42;
          for (let cy = area.y; cy < area.y + area.h; cy += 1) {
            for (let cx = area.x; cx < area.x + area.w; cx += 1) {
              drawSpecialGlyph(ctx, o.shadePen.glyph, cx * cellW * zoom, cy * cellH * zoom, cellW * zoom, cellH * zoom, color);
            }
          }
          ctx.globalAlpha = 1;
        }
      } else {
        // 自定义画笔按方笔边长画落格框；非画笔工具只框当前格
        const area = o.tool === 'pencil'
          ? brushRectInCanvas(o.brushSize, x, y, cols, rows)
          : brushRectInCanvas(1, x, y, cols, rows);
        strokeBrushFrame(ctx, area, cellW, cellH, zoom);
        // 画笔幽灵字：方笔覆盖整块，单格笔只落当前格
        if (o.ghost && o.brush.ch && o.tool === 'pencil') {
          const scaled = scaledMetrics(metrics, zoom);
          const color = resolveColor(o.brush.fg, o.theme, o.theme.fg) ?? o.theme.fg;
          ctx.globalAlpha = 0.42;
          for (let cy = area.y; cy < area.y + area.h; cy += 1) {
            for (let cx = area.x; cx < area.x + area.w; cx += 1) {
              const px = cx * cellW * zoom;
              const py = cy * cellH * zoom;
              const glyphDrawn = !drawSpecialGlyph(ctx, o.brush.ch, px, py, cellW * zoom, cellH * zoom, color);
              if (glyphDrawn) {
                ctx.font = fontString(scaled, o.brush.bold === true, o.brush.italic === true, o.brush.dim === true);
                ctx.fillStyle = color;
                ctx.fillText(o.brush.ch, px, py + scaled.baseline);
              }
            }
          }
          ctx.globalAlpha = 1;
        }
      }
    }
  }
};

const rulerFont = '9px "Segoe UI", "Microsoft YaHei UI", sans-serif';

export const paintTopRuler = (
  canvas: HTMLCanvasElement,
  cols: number,
  metrics: TerminalMetrics,
  zoom: number,
  dpr: number,
) => {
  const cellW = metrics.cellW;
  const w = cols * cellW * zoom;
  const h = 22;
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
  canvas.style.width = `${w}px`;
  canvas.style.height = `${h}px`;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#1c1c1c';
  ctx.fillRect(0, 0, w, h);
  ctx.fillStyle = '#333333';
  ctx.fillRect(0, h - 1, w, 1);

  ctx.font = rulerFont;
  ctx.textBaseline = 'alphabetic';
  for (let x = 0; x <= cols; x += 1) {
    const px = Math.round(x * cellW * zoom) + 0.5;
    const major = x % 10 === 0;
    const medium = x % 5 === 0;
    if (!major && !medium && cellW * zoom < 12) continue;
    ctx.strokeStyle = major ? '#5f5f5f' : '#3a3a3a';
    ctx.beginPath();
    ctx.moveTo(px, major ? 8 : medium ? 14 : 17);
    ctx.lineTo(px, h - 1);
    ctx.stroke();
    if (major) {
      ctx.fillStyle = '#8d8d8d';
      ctx.fillText(String(x), Math.round(x * cellW * zoom) + 3, 10);
    }
  }
};

export const paintLeftRuler = (
  canvas: HTMLCanvasElement,
  rows: number,
  metrics: TerminalMetrics,
  zoom: number,
  dpr: number,
) => {
  const cellH = metrics.cellH;
  const w = 22;
  const h = rows * cellH * zoom;
  canvas.width = Math.round(w * dpr);
  canvas.height = Math.round(h * dpr);
  canvas.style.width = `${w}px`;
  canvas.style.height = `${h}px`;
  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(dpr, 0, 0, dpr, 0, 0);
  ctx.fillStyle = '#1c1c1c';
  ctx.fillRect(0, 0, w, h);
  ctx.fillStyle = '#333333';
  ctx.fillRect(w - 1, 0, 1, h);

  ctx.font = rulerFont;
  ctx.textBaseline = 'alphabetic';
  for (let y = 0; y <= rows; y += 1) {
    const py = Math.round(y * cellH * zoom) + 0.5;
    const major = y % 10 === 0;
    if (!major && cellH * zoom < 14) continue;
    ctx.strokeStyle = major ? '#5f5f5f' : '#3a3a3a';
    ctx.beginPath();
    ctx.moveTo(major ? 14 : 18, py);
    ctx.lineTo(w - 1, py);
    ctx.stroke();
    if (major) {
      ctx.fillStyle = '#8d8d8d';
      ctx.fillText(String(y), 3, Math.round(y * cellH * zoom) + 10);
    }
  }
};
