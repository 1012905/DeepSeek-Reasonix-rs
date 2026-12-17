import { describe, expect, it, vi } from 'vitest';

// 16px Cascadia Mono 的真实度量：步进 9.375，行盒 15 + 4 = 19
vi.stubGlobal('document', {
  createElement: () => ({
    style: {},
    getContext: () => ({
      font: '',
      measureText: () => ({ width: 9.375, fontBoundingBoxAscent: 15, fontBoundingBoxDescent: 4 }),
    }),
  }),
});

const { measureMetrics } = await import('../src/term/metrics');

describe('cell 度量', () => {
  it('格高固定为格宽两倍，不跟字体行盒走', () => {
    const m = measureMetrics(16);
    expect(m.cellW).toBe(9);
    expect(m.cellH).toBe(18);
    expect(m.baseline).toBe(15);
  });
});
