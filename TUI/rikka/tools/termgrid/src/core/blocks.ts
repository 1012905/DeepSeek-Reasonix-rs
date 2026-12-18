// 4×4 子格覆盖：块字形按行优先存掩码，落笔时先反解旧字形再并上新笔
// 只收画笔会用到的字形：整格、半格、象限、1/4 条；没有对应字形的组合退回新字形
const bit = (row: number, col: number) => 1 << (row * 4 + col);

const TL = bit(0, 0) | bit(0, 1) | bit(1, 0) | bit(1, 1);
const TR = bit(0, 2) | bit(0, 3) | bit(1, 2) | bit(1, 3);
const BL = bit(2, 0) | bit(2, 1) | bit(3, 0) | bit(3, 1);
const BR = bit(2, 2) | bit(2, 3) | bit(3, 2) | bit(3, 3);
const TOP = bit(0, 0) | bit(0, 1) | bit(0, 2) | bit(0, 3);
const BOTTOM = bit(3, 0) | bit(3, 1) | bit(3, 2) | bit(3, 3);
const LEFT = bit(0, 0) | bit(1, 0) | bit(2, 0) | bit(3, 0);
const RIGHT = bit(0, 3) | bit(1, 3) | bit(2, 3) | bit(3, 3);
const TOP_HALF = TL | TR;
const BOTTOM_HALF = BL | BR;
const LEFT_HALF = TL | BL;
const RIGHT_HALF = TR | BR;
const FULL = TL | TR | BL | BR;

// 1/4 条：上 / 右两向没有基础块字形，用 Legacy Computing 的四分之一块补
const TOP_QUARTER = '\u{1FB82}';
const RIGHT_QUARTER = '\u{1FB87}';
const BOTTOM_QUARTER = '▂';
const LEFT_QUARTER = '▎';

const GLYPHS: Array<[string, number]> = [
  ['▘', TL],
  ['▝', TR],
  ['▖', BL],
  ['▗', BR],
  ['▚', TL | BR],
  ['▞', TR | BL],
  ['▛', TL | TR | BL],
  ['▜', TL | TR | BR],
  ['▙', TL | BL | BR],
  ['▟', TR | BL | BR],
  ['▀', TOP_HALF],
  ['▄', BOTTOM_HALF],
  ['▌', LEFT_HALF],
  ['▐', RIGHT_HALF],
  [TOP_QUARTER, TOP],
  [BOTTOM_QUARTER, BOTTOM],
  [LEFT_QUARTER, LEFT],
  [RIGHT_QUARTER, RIGHT],
  ['█', FULL],
];

const maskOf = new Map<string, number>();
const glyphOf = new Map<number, string>();

for (const [glyph, mask] of GLYPHS) {
  maskOf.set(glyph, mask);
  // 同一掩码只留先出现的字形，GLYPHS 里已按象限 → 半格 → 1/4 条 → 整格排好
  if (!glyphOf.has(mask)) glyphOf.set(mask, glyph);
}

const blockMaskOf = (ch: string | undefined): number | undefined =>
  ch ? maskOf.get(ch) : undefined;

const blockGlyphOf = (mask: number): string | undefined => glyphOf.get(mask);

// 四个象限要么整块在、要么整块不在；半格、象限组合与整格都满足，1/8 与 1/4 条不满足
const quadrantAligned = (mask: number, quadrant: number) => {
  const bits = mask & quadrant;
  return bits === 0 || bits === quadrant;
};

const isQuadrantUnion = (mask: number) =>
  quadrantAligned(mask, TL)
  && quadrantAligned(mask, TR)
  && quadrantAligned(mask, BL)
  && quadrantAligned(mask, BR);

// 四象限笔只在象限族内并集：▌、▄、▚ 等整象限组合可并，▂、▁ 等条带后写覆盖
// 旧格是反向填充时存的是补字形，先还原可见掩码再并，返回的字形仍按 inverse 补回去
export const mergeQuadrantGlyph = (
  existing: string | undefined,
  next: string,
  inverse = false,
): { glyph: string; inverse: boolean } => {
  const base = blockMaskOf(existing);
  const incoming = blockMaskOf(next);
  if (base === undefined || incoming === undefined) return { glyph: next, inverse: false };
  if (!isQuadrantUnion(base) || !isQuadrantUnion(incoming)) return { glyph: next, inverse: false };
  const union = (inverse ? FULL ^ base : base) | incoming;
  if (!inverse) return { glyph: blockGlyphOf(union) ?? next, inverse: false };
  // 并集占满整格时没有补字形，直接写正形整格
  if (union === FULL) return { glyph: '█', inverse: false };
  return { glyph: blockGlyphOf(FULL ^ union) ?? next, inverse: true };
};
