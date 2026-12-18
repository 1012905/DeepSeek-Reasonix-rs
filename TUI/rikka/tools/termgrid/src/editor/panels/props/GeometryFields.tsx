import type { CanvasDoc, Layer, Rect } from '../../../types';
import { activeLayerOf, layerMinSize, useEditor } from '../../store';
import { NumberField } from '../../controls';

interface GeometryFieldsProps {
  layer: Layer;
  canvas: CanvasDoc;
  bounds: Rect;
  locked: boolean;
}

// 位置与尺寸：栅格和组只有位置，文本高度由排版决定，线的单格轴不可拉伸
export function GeometryFields({ layer, canvas, bounds, locked }: GeometryFieldsProps) {
  const s = useEditor();
  // 线宽高输入以 begin 快照为基准：编辑途中点集可能被临时压到单格，不能据此禁用
  const editBase = s.pending ? activeLayerOf(s.pending, layer.id) : null;
  const lineBase = layer.type === 'line' ? (editBase?.type === 'line' ? editBase : layer) : null;
  const minW = layerMinSize(lineBase ?? layer, 'w');
  const minH = layerMinSize(lineBase ?? layer, 'h');
  const maxX = Math.max(0, canvas.cols - bounds.w);
  const maxY = Math.max(0, canvas.rows - Math.max(1, bounds.h));
  const maxW = Math.max(minW, canvas.cols - bounds.x);
  const maxH = Math.max(minH, canvas.rows - bounds.y);

  return (
    <>
      <div className="ed-field-row">
        <NumberField
          label="X"
          value={bounds.x}
          min={0}
          max={maxX}
          disabled={locked || bounds.w === 0}
          onChange={(v) => s.setLayerPosition(layer.id, 'x', v)}
        />
        <NumberField
          label="Y"
          value={bounds.y}
          min={0}
          max={maxY}
          disabled={locked || bounds.h === 0}
          onChange={(v) => s.setLayerPosition(layer.id, 'y', v)}
        />
      </div>

      {layer.type !== 'raster' && layer.type !== 'group' ? (
        <div className="ed-field-row">
          <NumberField
            label="宽"
            value={layer.type === 'text' && layer.w <= 0 ? bounds.w : layer.w}
            min={minW}
            max={maxW}
            disabled={locked || (lineBase !== null && lineBase.w <= 1)}
            onChange={(v) => s.setLayerSize(layer.id, 'w', v)}
          />
          {layer.type === 'text' ? (
            <label className="ed-field is-disabled">
              <span>高</span>
              <input type="number" value={bounds.h} disabled />
            </label>
          ) : (
            <NumberField
              label="高"
              value={layer.h}
              min={minH}
              max={maxH}
              disabled={locked || (lineBase !== null && lineBase.h <= 1)}
              onChange={(v) => s.setLayerSize(layer.id, 'h', v)}
            />
          )}
        </div>
      ) : null}
    </>
  );
}
