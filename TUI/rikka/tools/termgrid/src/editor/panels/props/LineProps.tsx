import type { LineLayer } from '../../../types';
import { useEditor } from '../../store';
import { StyleField } from '../../controls';

// 线：只管样式；种类与点数由图层名和头部图标带出
export function LineProps({ layer, locked }: { layer: LineLayer; locked: boolean }) {
  const s = useEditor();

  return (
    <>
      <div className="ed-sub-label">线样式</div>
      {locked ? <p className="ed-hint">图层已锁定，解锁后才能改样式</p> : (
        <StyleField
          value={layer.style}
          section="props"
          onChange={(patch) => s.patchStyle(layer.id, 'style', patch)}
        />
      )}
    </>
  );
}
