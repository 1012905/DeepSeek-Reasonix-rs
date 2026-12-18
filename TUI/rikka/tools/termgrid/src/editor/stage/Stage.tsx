import { useEffect, useLayoutEffect, useMemo, useRef, useState } from 'react';
import { activeCanvasOf, activeLayerOf, fontSizeOf, selectedLayersOf, useActiveTheme, useEditor } from '../store';
import { paintLeftRuler, paintOverlay, paintTopRuler, renderEditorCanvas } from './scene';
import type { OverlayPreview, OverlaySelection } from './scene';
import { metricsFor, unionRect } from '../../core/geometry';
import { layerBounds } from '../../core/composite';
import { contextOf, findLayer, isLocked, isVisible } from '../model/tree';
import { handlePoints, moveHandlePoint } from '../model/handles';
import type { HandlePoint, MoveHandlePoint } from '../model/handles';
import type { Point } from '../model/grid';
import type { Rect, RowBand } from '../../types';
import { cellKey, isBlankStyle } from '../../types';
import type { Theme } from '../../themes';
import { topLayerAt } from './hit';
import { createStagePointer } from './pointer';
import type { Drag, PenPreview } from './pointer';
import { cancelLine, finishLine, lineDraftPreview } from './lineDraft';
import type { LineDraft } from './lineDraft';
import { fillPreviewKey } from '../model/fillPen';
import { useViewport } from './viewport';
import TextEditor from './TextEditor';
import { isEditableTarget, matchShortcut } from '../keys/shortcuts';

// 上次绘制的关键参数：全等才敢只重画脏区
interface PaintedParams {
  canvasId: string;
  cols: number;
  rows: number;
  fontSize: number;
  zoom: number;
  dpr: number;
  showGrid: boolean;
  scanlines: boolean;
  markEmpty: boolean;
  theme: Theme;
}

const sameParams = (a: PaintedParams, b: PaintedParams) => a.canvasId === b.canvasId
  && a.cols === b.cols && a.rows === b.rows && a.fontSize === b.fontSize
  && a.zoom === b.zoom && a.dpr === b.dpr
  && a.showGrid === b.showGrid && a.scanlines === b.scanlines && a.markEmpty === b.markEmpty
  && a.theme === b.theme;

// 脏区滚成行带再重画：横向整行，纵向上下各多一行
// 横向裁到任意列会切掉跨格字形：宽字符占两格，被切的半格没有任何后继重画能补回来
// 纵向多一行兜住上下标溢出与字形降部
const bandOf = (rect: Rect, rows: number): RowBand => {
  const y = Math.max(0, rect.y - 1);
  return { y, h: Math.min(rows, rect.y + rect.h + 1) - y };
};

