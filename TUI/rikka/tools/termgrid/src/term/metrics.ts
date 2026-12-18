export const MONO_FAMILY = 'Maple Mono CN';

// 首选字体走 CDN 切片（fonts.ts），拉不到就整条链路退回本机字体，度量与字形始终出自同一套栈
export const MONO_STACK =
  `"${MONO_FAMILY}", "Cascadia Mono", "Cascadia Code", Consolas, "Microsoft YaHei UI", "Microsoft YaHei", monospace`;

export interface TerminalMetrics {
  fontSize: number;
  cellW: number;
  cellH: number;
  baseline: number;
  ascent: number;
  descent: number;
  fontFamily: string;
}

let measureCtx: CanvasRenderingContext2D | null = null;

const ctxFor = () => {
  if (!measureCtx) {
    const canvas = document.createElement('canvas');
    measureCtx = canvas.getContext('2d');
  }
  return measureCtx;
};

export const measureMetrics = (fontSize: number, fontFamily = MONO_STACK): TerminalMetrics => {
  const ctx = ctxFor();
  if (!ctx) {
    const cellW = Math.floor(fontSize * 0.5625);
    const cellH = cellW * 2;
    const ascent = Math.min(Math.round(fontSize * 0.94), cellH);
    return { fontSize, cellW, cellH, baseline: ascent, ascent, descent: cellH - ascent, fontFamily };
  }
  ctx.font = `${fontSize}px ${fontFamily}`;
  const probe = ctx.measureText('W');
  const advance = probe.width;
  const cellW = Math.floor(advance) || Math.floor(fontSize * 0.6);

  const tm = probe as TextMetrics & {
    fontBoundingBoxAscent?: number;
    fontBoundingBoxDescent?: number;
  };
  const ascent = tm.fontBoundingBoxAscent ?? fontSize * 0.8;
  const descent = tm.fontBoundingBoxDescent ?? fontSize * 0.2;
  // 高不跟字体行盒：恒为宽的两倍，任何字号与字体回退下格子比例都是 1:2
  const cellH = cellW * 2;

  const baseline = Math.round((cellH - (ascent + descent)) / 2 + ascent);
  return { fontSize, cellW, cellH, baseline, ascent, descent, fontFamily };
};

const widthCache = new Map<string, number>();
let cacheKey = '';

export const measureChar = (ch: string, metrics: TerminalMetrics): number => {
  const ctx = ctxFor();
  if (!ctx) return metrics.cellW;
  const key = `${metrics.fontSize}|${metrics.fontFamily}`;
  if (cacheKey !== key) {
    widthCache.clear();
    cacheKey = key;
    ctx.font = `${metrics.fontSize}px ${metrics.fontFamily}`;
  }
  let w = widthCache.get(ch);
  if (w === undefined) {
    w = ctx.measureText(ch).width;
    widthCache.set(ch, w);
  }
  return w;
};

export const charColumns = (ch: string, metrics: TerminalMetrics): number => {
  if (!ch) return 1;
  // 程序化字形按单码点查表；字素簇（emoji ZWJ、变体选择符）不走这条强制 1 格的路径
  // 单码点的 UTF-16 长度：BMP 1、增补平面 2，不能只看 length === 1
  const cp = ch.codePointAt(0) ?? 0;
  if ((cp >= 0x200b && cp <= 0x200d) || (cp >= 0xfe00 && cp <= 0xfe0f)) return 0;
  if (ch.length === (cp > 0xffff ? 2 : 1)) {
    if (
      (cp >= 0x2500 && cp <= 0x259f) ||
      (cp >= 0x2800 && cp <= 0x28ff) ||
      (cp >= 0x1fb00 && cp <= 0x1fbff) ||
      (cp >= 0xe0b0 && cp <= 0xe0b3)
    ) {
      return 1;
    }
  }
  const w = measureChar(ch, metrics);
  return w > metrics.cellW * 1.35 ? 2 : 1;
};

export const fontString = (metrics: TerminalMetrics, bold = false, italic = false, dim = false) => {
  const weight = bold ? '600' : dim ? '300' : '400';
  return `${italic ? 'italic ' : ''}${weight} ${metrics.fontSize}px ${metrics.fontFamily}`;
};
