import { useLayoutEffect, useRef } from 'react';
import type { CellStyle } from '../../types';
import type { Theme } from '../../themes';
import { metricsFor } from '../../core/geometry';
import { gridFromCells } from '../../term/buffer';
import { renderTerminal } from '../../term/renderer';

// 单元格预览原语：一套格子只在这里做度量、求值与终端渲染，样式样张与属性预览共用
export function CellPreview({
  cells,
  cols,
  rows,
  theme,
  fontSize,
  dpr,
  zoom = 1,
  className,
  label,
}: {
  cells: CellStyle[][];
  cols: number;
  rows: number;
  theme: Theme;
  fontSize: number;
  dpr?: number;
  zoom?: number;
  className?: string;
  // 传了就是一张有含义的图，否则按装饰画布对待
  label?: string;
}) {
  const canvasRef = useRef<HTMLCanvasElement>(null);

  useLayoutEffect(() => {
    const canvas = canvasRef.current;
    if (!canvas) return;
    const metrics = metricsFor(fontSize);
    const grid = gridFromCells(cells, cols, rows, theme, metrics);
    renderTerminal(canvas, grid, {
      theme,
      metrics,
      zoom,
      dpr: dpr ?? (window.devicePixelRatio || 1),
    });
  }, [cells, cols, rows, theme, fontSize, dpr, zoom]);

  return (
    <canvas
      ref={canvasRef}
      className={`ed-cell-preview${className ? ` ${className}` : ''}`}
      role={label ? 'img' : undefined}
      aria-label={label}
      aria-hidden={label ? undefined : true}
    />
  );
}
