import type { ArtFace, ArtText, CellStyle, Rect, TextFace, TextLayer } from '../types';
import { cellKey } from '../types';
import { clamp } from './geometry';
import { artGlyphOf } from './artFont';

export const ART_FACE_LABEL: Record<TextFace, string> = {
  terminal: '终端字',
  block: '标准块字',
  slant: '斜体块字',
  shadow: '阴影块字',
  extrude: '立体块字',
};

export const ART_FONT_ROWS = 7;

export const artFaceOf = (face: TextFace): ArtFace => (
  face === 'terminal' ? 'block' : face
);

export const textFaceOf = (art: ArtText): TextFace => art.face;

export const newArtText = (face: ArtFace = 'block'): ArtText => ({
  face,
  scale: 1,
  tracking: 1,
  lineGap: 0,
});

const boundsOfCells = (cells: Record<string, CellStyle>): Rect | null => {
  let minX = Infinity;
  let minY = Infinity;
  let maxX = -Infinity;
  let maxY = -Infinity;
  for (const key in cells) {
    const comma = key.indexOf(',');
    const x = Number(key.slice(0, comma));
    const y = Number(key.slice(comma + 1));
    minX = Math.min(minX, x);
    minY = Math.min(minY, y);
    maxX = Math.max(maxX, x);
    maxY = Math.max(maxY, y);
  }
  return Number.isFinite(minX) ? { x: minX, y: minY, w: maxX - minX + 1, h: maxY - minY + 1 } : null;
};

const hasInk = (rows: string[]) => rows.some((row) => row.includes('#'));

const glyphWidth = (ch: string, scale: number) => artGlyphOf(ch).width * scale;

const artLineWidth = (line: string, scale: number, tracking: number): number => {
  const chars = Array.from(line);
  if (!chars.length) return 0;
  let width = 0;
  for (const ch of chars) width += glyphWidth(ch, scale) + tracking;
  return width - tracking;
};

// 按盒宽逐字形折行：5×7 字形不拆，单字宽于盒宽时独占一行
const wrapArtText = (text: string, width: number, scale: number, tracking: number): string[] => {
  if (width <= 0) return text.split('\n');
  const out: string[] = [];
  for (const paragraph of text.split('\n')) {
    let line = '';
    let used = 0;
    for (const ch of Array.from(paragraph)) {
      const need = glyphWidth(ch, scale) + (line ? tracking : 0);
      if (used + need > width && line) {
        out.push(line);
        line = ch;
        used = glyphWidth(ch, scale);
      } else {
        line += ch;
        used += need;
      }
    }
    out.push(line);
  }
  return out;
};

// 与终端字同一条对齐算术：偏移允许为负，超宽内容落盒外
const alignOffset = (align: TextLayer['align'], boxWidth: number, lineWidth: number): number => (
  align === 'center'
    ? Math.floor((boxWidth - lineWidth) / 2)
    : align === 'right'
      ? boxWidth - lineWidth
      : 0
);

interface LayoutResult {
  cells: Record<string, CellStyle>;
  width: number;
  height: number;
}

