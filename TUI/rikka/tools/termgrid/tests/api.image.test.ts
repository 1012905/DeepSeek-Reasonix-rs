import { describe, expect, it } from 'vitest';

import { createDesignApi } from '../src/editor/api';
import { stubCanvasDocument } from './fakeCanvas';
import { createTestDesignHost } from './designHost';

stubCanvasDocument();

describe('图片预览', () => {
  it('生成 PNG 并交给宿主写入', async () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();

    const preview = await api.canvas.preview(canvas.id, { image: true, scale: 2 });

    expect(preview.image).toMatchObject({
      name: 'preview-1.png',
      scale: 2,
      bytes: 3,
    });
    expect(preview.image?.width).toBeGreaterThan(0);
    expect(host.images).toHaveLength(1);
    expect(host.images[0]).toMatchObject({
      canvasId: canvas.id,
      base64: 'AAAA',
      mime: 'image/png',
      scale: 2,
    });
    expect(JSON.stringify(preview)).not.toContain('base64');
  });

  it('连续预览按宿主返回的名字递增', async () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();

    const first = await api.canvas.preview(canvas.id, { image: true });
    const second = await api.canvas.preview(canvas.id, { image: true });

    expect(first.image?.name).toBe('preview-1.png');
    expect(second.image?.name).toBe('preview-2.png');
    expect(host.images).toHaveLength(2);
  });

  it('未请求图片时不生成', async () => {
    const host = createTestDesignHost();
    const api = createDesignApi(host);
    const canvas = api.canvas.get();

    const preview = await api.canvas.preview(canvas.id);

    expect(preview.image).toBeUndefined();
    expect(host.images).toHaveLength(0);
  });
});
