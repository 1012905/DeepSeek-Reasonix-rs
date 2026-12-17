import { useEffect, useState } from 'react';
import { altEraser } from '../../model/grid';
import { useEditor } from '../../store';

// 橡皮模式：第二栏两段开关；按住 Alt 时同步显示临时切到的另一侧
export function EraserOptions() {
  const mode = useEditor((s) => s.eraserMode);
  const setMode = useEditor((s) => s.setEraserMode);
  const [altDown, setAltDown] = useState(false);

  useEffect(() => {
    // Alt 的 keyup 可能丢在切窗途中，blur 兜底复位
    const onKey = (event: KeyboardEvent) => {
      if (event.key === 'Alt') setAltDown(event.type === 'keydown');
    };
    const reset = () => setAltDown(false);
    window.addEventListener('keydown', onKey);
    window.addEventListener('keyup', onKey);
    window.addEventListener('blur', reset);
    return () => {
      window.removeEventListener('keydown', onKey);
      window.removeEventListener('keyup', onKey);
      window.removeEventListener('blur', reset);
    };
  }, []);

  // 显示的是落笔真正生效的模式；Alt 预览期间不响应点选，松开再改
  const effective = altEraser(altDown, mode);

  return (
    <>
      <span className="ed-options-sep" aria-hidden />
      <span className="ed-options-group">
        <span className="ed-options-label">模式</span>
        <span className="ed-seg">
          <button
            type="button"
            className={effective === 'clear' ? 'is-active' : ''}
            aria-pressed={effective === 'clear'}
            onClick={() => {
              if (!altDown) setMode('clear');
            }}
          >
            置空
          </button>
          <button
            type="button"
            className={effective === 'delete' ? 'is-active' : ''}
            aria-pressed={effective === 'delete'}
            onClick={() => {
              if (!altDown) setMode('delete');
            }}
          >
            删数据
          </button>
        </span>
      </span>
    </>
  );
}
