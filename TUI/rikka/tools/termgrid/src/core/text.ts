import type { AttrStyle, CellStyle, TextLayer } from '../types';
import { cellKey } from '../types';
import { charColumns, graphemes } from './geometry';

export const wrapText = (text: string, width: number, fontSize: number): string[] => {
  const out: string[] = [];
  for (const paragraph of text.split('\n')) {
    if (width <= 0) {
      out.push(paragraph);
      continue;
    }
    let line = '';
    let used = 0;
    for (const ch of graphemes(paragraph)) {
      const need = charColumns(ch, fontSize);
      if (used + need > width && line) {
        out.push(line);
        line = ch;
        used = need;
      } else {
        line += ch;
        used += need;
      }
    }
    out.push(line);
  }
  return out;
};

export const lineWidth = (line: string, fontSize: number): number => {
  let w = 0;
  for (const ch of graphemes(line)) w += charColumns(ch, fontSize);
  return w;
};

// 文本只带属性槽，字符来自 text 内容
export const layoutText = (
  layer: TextLayer,
  canvasCols: number,
  fontSize: number,
  canvasRows = Number.MAX_SAFE_INTEGER,
): { cells: Record<string, CellStyle>; height: number; width: number } => {
  const lines = wrapText(layer.text, layer.wrap ? layer.w : 0, fontSize);
  const contentWidth = lines.reduce((max, line) => Math.max(max, lineWidth(line, fontSize)), 0);
  const boxWidth = layer.w > 0 ? layer.w : contentWidth;
  const style: AttrStyle = layer.style;
  const cells: Record<string, CellStyle> = {};
  let start = 0;
  for (let row = 0; row < lines.length; row += 1) {
    const line = lines[row];
    const lw = lineWidth(line, fontSize);
    if (layer.align === 'center') start = Math.floor((boxWidth - lw) / 2);
    else if (layer.align === 'right') start = boxWidth - lw;
    else start = 0;

    let col = start;
    for (const ch of graphemes(line)) {
      const width = charColumns(ch, fontSize);
      if (width === 0) continue;
      const cx = layer.x + col;
      const cy = layer.y + row;
      if (cx >= 0 && cy >= 0 && cx < canvasCols && cy < canvasRows) {
        cells[cellKey(cx, cy)] = { ...style, ch };
      }
      col += width;
    }
  }
  return { cells, height: lines.length, width: boxWidth };
};

export const textLayerBounds = (layer: TextLayer, fontSize: number) => {
  const lines = wrapText(layer.text, layer.wrap ? layer.w : 0, fontSize);
  const w = layer.w > 0 ? layer.w : lines.reduce((max, line) => Math.max(max, lineWidth(line, fontSize)), 1);
  return { x: layer.x, y: layer.y, w, h: Math.max(1, lines.length) };
};
