type Arm = 0 | 1 | 2 | 3 | 4 | 5;
// 0 none · 1 single · 2 double · 3 heavy · 4 dashed · 5 heavy dashed

interface BoxSpec {
  up: Arm;
  right: Arm;
  down: Arm;
  left: Arm;
}

const boxMap = new Map<string, BoxSpec>();

const def = (chars: string, up: Arm, right: Arm, down: Arm, left: Arm) => {
  for (const ch of Array.from(chars)) boxMap.set(ch, { up, right, down, left });
};

def('─', 0, 1, 0, 1);
def('│', 1, 0, 1, 0);
def('┌', 0, 1, 1, 0);
def('┐', 0, 0, 1, 1);
def('└', 1, 1, 0, 0);
def('┘', 1, 0, 0, 1);
def('├', 1, 1, 1, 0);
def('┤', 1, 0, 1, 1);
def('┬', 0, 1, 1, 1);
def('┴', 1, 1, 0, 1);
def('┼', 1, 1, 1, 1);
def('╴', 0, 0, 0, 1);
def('╵', 1, 0, 0, 0);
def('╶', 0, 1, 0, 0);
def('╷', 0, 0, 1, 0);
def('╸', 0, 0, 0, 3);
def('╹', 3, 0, 0, 0);
def('╺', 0, 3, 0, 0);
def('╻', 0, 0, 3, 0);

def('═', 0, 2, 0, 2);
def('║', 2, 0, 2, 0);
def('╔', 0, 2, 2, 0);
def('╗', 0, 0, 2, 2);
def('╚', 2, 2, 0, 0);
def('╝', 2, 0, 0, 2);
def('╠', 2, 1, 2, 0);
def('╣', 2, 0, 2, 1);
def('╦', 0, 2, 1, 2);
def('╩', 1, 2, 0, 2);
def('╬', 2, 2, 2, 2);

def('╒', 0, 2, 1, 0);
def('╓', 0, 1, 2, 0);
def('╕', 0, 0, 1, 2);
def('╖', 0, 0, 2, 1);
def('╘', 1, 2, 0, 0);
def('╙', 2, 1, 0, 0);
def('╛', 1, 0, 0, 2);
def('╜', 2, 0, 0, 1);
def('╞', 1, 2, 1, 0);
def('╟', 2, 1, 2, 0);
def('╡', 1, 0, 1, 2);
def('╢', 2, 0, 2, 1);
def('╤', 0, 2, 1, 2);
def('╥', 0, 1, 2, 1);
def('╧', 1, 2, 0, 2);
def('╨', 2, 1, 0, 1);
def('╪', 1, 2, 1, 2);
def('╫', 2, 1, 2, 1);

def('━', 0, 3, 0, 3);
def('┃', 3, 0, 3, 0);
def('┏', 0, 3, 3, 0);
def('┓', 0, 0, 3, 3);
def('┗', 3, 3, 0, 0);
def('┛', 3, 0, 0, 3);
def('┣', 3, 3, 3, 0);
def('┫', 3, 0, 3, 3);
def('┳', 0, 3, 3, 3);
def('┻', 3, 3, 0, 3);
def('╋', 3, 3, 3, 3);

def('┄┈', 0, 4, 0, 4);
def('┆┊', 4, 0, 4, 0);
def('┅┉', 0, 5, 0, 5);
def('┇┋', 5, 0, 5, 0);

const quadrantMap: Record<string, number> = {
  '▖': 0b0010,
  '▗': 0b0001,
  '▘': 0b1000,
  '▙': 0b1011,
  '▚': 0b1001,
  '▛': 0b1110,
  '▜': 0b1101,
  '▝': 0b0100,
  '▞': 0b0110,
  '▟': 0b0111,
};

const leftFraction: Record<string, number> = {
  '▏': 1, '▎': 2, '▍': 3, '▌': 4, '▋': 5, '▊': 6, '▉': 7, '█': 8,
};

