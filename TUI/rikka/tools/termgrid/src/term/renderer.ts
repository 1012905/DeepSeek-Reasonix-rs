import type { Theme } from '../themes';
import type { Grid, ResolvedCell } from './buffer';
import { fontString, type TerminalMetrics } from './metrics';
import { drawSpecialGlyph } from './glyphs';

export interface RenderOptions {
  theme: Theme;
  metrics: TerminalMetrics;
  zoom?: number;
  dpr?: number;
  showGrid?: boolean;
  scanlines?: boolean;
  markEmpty?: boolean;
  customGlyphs?: boolean;
  transparent?: boolean;
}

// 把坐标吸附到设备像素；相邻格共用同一条吸附后的边，非整数缩放下不会拼出缝
const snap = (value: number, scale: number) => Math.round(value * scale) / scale;

const cellRect = (
  x: number,
  y: number,
  columns: number,
  cellW: number,
  cellH: number,
  scale: number,
) => {
  const left = snap(x * cellW, scale);
  const top = snap(y * cellH, scale);
  const right = snap((x + columns) * cellW, scale);
  const bottom = snap((y + 1) * cellH, scale);
  return { x: left, y: top, w: right - left, h: bottom - top };
};

// 1 单位线宽在设备像素上取整，至少 1px
const hairline = (scale: number) => Math.max(1, Math.round(scale)) / scale;

const drawUnderline = (
  ctx: CanvasRenderingContext2D,
  rect: { x: number; y: number; w: number; h: number },
  style: ResolvedCell['underline'],
  color: string,
  scale: number,
) => {
  if (style === 'none' || rect.w <= 0) return;
  ctx.fillStyle = color;
  const t = hairline(scale);
  const bottom = snap(rect.y + rect.h - 2, scale);
  if (style === 'single') {
    ctx.fillRect(rect.x, bottom, rect.w, t);
    return;
  }
  if (style === 'double') {
    ctx.fillRect(rect.x, snap(rect.y + rect.h - 4, scale), rect.w, t);
    ctx.fillRect(rect.x, bottom, rect.w, t);
    return;
  }
  if (style === 'dotted') {
    for (let i = 0; i < rect.w; i += 2) ctx.fillRect(snap(rect.x + i, scale), bottom, t, t);
    return;
  }
  if (style === 'dashed') {
    for (let i = 0; i < rect.w; i += 4) {
      ctx.fillRect(snap(rect.x + i, scale), bottom, Math.min(2, rect.w - i), t);
    }
    return;
  }
  ctx.strokeStyle = color;
  ctx.lineWidth = t;
  ctx.beginPath();
  for (let i = 0; i <= rect.w; i += 1) {
    const py = bottom + Math.sin((i / Math.max(1, rect.w)) * Math.PI * 4) * 1.2;
    if (i === 0) ctx.moveTo(rect.x + i, py);
    else ctx.lineTo(rect.x + i, py);
  }
  ctx.stroke();
};

const drawBox = (
  ctx: CanvasRenderingContext2D,
  rect: { x: number; y: number; w: number; h: number },
  mode: ResolvedCell['box'],
  color: string,
  scale: number,
) => {
  if (mode === 'none') return;
  const t = hairline(scale);
  ctx.strokeStyle = color;
  ctx.lineWidth = t;
  const strokeW = Math.max(0, rect.w - t);
  const strokeH = Math.max(0, rect.h - t);
  if (mode === 'encircled') {
    ctx.beginPath();
    ctx.roundRect(rect.x + t / 2, rect.y + t / 2, strokeW, strokeH, Math.min(rect.w, rect.h) * 0.35);
    ctx.stroke();
    return;
  }
  ctx.strokeRect(rect.x + t / 2, rect.y + t / 2, strokeW, strokeH);
};

