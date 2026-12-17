import type { CanvasDoc, ProjectDoc } from '../types';
import type { Theme } from '../themes';
import { saveFiles, type ExportFile } from '../platform';
import { compositeCanvas } from './composite';
import { metricsFor } from './geometry';
import { gridFromCells } from '../term/buffer';
import { renderTerminal } from '../term/renderer';

export const renderCanvasToCanvas = (
  canvas: CanvasDoc,
  theme: Theme,
  fontSize: number,
  scale: number,
  transparent = false,
  scanlines = false,
): HTMLCanvasElement => {
  const metrics = metricsFor(fontSize);
  const cells = compositeCanvas(canvas, fontSize);
  const grid = gridFromCells(cells, canvas.cols, canvas.rows, theme, metrics);
  const out = document.createElement('canvas');
  renderTerminal(out, grid, {
    theme,
    metrics,
    zoom: scale,
    dpr: 1,
    transparent,
    scanlines,
  });
  return out;
};

export const safeName = (name: string) => name.replace(/[\\/:*?"<>|]+/g, '_').trim() || 'canvas';

/** 渲染成一张待导出的 PNG；编码失败返回 null，由调用方提示 */
export const pngFile = (
  canvas: CanvasDoc,
  theme: Theme,
  fontSize: number,
  scale: number,
  transparent: boolean,
  scanlines: boolean,
): Promise<ExportFile | null> => {
  const out = renderCanvasToCanvas(canvas, theme, fontSize, scale, transparent, scanlines);
  return new Promise((resolve) => {
    out.toBlob((blob) => {
      resolve(blob ? { name: `${safeName(canvas.name)}@${scale}x.png`, data: blob } : null);
    }, 'image/png');
  });
};

export const exportProject = async (project: ProjectDoc) => {
  // 预设随项目一起导出，引用与预设库保持自包含
  const json = JSON.stringify(project, null, 2);
  const blob = new Blob([json], { type: 'application/json' });
  await saveFiles([{ name: `${safeName(project.name)}.termgrid.json`, data: blob }]);
};