// 舞台容器：画布、标尺、覆盖层的绘制时机与视口手势
export default function Stage() {
  const s = useEditor();
  const canvas = activeCanvasOf(s.project);
  const theme = useActiveTheme();
  const fontSize = fontSizeOf(s.project);
  const metrics = useMemo(() => metricsFor(fontSize), [fontSize]);
  const [dpr, setDpr] = useState(() => window.devicePixelRatio || 1);
  const [preview, setPreview] = useState<OverlayPreview | null>(null);
  const [phase, setPhase] = useState(0);
  const [cursor, setCursor] = useState('default');
  const [penPreview, setPenPreview] = useState<PenPreview | null>(null);

  const mainRef = useRef<HTMLCanvasElement>(null);
  const overlayRef = useRef<HTMLCanvasElement>(null);
  const topRulerRef = useRef<HTMLCanvasElement>(null);
  const leftRulerRef = useRef<HTMLCanvasElement>(null);
  const stageRef = useRef<HTMLElement>(null);
  const artboardRef = useRef<HTMLDivElement>(null);
  const dragRef = useRef<Drag | null>(null);
  const pendingLineRef = useRef<LineDraft | null>(null);
  const hoverRef = useRef<Point | null>(null);
  const hoverFracRef = useRef<{ key: string; frac: { fx: number; fy: number } } | null>(null);
  const hoverLayerRef = useRef<string | null>(null);
  const paintedRef = useRef<PaintedParams | null>(null);
  const restoringScrollRef = useRef(false);

  const {
    spaceDown, setSpaceDown, panning,
    fitToView, zoom100, startPan, movePan, endPan,
  } = useViewport({ stageRef, artboardRef, cols: canvas.cols, rows: canvas.rows });

  // 视图快捷键走 ref：keydown 只注册一次，画布尺寸变化不能把监听重排到 app 快捷键之后
  const fitRef = useRef(fitToView);
  fitRef.current = fitToView;
  const zoomRef = useRef(zoom100);
  zoomRef.current = zoom100;

  const artW = canvas.cols * metrics.cellW * s.zoom;
  const artH = canvas.rows * metrics.cellH * s.zoom;

  const selectedLayers = useMemo(
    () => selectedLayersOf(canvas, s.selectedIds),
    [canvas, s.selectedIds, s.rev],
  );
  const selectedRects = useMemo(
    () => selectedLayers.map((layer) => layerBounds(layer, fontSize)).filter((rect) => rect.w > 0 && rect.h > 0),
    [selectedLayers, fontSize, s.rev],
  );
  const selectionUnion = useMemo(() => unionRect(selectedRects), [selectedRects]);
  const activeLayer = activeLayerOf(s.project, s.activeLayerId);
  const contextLayers = useMemo(
    () => contextOf(canvas, s.groupPath).layers,
    [canvas, s.groupPath, s.rev],
  );
  const insideGroup = s.groupPath.length > 0;
  const handles = useMemo<HandlePoint[] | null>(() => {
    if (s.selectedIds.length !== 1 || !activeLayer || !selectionUnion) return null;
    if (
      activeLayer.type === 'raster'
      || activeLayer.type === 'group'
      || isLocked(canvas, activeLayer.id)
      || !isVisible(canvas, activeLayer.id)
    ) return null;
    if (activeLayer.type === 'line' && selectionUnion.w <= 1 && selectionUnion.h <= 1) return null;
    const axes = activeLayer.type === 'text'
      ? 'horizontal'
      : activeLayer.type === 'line'
        ? (selectionUnion.h <= 1 ? 'horizontal' : selectionUnion.w <= 1 ? 'vertical' : 'full')
        : 'full';
    return handlePoints(selectionUnion, axes);
  }, [s.selectedIds.length, activeLayer, selectionUnion, canvas]);

  // 小选区没有好抓的拖动空间时，框外挂一个四向移动手柄
  const moveHandle = useMemo<MoveHandlePoint | null>(() => {
    if (s.selectedIds.length !== 1 || !activeLayer || !selectionUnion) return null;
    if (isLocked(canvas, activeLayer.id) || !isVisible(canvas, activeLayer.id)) return null;
    return moveHandlePoint(selectionUnion, metrics.cellW, metrics.cellH, s.zoom, artW, artH);
  }, [s.selectedIds.length, activeLayer, selectionUnion, canvas, metrics, s.zoom, artW, artH]);

  const hoverLayer = s.hoverLayerId ? findLayer(canvas.layers, s.hoverLayerId) : null;
  const hoverRect = useMemo(() => {
    if (!hoverLayer || !isVisible(canvas, hoverLayer.id)) return null;
    if (s.selectedIds.includes(hoverLayer.id)) return null;
    const rect = layerBounds(hoverLayer, fontSize);
    return rect.w > 0 && rect.h > 0 ? rect : null;
  }, [hoverLayer, s.selectedIds, fontSize, s.rev, canvas]);

  // 填充模式的首笔预览要跟着目标格是否为空走；非栅格与空格都按空处理
  const hoverEmpty = useMemo(() => {
    if (!s.hover || s.tool !== 'pencil' || s.penMode !== 'fill') return false;
    const layer = activeLayerOf(s.project, s.activeLayerId);
    if (!layer || layer.type !== 'raster') return true;
    const cell = layer.cells[cellKey(s.hover.x, s.hover.y)];
    return !cell || isBlankStyle(cell) || cell.ch === ' ' || cell.ch === '';
  }, [s.hover, s.tool, s.penMode, s.project, s.activeLayerId, s.rev]);

  const selectionView = useMemo<OverlaySelection>(() => ({
    rects: selectedRects,
    union: selectionUnion,
    handles,
    moveHandle,
    label: selectionUnion
      ? `${selectionUnion.w} × ${selectionUnion.h}${selectedLayers.length > 1 ? ` · ${selectedLayers.length}` : ''}`
      : null,
    multi: selectedLayers.length > 1,
  }), [selectedRects, selectionUnion, handles, moveHandle, selectedLayers.length]);

  useEffect(() => {
    const onResize = () => setDpr(window.devicePixelRatio || 1);
    window.addEventListener('resize', onResize);
    return () => window.removeEventListener('resize', onResize);
  }, []);

  useEffect(() => {
    if (!s.region) return;
    const timer = window.setInterval(() => setPhase((p) => p + 1), 130);
    return () => window.clearInterval(timer);
  }, [s.region]);

  useEffect(() => {
    const el = mainRef.current;
    if (!el) return;
    // 只取一次：参数变了这块钱就作废，不能留在闭包里给下一次用
    const dirty = useEditor.getState().takeRepaintArea(s.project);
    const next: PaintedParams = {
      canvasId: canvas.id,
      cols: canvas.cols,
      rows: canvas.rows,
      fontSize,
      zoom: s.zoom,
      dpr,
      showGrid: s.showGrid,
      scanlines: s.scanlines,
      markEmpty: s.markEmpty,
      theme,
    };
    const painted = paintedRef.current;
    const band = painted && sameParams(painted, next) && dirty
      ? bandOf(dirty, canvas.rows)
      : undefined;
    renderEditorCanvas(el, s.project, canvas.id, theme, {
      zoom: s.zoom,
      dpr,
      showGrid: s.showGrid,
      scanlines: s.scanlines,
      markEmpty: s.markEmpty,
      band,
    });
    paintedRef.current = next;
  }, [s.project, s.rev, canvas.id, theme, s.zoom, dpr, s.showGrid, s.scanlines, s.markEmpty]);

  useEffect(() => {
    if (!overlayRef.current) return;
    paintOverlay(overlayRef.current, {
      cols: canvas.cols,
      rows: canvas.rows,
      metrics,
      theme,
      zoom: s.zoom,
      dpr,
      brush: s.brush,
      brushSize: s.brushSize,
      penMode: s.penMode,
      fillPen: s.fillPen,
      shadePen: s.shadePen,
      tool: s.tool,
      region: s.region,
      preview,
      hover: s.hover,
      hoverFrac: s.hoverFrac,
      hoverEdge: penPreview?.edge ?? null,
      hoverLevel: penPreview?.level ?? null,
      hoverFirst: penPreview ? penPreview.mode === 'first' : true,
      hoverEmpty,
      phase,
      ghost: s.tool === 'pencil',
      selection: selectionView,
      hoverRect,
    });
  }, [
    s.rev, s.region, s.hover, s.hoverFrac, s.brush, s.brushSize, s.penMode, s.fillPen, s.shadePen,
    s.tool, s.zoom, dpr, metrics, theme, preview, phase, hoverEmpty, penPreview,
    canvas.cols, canvas.rows, selectionView, hoverRect,
  ]);

  useEffect(() => {
    if (topRulerRef.current) paintTopRuler(topRulerRef.current, canvas.cols, metrics, s.zoom, dpr);
    if (leftRulerRef.current) paintLeftRuler(leftRulerRef.current, canvas.rows, metrics, s.zoom, dpr);
  }, [canvas.cols, canvas.rows, metrics, s.zoom, dpr]);

  useEffect(() => {
    const onKeyDown = (e: KeyboardEvent) => {
      const target = e.target as HTMLElement | null;
      if (isEditableTarget(target)) return;
      if (e.code === 'Space' && !e.repeat) {
        e.preventDefault();
        setSpaceDown(true);
        return;
      }
      if (e.key === 'Escape' && pendingLineRef.current) {
        e.preventDefault();
        e.stopImmediatePropagation();
        cancelLine(pendingLineRef, setPreview, setCursor, '已取消线条');
        return;
      }
      if (e.key === 'Enter' && pendingLineRef.current?.kind === 'polyline') {
        e.preventDefault();
        e.stopImmediatePropagation();
        finishLine(pendingLineRef, setPreview, setCursor);
        return;
      }
      if (e.key === 'Backspace' && pendingLineRef.current) {
        e.preventDefault();
        e.stopImmediatePropagation();
        const draft = pendingLineRef.current;
        if (draft.kind !== 'polyline') {
          cancelLine(pendingLineRef, setPreview, setCursor, '已取消线条');
          return;
        }
        const points = draft.points.slice(0, -1);
        if (!points.length) {
          cancelLine(pendingLineRef, setPreview, setCursor, '已取消线条');
        } else {
          const next: LineDraft = { ...draft, points, cursor: points[points.length - 1] };
          pendingLineRef.current = next;
          setPreview(lineDraftPreview(next));
        }
        return;
      }
      if (e.key === 'Escape') {
        const drag = dragRef.current;
        if (!drag || drag.kind === 'marquee' || drag.kind === 'region' || drag.kind === 'shape') {
          if (drag) {
            e.preventDefault();
            e.stopImmediatePropagation();
            dragRef.current = null;
            setPreview(null);
            setCursor('default');
          }
          return;
        }
        e.preventDefault();
        e.stopImmediatePropagation();
        const state = useEditor.getState();
        state.revert();
        if (drag.kind === 'regionMove') state.setRegion({ ...drag.baseRegion });
        dragRef.current = null;
        setPreview(null);
        setPenPreview(null);
        setCursor('default');
        return;
      }
      const viewShortcut = matchShortcut(e, 'stage');
      if (!viewShortcut) return;
      e.preventDefault();
      if (viewShortcut === 'view.fit') fitRef.current();
      else zoomRef.current();
    };
    const onKeyUp = (e: KeyboardEvent) => {
      if (e.code === 'Space') setSpaceDown(false);
    };
    const onBlur = () => setSpaceDown(false);
    window.addEventListener('keydown', onKeyDown);
    window.addEventListener('keyup', onKeyUp);
    window.addEventListener('blur', onBlur);
    return () => {
      window.removeEventListener('keydown', onKeyDown);
      window.removeEventListener('keyup', onKeyUp);
      window.removeEventListener('blur', onBlur);
    };
  }, []);

  // 换工具 / 换线种 / 换画布都清掉未收尾的线，避免点落到别的画布上
  useEffect(() => {
    if (s.tool !== 'line' && pendingLineRef.current) {
      cancelLine(pendingLineRef, setPreview, setCursor);
    }
  }, [s.tool]);

  useEffect(() => {
    const draft = pendingLineRef.current;
    if (draft && draft.kind !== s.lineKind) {
      cancelLine(pendingLineRef, setPreview, setCursor);
    }
  }, [s.lineKind]);

  useEffect(() => {
    if (pendingLineRef.current) cancelLine(pendingLineRef, setPreview, setCursor);
  }, [canvas.id]);

  // 换画布或首次挂载时恢复本机记下的滚动位置；布局稳定后再落一次
  useLayoutEffect(() => {
    const stage = stageRef.current;
    const saved = useEditor.getState().canvasScroll[canvas.id];
    if (!stage || !saved) return;
    // 换画布时旧位置可能被浏览器夹取并触发 scroll，先挡住，避免把新画布的记录盖掉
    restoringScrollRef.current = true;
    const restore = () => {
      stage.scrollLeft = saved.left;
      stage.scrollTop = saved.top;
    };
    restore();
    const frame = requestAnimationFrame(() => {
      restore();
      restoringScrollRef.current = false;
    });
    return () => {
      cancelAnimationFrame(frame);
      restoringScrollRef.current = false;
    };
  }, [canvas.id]);

  const onHover = (p: Point | null, frac: { fx: number; fy: number } | null) => {
    const state = useEditor.getState();
    if (hoverRef.current?.x !== p?.x || hoverRef.current?.y !== p?.y) {
      hoverRef.current = p;
      state.setHover(p);
    }
    // 幽灵字只看字形与 inverse：同字形的移动不写 store，避免逐像素重渲染与整幅重画
    const key = frac && state.tool === 'pencil' && state.penMode === 'fill'
      ? fillPreviewKey(state.fillPen.nib, frac.fx, frac.fy)
      : null;
    if (key !== (hoverFracRef.current?.key ?? null)) {
      hoverFracRef.current = key && frac ? { key, frac } : null;
      state.setHoverFrac(key && frac ? frac : null);
    }
    if (state.tool === 'select') {
      const current = activeCanvasOf(state.project);
      const hit = p
        ? topLayerAt(current, fontSizeOf(state.project), p, contextOf(current, state.groupPath).layers, state.groupPath.length > 0, state.rev)
        : null;
      if (hoverLayerRef.current !== (hit?.id ?? null)) {
        hoverLayerRef.current = hit?.id ?? null;
        state.setHoverLayer(hit?.id ?? null);
      }
    }
  };

  const pointer = createStagePointer({
    canvas,
    metrics,
    zoom: s.zoom,
    overlayRef,
    dragRef,
    handles,
    activeLayer,
    selectionUnion,
    moveHandle,
    context: contextLayers,
    spaceDown,
    pendingLineRef,
    onHover,
    setPreview,
    setPenPreview,
    setCursor,
    insideGroup,
  });

  const onStagePointerDown = (e: React.PointerEvent<HTMLElement>) => {
    startPan(e);
    if (e.button !== 0 || spaceDown || e.shiftKey) return;
    const state = useEditor.getState();
    if (state.tool !== 'select') return;
    if ((e.target as HTMLElement).closest('.ed-artboard')) return;
    if (state.editingTextId) (document.activeElement as HTMLElement | null)?.blur();
    state.exitAllGroups();
  };

  const effectiveCursor = panning ? 'grabbing' : spaceDown ? 'grab' : cursor;

  return (
    <section
      className="ed-stage"
      ref={stageRef}
      onScroll={(e) => {
        if (restoringScrollRef.current) return;
        useEditor.getState().setCanvasScroll(canvas.id, e.currentTarget.scrollLeft, e.currentTarget.scrollTop);
      }}
      onPointerDown={onStagePointerDown}
      onPointerMove={movePan}
      onPointerUp={endPan}
      onPointerCancel={endPan}
    >
      <div className="ed-stage-scroll">
        <div className="ed-board">
          <div className="ed-ruler-corner" />
          <canvas ref={topRulerRef} className="ed-ruler-top" />
          <canvas ref={leftRulerRef} className="ed-ruler-left" />
          <div className="ed-artboard" ref={artboardRef} style={{ width: artW, height: artH }}>
            <canvas ref={mainRef} className="ed-canvas" />
            <canvas
              ref={overlayRef}
              className="ed-overlay"
              style={{ cursor: effectiveCursor }}
              tabIndex={0}
              onPointerDown={pointer.onPointerDown}
              onPointerMove={pointer.onPointerMove}
              onPointerUp={pointer.onPointerUp}
              onPointerCancel={pointer.onPointerCancel}
              onPointerLeave={() => {
                if (!dragRef.current) {
                  const draft = pendingLineRef.current;
                  if (draft) {
                    const next: LineDraft = { ...draft, cursor: null };
                    pendingLineRef.current = next;
                    setPreview(lineDraftPreview(next));
                  }
                  hoverRef.current = null;
                  hoverFracRef.current = null;
                  setPenPreview(null);
                  setCursor('default');
                  useEditor.getState().setHover(null);
                  useEditor.getState().setHoverLayer(null);
                  hoverLayerRef.current = null;
                }
              }}
              onDoubleClick={pointer.onDoubleClick}
            />
            <TextEditor zoom={s.zoom} />
          </div>
        </div>
      </div>
    </section>
  );
}
