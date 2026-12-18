import { useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { clamp } from '../../core/geometry';
import { MAX_SECTION_HEIGHT, MIN_SECTION_HEIGHT } from '../store/types';

// 段顶边：只改本段高度；段底固定，下面的段不动，上面的段让位
export function PaneResizer({
  onResize,
}: {
  onResize: (height: number | null) => void;
}) {
  const [dragging, setDragging] = useState(false);
  const dragRef = useRef<{ startY: number; startHeight: number; max: number } | null>(null);

  const sectionOf = (handle: HTMLElement) => handle.parentElement;

  const maxHeight = (handle: HTMLElement) => {
    const section = sectionOf(handle);
    const group = section?.parentElement;
    if (!section || !group) return MAX_SECTION_HEIGHT;
    let used = 0;
    for (const sibling of group.children) {
      if (sibling === section || !(sibling instanceof HTMLElement)) continue;
      if (sibling.classList.contains('ed-section')) used += sibling.getBoundingClientRect().height;
    }
    return Math.max(MIN_SECTION_HEIGHT, group.clientHeight - used);
  };

  const endDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) return;
    dragRef.current = null;
    setDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    document.body.classList.remove('ed-dragging-y');
  };

  return (
    <div
      className={`ed-pane-resizer${dragging ? ' is-dragging' : ''}`}
      role="separator"
      aria-orientation="horizontal"
      aria-label="调整本段高度"
      tabIndex={0}
      title="拖动顶边调整本段高度，双击恢复自动"
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        const section = sectionOf(event.currentTarget);
        if (!section || section.classList.contains('is-collapsed')) return;
        event.currentTarget.focus();
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        dragRef.current = {
          startY: event.clientY,
          startHeight: section.getBoundingClientRect().height,
          max: maxHeight(event.currentTarget),
        };
        setDragging(true);
        document.body.classList.add('ed-dragging-y');
      }}
      onPointerMove={(event) => {
        const drag = dragRef.current;
        if (!drag) return;
        onResize(clamp(drag.startHeight - (event.clientY - drag.startY), MIN_SECTION_HEIGHT, drag.max));
      }}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onLostPointerCapture={endDrag}
      onDoubleClick={() => onResize(null)}
      onKeyDown={(event) => {
        if (event.key !== 'ArrowUp' && event.key !== 'ArrowDown') return;
        event.preventDefault();
        event.stopPropagation();
        const section = sectionOf(event.currentTarget);
        if (!section || section.classList.contains('is-collapsed')) return;
        const step = (event.key === 'ArrowUp' ? 1 : -1) * (event.shiftKey ? 24 : 8);
        onResize(clamp(
          section.getBoundingClientRect().height + step,
          MIN_SECTION_HEIGHT,
          maxHeight(event.currentTarget),
        ));
      }}
    />
  );
}
