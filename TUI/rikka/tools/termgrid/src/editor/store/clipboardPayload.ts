// 系统剪贴板载荷：图层树或选区格子，带格式版本与可读文本
import type { CellStyle, Layer } from '../../types';
import { cellKey } from '../../types';
import { clipboard } from './runtime';
import { sanitizeCells, sanitizeLayers } from './persistence';

export const CLIPBOARD_MIME = 'application/x-termgrid+json';
const FORMAT = 'termgrid.clipboard';
const VERSION = 1;
const MAX_SPAN = 1000;

export type ClipboardPayload =
  | { format: typeof FORMAT; version: typeof VERSION; kind: 'layers'; layers: Layer[] }
  | {
      format: typeof FORMAT;
      version: typeof VERSION;
      kind: 'region';
      w: number;
      h: number;
      cells: Record<string, CellStyle>;
    };

const isRecord = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

const readSpan = (value: unknown): number | null =>
  typeof value === 'number' && Number.isSafeInteger(value) && value > 0 && value <= MAX_SPAN
    ? value
    : null;

export const payloadFromRuntime = (): ClipboardPayload | null => {
  if (clipboard.region) {
    return {
      format: FORMAT,
      version: VERSION,
      kind: 'region',
      w: clipboard.region.w,
      h: clipboard.region.h,
      cells: clipboard.region.cells,
    };
  }
  if (clipboard.layers.length) {
    return { format: FORMAT, version: VERSION, kind: 'layers', layers: clipboard.layers };
  }
  return null;
};

export const encodePayload = (payload: ClipboardPayload): string => JSON.stringify(payload);

export const decodePayload = (raw: string | null | undefined): ClipboardPayload | null => {
  if (!raw) return null;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return null;
  }
  if (!isRecord(parsed) || parsed.format !== FORMAT || parsed.version !== VERSION) return null;

  if (parsed.kind === 'layers') {
    const layers = sanitizeLayers(parsed.layers);
    return layers.length ? { format: FORMAT, version: VERSION, kind: 'layers', layers } : null;
  }

  if (parsed.kind === 'region') {
    const w = readSpan(parsed.w);
    const h = readSpan(parsed.h);
    if (!w || !h || !isRecord(parsed.cells)) return null;
    const cells = sanitizeCells(parsed.cells);
    if (!Object.keys(cells).length) return null;
    return { format: FORMAT, version: VERSION, kind: 'region', w, h, cells };
  }

  return null;
};

// 给人看的文本：图层名列表，或按行拼出的字符网格
export const textOfPayload = (payload: ClipboardPayload): string => {
  if (payload.kind === 'layers') return payload.layers.map((layer) => layer.name).join('\n');
  const lines: string[] = [];
  for (let y = 0; y < payload.h; y += 1) {
    let line = '';
    for (let x = 0; x < payload.w; x += 1) {
      line += payload.cells[cellKey(x, y)]?.ch ?? ' ';
    }
    lines.push(line);
  }
  return lines.join('\n');
};

// 键盘粘贴只有事件里的内容算数：不碰进程内缓冲，避免粘出上一次的旧图层
export const adoptPayload = (payload: ClipboardPayload): void => {
  if (payload.kind === 'region') {
    clipboard.region = { w: payload.w, h: payload.h, cells: payload.cells };
    clipboard.layers = [];
  } else {
    clipboard.layers = payload.layers;
    clipboard.region = null;
  }
  clipboard.pastes = 0;
};