const bottomFraction: Record<string, number> = {
  '▁': 1, '▂': 2, '▃': 3, '▄': 4, '▅': 5, '▆': 6, '▇': 7,
};

const shades: Record<string, number> = { '░': 0, '▒': 1, '▓': 2 };

const thickness = (arm: Arm) => (arm === 3 || arm === 5 ? 2 : 1);

const drawDashed = (
  ctx: CanvasRenderingContext2D,
  horizontal: boolean,
  center: number,
  from: number,
  to: number,
  t: number,
) => {
  for (let pos = from; pos < to; pos += 2.4) {
    const len = Math.min(1.2, to - pos);
    if (horizontal) ctx.fillRect(pos, center - t / 2, len, t);
    else ctx.fillRect(center - t / 2, pos, t, len);
  }
};

const drawBoxGlyph = (
  ctx: CanvasRenderingContext2D,
  spec: BoxSpec,
  w: number,
  h: number,
) => {
  const cx = w / 2;
  const cy = h / 2;
  const d = 1;

  const arm = (
    direction: 'up' | 'down' | 'left' | 'right',
    style: Arm,
  ) => {
    if (!style) return;
    const offsets = style === 2 ? [-d, d] : [0];
    const t = thickness(style);
    const dashed = style === 4 || style === 5;
    for (const o of offsets) {
      if (direction === 'up' || direction === 'down') {
        const x = cx + o - t / 2;
        const from = direction === 'up' ? 0 : cy;
        const to = direction === 'up' ? cy : h;
        if (dashed) drawDashed(ctx, false, cx + o, from, to, t);
        else ctx.fillRect(x, from, t, to - from);
      } else {
        const y = cy + o - t / 2;
        const from = direction === 'left' ? 0 : cx;
        const to = direction === 'left' ? cx : w;
        if (dashed) drawDashed(ctx, true, cy + o, from, to, t);
        else ctx.fillRect(from, y, to - from, t);
      }
    }
  };

  arm('up', spec.up);
  arm('down', spec.down);
  arm('left', spec.left);
  arm('right', spec.right);

  const pairs: Array<['up' | 'down', 'left' | 'right']> = [
    ['up', 'left'],
    ['up', 'right'],
    ['down', 'left'],
    ['down', 'right'],
  ];
  for (const [v, hDir] of pairs) {
    if (spec[v] !== 2 || spec[hDir] !== 2) continue;
    for (const s of [-1, 1]) {
      const y = cy + s * d;
      const x = cx + s * d;
      const y1 = v === 'up' ? 0 : y;
      const y2 = v === 'up' ? y : h;
      const x1 = hDir === 'left' ? 0 : x;
      const x2 = hDir === 'left' ? x : w;
      ctx.fillRect(x - 0.5, Math.min(y1, y2), 1, Math.abs(y2 - y1));
      ctx.fillRect(Math.min(x1, x2), y - 0.5, Math.abs(x2 - x1), 1);
    }
  }
};

