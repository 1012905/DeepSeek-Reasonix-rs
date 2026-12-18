import { vi } from 'vitest';

/** 图片渲染依赖 canvas 2D；测试只校验接线与元数据，绘制调用一律空实现 */
export const stubCanvasDocument = (dataUrl = 'data:image/png;base64,AAAA') => {
  const context = new Proxy({}, {
    get: (_target, key) => {
      if (key === 'measureText') {
        return () => ({
          width: 9.375,
          fontBoundingBoxAscent: 15,
          fontBoundingBoxDescent: 4,
        });
      }
      return () => undefined;
    },
    set: () => true,
  });

  const canvas = {
    width: 0,
    height: 0,
    style: {},
    getContext: () => context,
    toDataURL: () => dataUrl,
  };

  vi.stubGlobal('document', {
    createElement: () => canvas,
  });
  return canvas;
};