export const renderTerminal = (
  canvas: HTMLCanvasElement,
  grid: Grid,
  opts: RenderOptions,
) => {
  const { theme, metrics } = opts;
  const band = grid.band;
  const zoom = opts.zoom ?? 1;
  const dpr = opts.dpr ?? (window.devicePixelRatio || 1);
  const scale = zoom * dpr;
  const cellW = metrics.cellW;
  const cellH = metrics.cellH;

  const width = Math.round(grid.cols * cellW * scale);
  const height = Math.round(grid.rows * cellH * scale);
  // 赋值会重建位图：尺寸没变就留着已有像素，局部重绘才有意义
  if (canvas.width !== width) canvas.width = width;
  if (canvas.height !== height) canvas.height = height;
  if (canvas.style) {
    canvas.style.width = `${grid.cols * cellW * zoom}px`;
    canvas.style.height = `${grid.rows * cellH * zoom}px`;
  }

  const ctx = canvas.getContext('2d');
  if (!ctx) return;
  ctx.setTransform(scale, 0, 0, scale, 0, 0);

  const cols = grid.cols;
  const y0 = Math.max(0, band.y);
  const y1 = Math.min(band.y + band.h, grid.rows);
  // 行带的边与逐格矩形用同一套吸附，非整数缩放下不会拼出缝
  const top = snap(y0 * cellH, scale);
  const right = snap(cols * cellW, scale);
  const bottom = snap(y1 * cellH, scale);
  ctx.clearRect(0, top, right, bottom - top);
  if (!opts.transparent) {
    ctx.fillStyle = theme.bg;
    ctx.fillRect(0, top, right, bottom - top);
  }

  if (opts.markEmpty) {
    const dot = Math.max(1, Math.round(cellW * 0.18 * scale)) / scale;
    ctx.fillStyle = 'rgba(45, 140, 240, 0.38)';
    for (let y = y0; y < y1; y += 1) {
      for (let x = 0; x < cols; x += 1) {
        const cell = grid.cells[y * grid.cols + x];
        if (!cell || cell.cont || cell.hasData) continue;
        const box = cellRect(x, y, 1, cellW, cellH, scale);
        ctx.fillRect(
          snap(box.x + (box.w - dot) / 2, scale),
          snap(box.y + (box.h - dot) / 2, scale),
          dot,
          dot,
        );
      }
    }
  }

  for (let y = y0; y < y1; y += 1) {
    for (let x = 0; x < cols; x += 1) {
      const cell = grid.cells[y * grid.cols + x];
      if (!cell) continue;
      if (cell.bg) {
        const box = cellRect(x, y, cell.w, cellW, cellH, scale);
        ctx.fillStyle = cell.bg;
        ctx.fillRect(box.x, box.y, box.w, box.h);
      }
    }
  }

  ctx.textBaseline = 'alphabetic';
  ctx.textAlign = 'left';

  for (let y = y0; y < y1; y += 1) {
    for (let x = 0; x < cols; x += 1) {
      const cell = grid.cells[y * grid.cols + x];
      if (!cell || cell.cont || cell.conceal || !cell.ch) continue;
      const fg = cell.fg;
      const box = cellRect(x, y, cell.w, cellW, cellH, scale);
      const shift = cell.script === 'super'
        ? -Math.round(cellH * 0.28)
        : cell.script === 'sub'
          ? Math.round(cellH * 0.16)
          : 0;

      ctx.font = fontString(metrics, cell.bold, cell.italic, cell.dim);
      ctx.fillStyle = fg;
      ctx.globalAlpha = cell.dim ? 0.62 : 1;

      const glyphDrawn = opts.customGlyphs !== false
        && drawSpecialGlyph(ctx, cell.ch, box.x, box.y, box.w, box.h, fg);
      if (!glyphDrawn) {
        ctx.fillText(cell.ch, box.x, snap(y * cellH + metrics.baseline + shift, scale));
      }
      ctx.globalAlpha = 1;

      if (cell.strikethrough) {
        ctx.fillStyle = fg;
        ctx.fillRect(box.x, snap(y * cellH + cellH * 0.55, scale), box.w, hairline(scale));
      }
      if (cell.overline) {
        ctx.fillStyle = fg;
        ctx.fillRect(box.x, snap(y * cellH + 1, scale), box.w, hairline(scale));
      }
      if (cell.underline !== 'none') {
        drawUnderline(ctx, box, cell.underline, cell.underlineColor, scale);
      }
      if (cell.box !== 'none') {
        drawBox(ctx, box, cell.box, fg, scale);
      }
    }
  }

  // 网格线与扫描线只补带内的段：带外的像素还留着上一次的结果，重复描会叠加透明度
  if (opts.showGrid) {
    ctx.strokeStyle = 'rgba(255,255,255,0.10)';
    ctx.lineWidth = 1 / scale;
    for (let x = 0; x < cols; x += 1) {
      const px = snap(x * cellW, scale) + 0.5 / scale;
      ctx.beginPath();
      ctx.moveTo(px, top);
      ctx.lineTo(px, bottom);
      ctx.stroke();
    }
    for (let y = y0; y < y1; y += 1) {
      const py = snap(y * cellH, scale) + 0.5 / scale;
      ctx.beginPath();
      ctx.moveTo(0, py);
      ctx.lineTo(right, py);
      ctx.stroke();
    }
  }

  if (opts.scanlines) {
    ctx.fillStyle = 'rgba(0,0,0,0.22)';
    const thickness = hairline(scale);
    // 相位从整幅顶部算起，不能从行带顶部起，否则纹路会错位
    const start = Math.ceil((y0 * cellH) / 3) * 3;
    for (let py = start; py < y1 * cellH; py += 3) {
      ctx.fillRect(0, snap(py, scale), right, thickness);
    }
  }
};