// 艺术字排版：按盒宽折行，逐字取 5×7 点阵；输出绝对坐标的稀疏格子表
export const layoutArtText = (
  layer: TextLayer,
  canvasCols = Number.MAX_SAFE_INTEGER,
  canvasRows = Number.MAX_SAFE_INTEGER,
): LayoutResult => {
  const art = layer.art;
  if (!art) return { cells: {}, width: 1, height: 1 };
  const scale = art.scale;
  const tracking = clamp(Math.round(art.tracking), 0, 3);
  const lineGap = clamp(Math.round(art.lineGap), 0, 3);
  const lines = wrapArtText(layer.text, layer.wrap ? layer.w : 0, scale, tracking);
  const glyphRows = ART_FONT_ROWS * scale;
  const lineAdvance = glyphRows + lineGap;

  const lineWidths = lines.map((line) => artLineWidth(line, scale, tracking));
  const contentWidth = lineWidths.reduce((max, width) => Math.max(max, width), 1);
  const boxWidth = layer.w > 0 ? layer.w : contentWidth;
  const contentHeight = Math.max(1, lines.length * glyphRows + Math.max(0, lines.length - 1) * lineGap);
  const cells: Record<string, CellStyle> = {};
  const faceKeys = new Set<string>();

  const putFace = (x: number, y: number, ch: string) => {
    if (x < 0 || y < 0 || x >= canvasCols || y >= canvasRows) return;
    const key = cellKey(x, y);
    cells[key] = { ch };
    faceKeys.add(key);
  };

  const addShadow = (x: number, y: number, ch: string, allowOverShadow = false) => {
    if (x < 0 || y < 0 || x >= canvasCols || y >= canvasRows) return;
    const key = cellKey(x, y);
    if (faceKeys.has(key)) return;
    if (!allowOverShadow && cells[key]) return;
    cells[key] = { ch, dim: true };
  };

  lines.forEach((line, lineIndex) => {
    const chars = Array.from(line);
    const lineWidth = lineWidths[lineIndex];
    const offset = alignOffset(layer.align, boxWidth, lineWidth);
    let x = layer.x + offset;
    const y0 = layer.y + lineIndex * lineAdvance;

    for (const ch of chars) {
      const glyph = artGlyphOf(ch);
      const slant = art.face === 'slant';
      for (let py = 0; py < 7; py += 1) {
        for (let px = 0; px < glyph.width; px += 1) {
          if (glyph.rows[py][px] !== '#') continue;
          const shift = slant ? Math.round((6 - py) / 2) * scale : 0;
          for (let sy = 0; sy < scale; sy += 1) {
            for (let sx = 0; sx < scale; sx += 1) {
              putFace(
                x + shift + px * scale + sx,
                y0 + py * scale + sy,
                '█',
              );
            }
          }
        }
      }
      x += glyph.width * scale + tracking;
    }
  });

  // 阴影与立体分两遍：先铺全部面格，再补阴影，任何面格都不会被阴影盖掉
  if (art.face === 'shadow' || art.face === 'extrude') {
    lines.forEach((line, lineIndex) => {
      const chars = Array.from(line);
      const lineWidth = lineWidths[lineIndex];
      const offset = alignOffset(layer.align, boxWidth, lineWidth);
      const y0 = layer.y + lineIndex * lineAdvance;
      let x = layer.x + offset;

      for (const ch of chars) {
        const glyph = artGlyphOf(ch);
        if (hasInk(glyph.rows)) {
          for (let py = 0; py < 7; py += 1) {
            for (let px = 0; px < glyph.width; px += 1) {
              if (glyph.rows[py][px] !== '#') continue;
              for (let sy = 0; sy < scale; sy += 1) {
                for (let sx = 0; sx < scale; sx += 1) {
                  const faceX = x + px * scale + sx;
                  const faceY = y0 + py * scale + sy;
                  if (art.face === 'extrude') {
                    addShadow(faceX + scale, faceY + scale, '▓', true);
                  } else {
                    addShadow(faceX + scale, faceY + scale, '░');
                  }
                }
              }
            }
          }
          if (art.face === 'extrude') {
            for (let py = 0; py < 7; py += 1) {
              for (let px = 0; px < glyph.width; px += 1) {
                if (glyph.rows[py][px] !== '#') continue;
                for (let sy = 0; sy < scale; sy += 1) {
                  for (let sx = 0; sx < scale; sx += 1) {
                    addShadow(x + px * scale + sx + 2 * scale, y0 + py * scale + sy + 2 * scale, '░');
                  }
                }
              }
            }
          }
        }
        x += glyph.width * scale + tracking;
      }
    });
  }

  const shadowRef = typeof art.shadowColor === 'object' ? art.shadowColor : art.fill;
  for (const key in cells) {
    const style = cells[key];
    const color = style.dim ? shadowRef : art.fill;
    if (color) style.fg = color;
  }

  return { cells, width: boxWidth, height: contentHeight };
};

export const artTextBounds = (layer: TextLayer): Rect => {
  if (!layer.art) return { x: layer.x, y: layer.y, w: 1, h: 1 };
  const layout = layoutArtText(layer);
  const ink = boundsOfCells(layout.cells);
  if (layer.w > 0) {
    // 固定盒宽按盒子算，高度包住墨迹下沿（含阴影 / 立体外扩）
    return {
      x: layer.x,
      y: layer.y,
      w: layer.w,
      h: ink ? Math.max(1, ink.y + ink.h - layer.y) : layout.height,
    };
  }
  return ink ?? { x: layer.x, y: layer.y, w: layout.width, h: layout.height };
};

// 新建或互转时把艺术字放进画布：按墨迹包围盒的下沿回退，空文本也算占位框
export const fitArtTextY = (layer: TextLayer, rows: number): number => {
  if (!layer.art) return layer.y;
  const bounds = artTextBounds(layer);
  return Math.max(0, layer.y - Math.max(0, bounds.y + bounds.h - rows));
};

export interface ArtPreview {
  cells: CellStyle[][];
  cols: number;
  rows: number;
}

// 字体样式样张：用真实排版画一个字符，能看出字形与阴影
export const artPreview = (face: TextFace): ArtPreview => {
  if (face === 'terminal') {
    return { cells: [[{ ch: 'A' }]], cols: 1, rows: 1 };
  }
  const art = newArtText(artFaceOf(face));
  const layer: TextLayer = {
    id: 'preview',
    name: '样张',
    visible: true,
    locked: false,
    type: 'text',
    x: 0,
    y: 0,
    w: 0,
    text: 'A',
    align: 'left',
    wrap: false,
    style: {},
    art,
  };
  const layout = layoutArtText(layer);
  const bounds = boundsOfCells(layout.cells) ?? { x: 0, y: 0, w: 1, h: 1 };
  const cols = Math.max(1, bounds.w);
  const rows = Math.max(1, bounds.h);
  const cells: CellStyle[][] = Array.from({ length: rows }, () => new Array(cols));
  for (const [key, cell] of Object.entries(layout.cells)) {
    const comma = key.indexOf(',');
    const x = Number(key.slice(0, comma)) - bounds.x;
    const y = Number(key.slice(comma + 1)) - bounds.y;
    if (x >= 0 && y >= 0 && x < cols && y < rows) cells[y][x] = cell;
  }
  return { cells, cols, rows };
};
