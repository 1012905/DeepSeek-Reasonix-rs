import { useRef, useState, type PointerEvent as ReactPointerEvent } from 'react';
import { clamp } from '../../core/geometry';
import {
  SIDEBAR_COLLAPSE_PULL,
  SIDEBAR_DEFAULT_WIDTH,
  SIDEBAR_MAX_WIDTH,
  SIDEBAR_MIN_WIDTH,
  STAGE_MIN_WIDTH,
  type Side,
} from '../store/types';

// 侧栏手柄：拖动调宽，越过下限外 40px 收起；收起不结束拖拽，回拖到本栏下限恢复
// 隐藏态虚拟宽度从 0 起算，单击只按下、不展开，向内拖到下限才展开
export function SidebarResizer({
  side,
  width,
  otherWidth,
  hidden,
  onCollapse,
  onExpand,
  onChange,
}: {
  side: Side;
  width: number;
  otherWidth: number;
  hidden: boolean;
  onCollapse: () => void;
  onExpand: () => void;
  onChange: (width: number) => void;
}) {
  const [dragging, setDragging] = useState(false);
  const dragRef = useRef<{ startX: number; startWidth: number } | null>(null);

  const min = SIDEBAR_MIN_WIDTH[side];
  const limit = () => Math.min(SIDEBAR_MAX_WIDTH, window.innerWidth - otherWidth - STAGE_MIN_WIDTH);
  const inwardKey = side === 'left' ? 'ArrowRight' : 'ArrowLeft';

  const finishDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    dragRef.current = null;
    setDragging(false);
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    document.body.classList.remove('ed-dragging-x');
  };

  const endDrag = (event: ReactPointerEvent<HTMLDivElement>) => {
    if (!dragRef.current) return;
    finishDrag(event);
  };

  return (
    <div
      className={`ed-vresizer${dragging ? ' is-dragging' : ''}${hidden ? ' is-collapsed' : ''}`}
      role="separator"
      aria-orientation="vertical"
      aria-label={`${hidden ? '拖动展开' : '调整'}${side === 'left' ? '左' : '右'}栏`}
      aria-valuenow={hidden ? 0 : Math.round(width)}
      aria-valuemin={hidden ? 0 : min}
      aria-valuemax={SIDEBAR_MAX_WIDTH}
      tabIndex={0}
      title={hidden ? '已收起，向内拖动展开；双击恢复默认' : '拖动调整宽度，双击恢复默认'}
      onPointerDown={(event) => {
        if (event.button !== 0) return;
        event.preventDefault();
        event.currentTarget.setPointerCapture(event.pointerId);
        // 隐藏态从虚拟宽度 0 起算；若沿用记忆宽度，第一次 move 就会直接越过下限
        dragRef.current = { startX: event.clientX, startWidth: hidden ? 0 : width };
        setDragging(true);
        document.body.classList.add('ed-dragging-x');
      }}
      onPointerMove={(event) => {
        const drag = dragRef.current;
        if (!drag) return;
        const delta = event.clientX - drag.startX;
        const raw = side === 'left' ? drag.startWidth + delta : drag.startWidth - delta;
        if (hidden) {
          if (raw < min) return;
          onExpand();
          onChange(clamp(raw, min, Math.max(min, limit())));
          return;
        }
        if (raw <= min - SIDEBAR_COLLAPSE_PULL) {
          onChange(min);
          onCollapse();
          return;
        }
        onChange(clamp(raw, min, Math.max(min, limit())));
      }}
      onPointerUp={endDrag}
      onPointerCancel={endDrag}
      onLostPointerCapture={endDrag}
      onDoubleClick={() => {
        if (hidden) onExpand();
        onChange(SIDEBAR_DEFAULT_WIDTH);
      }}
      onKeyDown={(event) => {
        if (hidden) {
          if (event.key !== inwardKey) return;
          event.preventDefault();
          event.stopPropagation();
          onExpand();
          return;
        }
        if (event.key !== 'ArrowLeft' && event.key !== 'ArrowRight') return;
        event.preventDefault();
        event.stopPropagation();
        const step = (event.key === 'ArrowRight' ? 1 : -1) * (event.shiftKey ? 24 : 8);
        const next = side === 'left' ? width + step : width - step;
        onChange(clamp(next, min, Math.max(min, limit())));
      }}
    />
  );
}
