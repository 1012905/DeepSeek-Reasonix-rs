import { useEditor } from '../../store';
import { BrushSizeField } from './BrushSizeField';
import { FillPenOptions } from './FillPenOptions';
import { ShadeOptions } from './ShadeOptions';

// 画笔工具栏选项：模式分段常驻，自定义走粗细滑杆，填充走单色笔头摘要，阴影走字形摘要与独立色块
export function PencilOptions() {
  const penMode = useEditor((s) => s.penMode);
  const setPenMode = useEditor((s) => s.setPenMode);

  return (
    <>
      <span className="ed-options-sep" aria-hidden />
      <span className="ed-seg ed-pen-mode" role="group" aria-label="画笔模式">
        <button
          type="button"
          aria-pressed={penMode === 'custom'}
          className={penMode === 'custom' ? 'is-active' : ''}
          onClick={() => setPenMode('custom')}
        >
          自定义
        </button>
        <button
          type="button"
          aria-pressed={penMode === 'fill'}
          className={penMode === 'fill' ? 'is-active' : ''}
          onClick={() => setPenMode('fill')}
        >
          填充
        </button>
        <button
          type="button"
          aria-pressed={penMode === 'shade'}
          className={penMode === 'shade' ? 'is-active' : ''}
          onClick={() => setPenMode('shade')}
        >
          阴影
        </button>
      </span>
      {penMode === 'custom'
        ? <BrushSizeField title="整格方笔 1~5；格内细形状用填充笔" />
        : penMode === 'fill' ? <FillPenOptions /> : <ShadeOptions />}
    </>
  );
}
