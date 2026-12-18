import type { AttrStyle, CellStyle, ShapeKind, ShapeLayer, StrokeVariant } from '../../../types';
import { cellKey } from '../../../types';
import { buildShapeCells } from '../../../core/shape';
import { useActiveTheme } from '../../store';
import { CellPreview } from '../../ui';

const FILL_COLS = 4;
const FILL_ROWS = 2;
const FONT = 8;

const SWATCH: Record<ShapeKind, { cols: number; rows: number; font: number }> = {
  rect: { cols: 4, rows: 2, font: 8 },
  ellipse: { cols: 10, rows: 5, font: 5 },
  triangle: { cols: 7, rows: 4, font: 6 },
};

// 边框样张：按形状种类画迷你字形，线型取当前 variant 的真实字符
export function ShapeSwatch(
  { kind, variant, attrs }: { kind: ShapeKind; variant: StrokeVariant; attrs: AttrStyle },
) {
  const theme = useActiveTheme();
  const { cols, rows, font } = SWATCH[kind];
  const layer: ShapeLayer = {
    id: '',
    name: '',
    visible: true,
    locked: false,
    type: 'shape',
    kind,
    x: 0,
    y: 0,
    w: cols,
    h: rows,
    variant,
    frame: attrs,
    fill: null,
  };
  const cells = buildShapeCells(layer, cols, font);
  const grid = Array.from({ length: rows }, (_, j) =>
    Array.from({ length: cols }, (_, i) => cells[cellKey(i, j)] ?? {}));
  return (
    <CellPreview
      cells={grid}
      cols={cols}
      rows={rows}
      theme={theme}
      fontSize={font}
      dpr={2}
      className="ed-shape-swatch"
    />
  );
}

// 填充样张：两行 4 格铺同一个字符，缺省字符只留背景
export function FillSwatch({ style }: { style: CellStyle }) {
  const theme = useActiveTheme();
  const cell = { ...style, ch: style.ch ?? '' };
  const row = Array.from({ length: FILL_COLS }, () => cell);
  return (
    <CellPreview
      cells={[row, row]}
      cols={FILL_COLS}
      rows={FILL_ROWS}
      theme={theme}
      fontSize={FONT}
      dpr={2}
      className="ed-shape-swatch"
    />
  );
}