export const drawSpecialGlyph = (
  ctx: CanvasRenderingContext2D,
  ch: string,
  x: number,
  y: number,
  w: number,
  h: number,
  color: string,
): boolean => {
  const spec = boxMap.get(ch);
  if (spec) {
    ctx.save();
    ctx.translate(x, y);
    ctx.fillStyle = color;
    drawBoxGlyph(ctx, spec, w, h);
    ctx.restore();
    return true;
  }

  ctx.save();
  ctx.translate(x, y);
  ctx.fillStyle = color;

  if (ch === '╱') {
    ctx.strokeStyle = color;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(w, 0);
    ctx.lineTo(0, h);
    ctx.stroke();
    ctx.restore();
    return true;
  }
  if (ch === '╲') {
    ctx.strokeStyle = color;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.lineTo(w, h);
    ctx.stroke();
    ctx.restore();
    return true;
  }
  if (ch === '╳') {
    ctx.strokeStyle = color;
    ctx.lineWidth = 1;
    ctx.beginPath();
    ctx.moveTo(0, 0);
    ctx.lineTo(w, h);
    ctx.moveTo(w, 0);
    ctx.lineTo(0, h);
    ctx.stroke();
    ctx.restore();
    return true;
  }

  if (ch in leftFraction) {
    const n = leftFraction[ch];
    ctx.fillRect(0, 0, (w * n) / 8, h);
    ctx.restore();
    return true;
  }

  if (ch === '▐' || ch === '▕') {
    const ratio = ch === '▐' ? 0.5 : 0.125;
    ctx.fillRect(w * (1 - ratio), 0, w * ratio, h);
    ctx.restore();
    return true;
  }

  if (ch === '▀') {
    ctx.fillRect(0, 0, w, h / 2);
    ctx.restore();
    return true;
  }
  // Legacy Computing 的上 / 右 1/4 块：基础块里没有这两向，程序化补上
  if (ch === '\u{1FB82}') {
    ctx.fillRect(0, 0, w, h / 4);
    ctx.restore();
    return true;
  }
  if (ch === '\u{1FB87}') {
    ctx.fillRect(w * 0.75, 0, w / 4, h);
    ctx.restore();
    return true;
  }
  if (ch === '▔') {
    ctx.fillRect(0, 0, w, h / 8);
    ctx.restore();
    return true;
  }

  if (ch in bottomFraction) {
    const n = bottomFraction[ch];
    const height = (h * n) / 8;
    ctx.fillRect(0, h - height, w, height);
    ctx.restore();
    return true;
  }

  if (ch in quadrantMap) {
    const mask = quadrantMap[ch];
    const halfW = w / 2;
    const halfH = h / 2;
    if (mask & 0b1000) ctx.fillRect(0, 0, halfW, halfH);
    if (mask & 0b0100) ctx.fillRect(halfW, 0, halfW, halfH);
    if (mask & 0b0010) ctx.fillRect(0, halfH, halfW, halfH);
    if (mask & 0b0001) ctx.fillRect(halfW, halfH, halfW, halfH);
    ctx.restore();
    return true;
  }

  if (ch in shades) {
    const level = shades[ch];
    for (let py = 0; py < h; py += 1) {
      for (let px = 0; px < w; px += 1) {
        const on = level === 0
          ? px % 2 === 0 && py % 2 === 0
          : level === 1
            ? (px + py) % 2 === 0
            : !(px % 2 === 0 && py % 2 === 0);
        if (on) ctx.fillRect(px, py, 1, 1);
      }
    }
    ctx.restore();
    return true;
  }

  if (ch >= '\u2800' && ch <= '\u28ff') {
    const bits = ch.codePointAt(0)! - 0x2800;
    const dotSize = Math.max(1, Math.round(w / 12));
    const cols = [w * 0.3, w * 0.7];
    const rows = [h * 0.16, h * 0.38, h * 0.6, h * 0.84];
    const positions: Array<[number, number]> = [
      [0, 0], [0, 1], [0, 2], [1, 0], [1, 1], [1, 2], [0, 3], [1, 3],
    ];
    for (let i = 0; i < 8; i += 1) {
      if (!(bits & (1 << i))) continue;
      const [col, row] = positions[i];
      ctx.fillRect(cols[col] - dotSize / 2, rows[row] - dotSize / 2, dotSize, dotSize);
    }
    ctx.restore();
    return true;
  }

  if (ch === '\ue0b0' || ch === '\ue0b2') {
    ctx.beginPath();
    if (ch === '\ue0b0') {
      ctx.moveTo(0, 0);
      ctx.lineTo(w, h / 2);
      ctx.lineTo(0, h);
    } else {
      ctx.moveTo(w, 0);
      ctx.lineTo(0, h / 2);
      ctx.lineTo(w, h);
    }
    ctx.closePath();
    ctx.fill();
    ctx.restore();
    return true;
  }

  ctx.restore();
  return false;
};
