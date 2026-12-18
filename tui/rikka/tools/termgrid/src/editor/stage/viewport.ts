import { useCallback, useEffect, useRef, useState } from 'react';
import type { RefObject } from 'react';
import { metricsFor } from '../../core/geometry';
import { fontSizeOf, useEditor } from '../store';
import { clampZoom } from '../model/grid';

const ZOOM_STEP = 0.05;

interface ViewportParams {
  stageRef: RefObject<HTMLElement>;
  artboardRef: RefObject<HTMLDivElement>;
  cols: number;
  rows: number;
}

// 视口：以光标为锚的缩放、居中、适配与空格/中键平移
export const useViewport = ({ stageRef, artboardRef, cols, rows }: ViewportParams) => {
  const [spaceDown, setSpaceDown] = useState(false);
  const [panning, setPanning] = useState(false);
  const panRef = useRef<{ startX: number; startY: number; left: number; top: number } | null>(null);

  const zoomAt = useCallback((clientX: number, clientY: number, deltaY: number) => {
    const state = useEditor.getState();
    const prev = state.zoom;
    const next = clampZoom(prev + (deltaY < 0 ? ZOOM_STEP : -ZOOM_STEP));
    if (next === prev) return;
    const art = artboardRef.current;
    const stage = stageRef.current;
    if (!art || !stage) {
      state.setZoom(next);
      return;
    }
    const before = art.getBoundingClientRect();
    const ox = clientX - before.left;
    const oy = clientY - before.top;
    const ratio = next / prev;
    state.setZoom(next);
    requestAnimationFrame(() => {
      const after = art.getBoundingClientRect();
      stage.scrollLeft += after.left - (clientX - ox * ratio);
      stage.scrollTop += after.top - (clientY - oy * ratio);
    });
  }, [artboardRef, stageRef]);

  const centerScroll = useCallback(() => {
    requestAnimationFrame(() => {
      const stage = stageRef.current;
      if (!stage) return;
      stage.scrollLeft = Math.max(0, (stage.scrollWidth - stage.clientWidth) / 2);
      stage.scrollTop = Math.max(0, (stage.scrollHeight - stage.clientHeight) / 2);
    });
  }, [stageRef]);

  const fitToView = useCallback(() => {
    const stage = stageRef.current;
    if (!stage) return;
    const m = metricsFor(fontSizeOf(useEditor.getState().project));
    const zoomX = (stage.clientWidth - 96) / (cols * m.cellW);
    const zoomY = (stage.clientHeight - 104) / (rows * m.cellH);
    const next = clampZoom(Math.min(zoomX, zoomY));
    useEditor.getState().setZoom(next);
    centerScroll();
  }, [stageRef, cols, rows, centerScroll]);

  const zoom100 = useCallback(() => {
    useEditor.getState().setZoom(1);
    centerScroll();
  }, [centerScroll]);

  useEffect(() => {
    const el = stageRef.current;
    if (!el) return;
    const onWheel = (event: WheelEvent) => {
      if (!event.ctrlKey) return;
      event.preventDefault();
      zoomAt(event.clientX, event.clientY, event.deltaY);
    };
    el.addEventListener('wheel', onWheel, { passive: false });
    return () => el.removeEventListener('wheel', onWheel);
  }, [stageRef, zoomAt]);

  const startPan = (e: React.PointerEvent<HTMLElement>) => {
    if (!(spaceDown || e.button === 1)) return;
    const stage = stageRef.current;
    if (!stage) return;
    e.preventDefault();
    stage.setPointerCapture(e.pointerId);
    panRef.current = {
      startX: e.clientX,
      startY: e.clientY,
      left: stage.scrollLeft,
      top: stage.scrollTop,
    };
    setPanning(true);
  };

  const movePan = (e: React.PointerEvent<HTMLElement>) => {
    const pan = panRef.current;
    const stage = stageRef.current;
    if (!pan || !stage) return;
    stage.scrollLeft = pan.left - (e.clientX - pan.startX);
    stage.scrollTop = pan.top - (e.clientY - pan.startY);
  };

  const endPan = (e: React.PointerEvent<HTMLElement>) => {
    const stage = stageRef.current;
    if (stage?.hasPointerCapture(e.pointerId)) stage.releasePointerCapture(e.pointerId);
    panRef.current = null;
    setPanning(false);
  };

  return {
    spaceDown, setSpaceDown, panning,
    zoomAt, centerScroll, fitToView, zoom100,
    startPan, movePan, endPan,
  };
};
