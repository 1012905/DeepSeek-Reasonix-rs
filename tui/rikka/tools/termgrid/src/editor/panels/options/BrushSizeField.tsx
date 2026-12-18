import { BRUSH_SIZES, brushSizeIndex, brushSizeLabel } from '../../model/brush';
import { useEditor } from '../../store';

// 第二栏的整格方笔粗细：自定义与阴影共用同一档位
export function BrushSizeField({ title = '整格方笔 1~5' }: { title?: string }) {
  const size = useEditor((s) => s.brushSize);
  const setBrushSize = useEditor((s) => s.setBrushSize);
  return (
    <label className="ed-options-field" title={title}>
      <span className="ed-options-label">粗细</span>
      <input
        className="ed-options-range"
        type="range"
        min={0}
        max={BRUSH_SIZES.length - 1}
        step={1}
        value={brushSizeIndex(BRUSH_SIZES, size)}
        aria-label="画笔粗细"
        onChange={(e) => setBrushSize(BRUSH_SIZES[Number(e.target.value)] ?? size)}
      />
      <span className="ed-options-value">{brushSizeLabel(size)}</span>
    </label>
  );
}
