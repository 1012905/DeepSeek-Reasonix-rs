import { strokeLabel, strokeVariantsFor } from '../../core/stroke';
import type { AttrStyle, CellStyle, ShapeLayer, StrokeVariant } from '../../types';
import { useEditor } from '../store';
import { ToolMenu } from '../ui';
import { AttrField, StyleField, StyleRow } from '../controls';

export type ShapeStyleMode = 'frame' | 'fill';

// 图形样式浮层：一次只编辑一种样式；新建图形编辑预设，带 layer 时编辑当前图层
export function ShapeStylePanel({
  mode,
  anchor,
  onClose,
  layer,
}: {
  mode: ShapeStyleMode;
  anchor: DOMRect;
  onClose: () => void;
  layer?: ShapeLayer;
}) {
  const frameBrush = useEditor((s) => s.frameBrush);
  const fillBrush = useEditor((s) => s.fillBrush);
  const shapeKind = useEditor((s) => s.shapeKind);
  const shapeVariants = useEditor((s) => s.shapeVariants);
  const setFrameBrush = useEditor((s) => s.setFrameBrush);
  const setFillBrush = useEditor((s) => s.setFillBrush);
  const setShapeVariant = useEditor((s) => s.setShapeVariant);
  const patchLayer = useEditor((s) => s.patchLayer);
  const patchStyle = useEditor((s) => s.patchStyle);
  const isFrame = mode === 'frame';
  const isLayer = !!layer;

  const kind = layer?.kind ?? shapeKind;
  const variants = strokeVariantsFor(kind);
  const variant = layer?.variant ?? shapeVariants[kind] ?? variants[0];
  const frame = layer ? (layer.frame ?? {}) : frameBrush;
  const fill = layer ? (layer.fill ?? {}) : fillBrush;

  const setVariant = (next: StrokeVariant) => {
    if (layer) patchLayer(layer.id, { variant: next });
    else setShapeVariant(next);
  };
  const setFrame = (patch: Partial<AttrStyle>) => {
    if (layer) patchStyle(layer.id, 'frame', patch);
    else setFrameBrush(patch);
  };
  const setFill = (patch: Partial<CellStyle>) => {
    if (layer) patchStyle(layer.id, 'fill', patch);
    else setFillBrush(patch);
  };

  return (
    <ToolMenu
      anchor={anchor}
      onClose={onClose}
      title={isFrame ? '边框样式' : '填充样式'}
      action={<span className="ed-type-chip">{isLayer ? '当前图层' : '新建图形'}</span>}
      wide
      start
      keepOpenOn=".ed-options-clip, .ed-modal-chars, .ed-cp, .ed-attr-flyout, [data-preset-overlay]"
    >
      <div className="ed-shape-style">
        {isFrame ? (
          <div className="ed-stack">
            <StyleRow label="线型">
              <select
                className="ed-style-select"
                value={variant}
                onChange={(event) => setVariant(event.target.value as StrokeVariant)}
              >
                {variants.map((variant) => (
                  <option key={variant} value={variant}>{strokeLabel(kind, variant)}</option>
                ))}
              </select>
            </StyleRow>
            <AttrField
              value={frame}
              section={isLayer ? 'props' : 'border'}
              onChange={setFrame}
            />
          </div>
        ) : (
          <StyleField
            value={fill}
            section={isLayer ? 'props' : 'fill'}
            onChange={setFill}
          />
        )}
      </div>
    </ToolMenu>
  );
}
