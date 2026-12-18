import { describe, expect, it } from 'vitest';
import {
  BRUSH_SIZES,
  brushSizeIndex,
  brushSizeLabel,
  brushRect,
  brushRectInCanvas,
  snapBrushSize,
} from '../src/editor/model/brush';

describe('自定义画笔档位', () => {
  it('只有整格方笔 1~5', () => {
    expect(BRUSH_SIZES).toEqual([1, 2, 3, 4, 5]);
    expect(brushSizeIndex(BRUSH_SIZES, 3)).toBe(2);
    expect(brushSizeLabel(4)).toBe('4');
  });

  it('读回偏好时吸附到最近整格档，非法值回到 1', () => {
    expect(snapBrushSize(0.3)).toBe(1);
    expect(snapBrushSize(2.6)).toBe(3);
    expect(snapBrushSize(5.4)).toBe(5);
    expect(snapBrushSize('2')).toBe(1);
    expect(snapBrushSize(undefined)).toBe(1);
  });

  it('方笔按边长落格，奇数档居中、偶数档偏左上', () => {
    expect(brushRect(1, 3, 3)).toEqual({ x: 3, y: 3, w: 1, h: 1 });
    expect(brushRect(2, 3, 3)).toEqual({ x: 3, y: 3, w: 2, h: 2 });
    expect(brushRect(3, 3, 3)).toEqual({ x: 2, y: 2, w: 3, h: 3 });
    expect(brushRect(5, 3, 3)).toEqual({ x: 1, y: 1, w: 5, h: 5 });
  });

  it('落格范围裁到画布内，整块在外时宽高为 0', () => {
    expect(brushRectInCanvas(3, 0, 0, 10, 10)).toEqual({ x: 0, y: 0, w: 2, h: 2 });
    expect(brushRectInCanvas(3, 9, 9, 10, 10)).toEqual({ x: 8, y: 8, w: 2, h: 2 });
    expect(brushRectInCanvas(2, 4, 4, 10, 10)).toEqual({ x: 4, y: 4, w: 2, h: 2 });
    expect(brushRectInCanvas(1, 20, 20, 10, 10)).toEqual({ x: 20, y: 20, w: 0, h: 0 });
  });
});
