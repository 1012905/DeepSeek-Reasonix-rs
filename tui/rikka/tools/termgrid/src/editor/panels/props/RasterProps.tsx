import { useMemo } from 'react';
import { isBlankStyle, type RasterLayer, type Rect } from '../../../types';
import { aggregateRasterStyle } from '../../model/regionStyle';
import { useEditor } from '../../store';
import { StyleField } from '../../controls';

interface RasterPropsProps {
  layer: RasterLayer;
  bounds: Rect;
  locked: boolean;
}

interface RasterStyleEditorProps {
  layer: RasterLayer;
  locked: boolean;
  count: number;
}

// 栅格图层：有内容的单元格数、范围与聚合样式
export function RasterProps({ layer, bounds, locked }: RasterPropsProps) {
  const count = Object.values(layer.cells).filter((cell) => !isBlankStyle(cell)).length;

  return (
    <>
      <dl className="ed-props-meta">
        <dt>单元格</dt><dd>{count}</dd>
        <dt>范围</dt><dd>{bounds.w} × {bounds.h} @ {bounds.x},{bounds.y}</dd>
      </dl>
      <RasterStyleEditor layer={layer} locked={locked} count={count} />
    </>
  );
}

// 栅格图层样式：与选区样式同一套控件，按有数据的格子聚合，不一致显示多值
function RasterStyleEditor({ layer, locked, count }: RasterStyleEditorProps) {
  const s = useEditor();
  const aggregated = useMemo(() => aggregateRasterStyle(layer), [layer, s.rev]);

  if (locked) return <p className="ed-hint">图层已锁定，解锁后才能改样式</p>;
  if (!count) return <p className="ed-hint">图层还没有内容，绘制后再编辑样式</p>;

  return (
    <>
      <div className="ed-sub-label">图层样式</div>
      <StyleField
        value={aggregated.value}
        mixed={aggregated.mixed}
        section="props"
        onChange={(patch) => s.patchRasterStyle(layer.id, patch)}
      />
    </>
  );
}
