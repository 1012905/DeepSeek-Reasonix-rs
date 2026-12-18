import type { GroupLayer, Rect } from '../../../types';
import { useEditor } from '../../store';

interface GroupPropsProps {
  layer: GroupLayer;
  bounds: Rect;
  locked: boolean;
}

// 组合：成员数、范围与解组；组只整体移动
export function GroupProps({ layer, bounds, locked }: GroupPropsProps) {
  const ungroupSelected = useEditor((s) => s.ungroupSelected);

  return (
    <>
      <dl className="ed-props-meta">
        <dt>成员</dt><dd>{layer.children.length} 个图层</dd>
        <dt>范围</dt><dd>{bounds.w} × {bounds.h} @ {bounds.x},{bounds.y}</dd>
      </dl>
      <button
        type="button"
        className="ed-btn ed-btn-wide"
        disabled={locked}
        onClick={() => ungroupSelected()}
      >
        解散组合
      </button>
    </>
  );
}
