import {
  useCallback,
  useEffect,
  useRef,
  useState,
  type PointerEvent as ReactPointerEvent,
} from 'react';

interface DragState<T> {
  item: T;
  id: string;
  pointerId: number;
  startX: number;
  startY: number;
  active: boolean;
}

export interface PresetDropTarget {
  id: string;
  after: boolean;
}

export interface PresetDrag<T> {
  dragId: string | null;
  dropTarget: PresetDropTarget | null;
  start: (item: T, event: ReactPointerEvent<HTMLButtonElement>) => void;
  move: (event: ReactPointerEvent<HTMLButtonElement>) => void;
  end: (event: ReactPointerEvent<HTMLButtonElement>) => void;
  cancel: () => void;
  consumeClickSuppression: () => boolean;
}

// 预设条目拖拽：4px 起拖、指针捕获、按落点左右半区判定前后、落点或取消后抑制一次点击
export function usePresetDrag<T extends { id: string }>(
  items: T[],
  onMove: (from: T, to: T, after: boolean) => void,
): PresetDrag<T> {
  const dragRef = useRef<DragState<T> | null>(null);
  const dropRef = useRef<PresetDropTarget | null>(null);
  const suppressClick = useRef(false);
  const [dragId, setDragId] = useState<string | null>(null);
  const [dropTarget, setDropTarget] = useState<PresetDropTarget | null>(null);

  const reset = useCallback(() => {
    dragRef.current = null;
    dropRef.current = null;
    setDragId(null);
    setDropTarget(null);
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || !dragRef.current) return;
      event.stopImmediatePropagation();
      // 取消后抬手仍会补一次 click，不抑制就等于把这条预设应用上去
      suppressClick.current = true;
      reset();
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [reset]);

  const start = (item: T, event: ReactPointerEvent<HTMLButtonElement>) => {
    if (event.button !== 0) return;
    // 上一次取消没等到 click（在窗口外抬手）时，别让它吃掉这一下
    suppressClick.current = false;
    dragRef.current = {
      item,
      id: item.id,
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      active: false,
    };
    event.currentTarget.setPointerCapture(event.pointerId);
  };

  const move = (event: ReactPointerEvent<HTMLButtonElement>) => {
    const state = dragRef.current;
    if (!state || state.pointerId !== event.pointerId) return;
    if (!state.active) {
      if (Math.hypot(event.clientX - state.startX, event.clientY - state.startY) < 4) return;
      state.active = true;
      setDragId(state.id);
    }
    const element = document
      .elementFromPoint(event.clientX, event.clientY)
      ?.closest<HTMLElement>('[data-preset-key]');
    if (!element) {
      dropRef.current = null;
      setDropTarget(null);
      return;
    }
    const id = element.dataset.presetKey ?? '';
    if (!id || id === state.id) {
      dropRef.current = null;
      setDropTarget(null);
      return;
    }
    const rect = element.getBoundingClientRect();
    const next = { id, after: event.clientX >= rect.left + rect.width / 2 };
    dropRef.current = next;
    setDropTarget(next);
  };

  const end = (event: ReactPointerEvent<HTMLButtonElement>) => {
    const state = dragRef.current;
    if (!state || state.pointerId !== event.pointerId) return;
    const drop = dropRef.current;
    if (state.active) {
      suppressClick.current = true;
      window.setTimeout(() => { suppressClick.current = false; }, 0);
      if (drop) {
        const target = items.find((item) => item.id === drop.id);
        if (target) onMove(state.item, target, drop.after);
      }
    }
    reset();
    // 释放捕获会触发 lostpointercapture，放在落点读取之后再放，避免清空拖拽状态
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
  };

  const consumeClickSuppression = () => {
    if (!suppressClick.current) return false;
    suppressClick.current = false;
    return true;
  };

  return { dragId, dropTarget, start, move, end, cancel: reset, consumeClickSuppression };
}
