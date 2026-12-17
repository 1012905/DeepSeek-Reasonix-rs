// 5×7 ASCII 点阵：来自 Adafruit GFX classic font（MIT），覆盖可打印 ASCII 0x20–0x7E
// 每字 5 列，列字节 bit0 在顶；宽度按墨迹裁到 1–5 列，空格固定 2 列
const FONT_HEX = `
  0000000000 00005f0000 0007000700 147f147f14 242a7f2a12 2313086462 3649562050 0008070300
  001c224100 0041221c00 2a1c7f1c2a 08083e0808 0080703000 0808080808 0000606000 2010080402
  3e5149453e 00427f4000 7249494946 2141494d33 1814127f10 2745454539 3c4a494931 4121110907
  3649494936 464949291e 0000140000 0040340000 0008142241 1414141414 0041221408 0201590906
  3e415d594e 7c1211127c 7f49494936 3e41414122 7f4141413e 7f49494941 7f09090901 3e41415173
  7f0808087f 00417f4100 2040413f01 7f08142241 7f40404040 7f021c027f 7f0408107f 3e4141413e
  7f09090906 3e4151215e 7f09192946 2649494932 03017f0103 3f4040403f 1f2040201f 3f4038403f
  6314081463 0304780403 6159494d43 007f414141 0204081020 004141417f 0402010204 4040404040
  0003070800 2054547840 7f28444438 3844444428 384444287f 3854545418 00087e0902 18a4a49c78
  7f08040478 00447d4000 2040403d00 7f10284400 00417f4000 7c04780478 7c08040478 3844444438
  fc18242418 18242418fc 7c08040408 4854545424 04043f4424 3c4040207c 1c2040201c 3c4030403c
  4428102844 4c9090907c 4464544c44 0008364100 0000770000 0041360800 0201020402
`;

export interface ArtGlyph {
  rows: string[];
  width: number;
}

const GLYPH_COUNT = 0x7f - 0x20;
const rawTokens = FONT_HEX.trim().split(/\s+/);

const buildGlyph = (token: string, code: number): ArtGlyph => {
  const bytes = [
    parseInt(token.slice(0, 2), 16),
    parseInt(token.slice(2, 4), 16),
    parseInt(token.slice(4, 6), 16),
    parseInt(token.slice(6, 8), 16),
    parseInt(token.slice(8, 10), 16),
  ];
  const rows: string[] = [];
  for (let row = 0; row < 7; row += 1) {
    rows.push(Array.from({ length: 5 }, (_, col) => (
      (bytes[col] >> row) & 1 ? '#' : '.'
    )).join(''));
  }
  const inkColumns = [0, 1, 2, 3, 4].filter((col) => (
    rows.some((row) => row[col] === '#')
  ));
  if (!inkColumns.length) {
    const width = code === 0x20 ? 2 : 1;
    return { rows: Array.from({ length: 7 }, () => '.'.repeat(width)), width };
  }
  const left = inkColumns[0];
  const right = inkColumns[inkColumns.length - 1];
  return {
    rows: rows.map((row) => row.slice(left, right + 1)),
    width: right - left + 1,
  };
};

const GLYPHS: ArtGlyph[] = Array.from({ length: GLYPH_COUNT }, (_, index) => (
  buildGlyph(rawTokens[index] ?? '0000000000', 0x20 + index)
));

// 可打印 ASCII 之外统一落到问号，保证排版宽度稳定
export const artGlyphOf = (ch: string): ArtGlyph => {
  const code = ch.codePointAt(0) ?? 0x3f;
  if (code < 0x20 || code > 0x7e) return GLYPHS[0x3f - 0x20];
  return GLYPHS[code - 0x20];
};
