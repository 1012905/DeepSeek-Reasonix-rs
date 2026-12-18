import type { Dispatch, MutableRefObject, RefObject, SetStateAction } from 'react';
import type { CellStyle, CanvasDoc, EraserMode, FillPen, Layer, ProjectDoc, Rect, ShadePen } from '../../types';
import { cellKey, isBlankStyle } from '../../types';
import { useEditor, fontSizeOf, layerMinSize, selectedLayersOf } from '../store';
import { layerBounds, layerHitBounds } from '../../core/composite';
import { rectContains, rectsIntersect, unionRect } from '../../core/geometry';
import { artOriginFloor, contextOf, findLayer, isLocked, isVisible } from '../model/tree';
import type { TerminalMetrics } from '../../term/metrics';
import { handleCursor, clampMoveDelta, resizeRect } from '../model/handles';
import type { HandleId, HandlePoint, MoveHandlePoint } from '../model/handles';
import { edgeFor, type FillEdge, type FillLevel } from '../model/fillPen';
import { altEraser, fracInCell, normalizeRect, type Point } from '../model/grid';
import { segmentCells } from '../../core/line';
import { snapShapeRect } from '../model/shapeRect';
import type { OverlayPreview } from './scene';
import type { LineDraft, LineDraftRef } from './lineDraft';
import { cancelLine, finishLine, lineDraftPreview } from './lineDraft';
import { clampLinePoint, snapLineEnd } from '../model/lineSnap';
import {
  cellAt,
  countIntersect,
  handleAt,
  insideCanvas,
  moveHandleAt,
  SELECT_SLOP,
  selectedUnder,
  stageCursor,
  topLayerAt,
} from './hit';

export type Drag =
  | { kind: 'marquee'; start: Point; rect: Rect; baseIds: string[]; additive: boolean; moved: boolean; scope: Layer[] }
  | { kind: 'move'; start: Point; base: Layer[]; ids: string[]; hitId: string; alt: boolean; moved: boolean }
  | { kind: 'resize'; handle: HandleId; start: Point; base: Layer; baseRect: Rect; moved: boolean }
  | { kind: 'region'; start: Point; rect: Rect }
  | { kind: 'regionMove'; start: Point; baseRegion: Rect; baseCells: Record<string, CellStyle>; layerId: string; moved: boolean }
  | {
    kind: 'pencil';
    last: Point;
    pen: FillPen | null;
    shade: ShadePen | null;
    edge: FillEdge | null;
  }
  | { kind: 'erase'; last: Point; mode: EraserMode }
  | { kind: 'shape'; tool: 'shape' | 'text'; start: Point; rect: Rect };

export interface PenPreview {
  edge: FillEdge;
  mode: 'first' | 'stroke';
  level?: FillLevel;
}

export interface PointerContext {
  canvas: CanvasDoc;
  metrics: TerminalMetrics;
  zoom: number;
  overlayRef: RefObject<HTMLCanvasElement>;
  dragRef: MutableRefObject<Drag | null>;
  handles: HandlePoint[] | null;
  activeLayer: Layer | null;
  selectionUnion: Rect | null;
  moveHandle: MoveHandlePoint | null;
  context: Layer[];
  spaceDown: boolean;
  pendingLineRef: LineDraftRef;
  onHover: (p: Point | null, frac: { fx: number; fy: number } | null) => void;
  setPreview: (preview: OverlayPreview | null) => void;
  setPenPreview: (preview: PenPreview | null) => void;
  setCursor: Dispatch<SetStateAction<string>>;
  insideGroup: boolean;
}

// 指针状态机：按下决定本次拖拽属于哪种操作，移动.apply，抬起收尾入栈
export const createStagePointer = (ctx: PointerContext) => {
  const {
    canvas, metrics, zoom, overlayRef, dragRef, handles, activeLayer, selectionUnion,
    moveHandle, context, spaceDown, pendingLineRef, onHover, setPreview, setPenPreview, setCursor, insideGroup,
  } = ctx;

  const pointOf = (e: { clientX: number; clientY: number }) =>
    cellAt(overlayRef.current, e.clientX, e.clientY, metrics.cellW, metrics.cellH, zoom);

  // 画笔精度要看落点在格内的位置；格点换算与 cellAt 保持同一套比例
  const cellPosOf = (e: { clientX: number; clientY: number }) => {
    const rect = overlayRef.current?.getBoundingClientRect();
    if (!rect) return null;
    return {
      cx: (e.clientX - rect.left) / (metrics.cellW * zoom),
      cy: (e.clientY - rect.top) / (metrics.cellH * zoom),
    };
  };

  const fractionOf = (e: { clientX: number; clientY: number }) => {
    const pos = cellPosOf(e);
    if (!pos) return { fx: 0.5, fy: 0.5 };
    return { fx: pos.cx - Math.floor(pos.cx), fy: pos.cy - Math.floor(pos.cy) };
  };

  // 已选中对象按屏幕像素外扩命中，换算成当前缩放下每轴的格数
  const selectedPad = () => ({
    x: SELECT_SLOP / (metrics.cellW * zoom),
    y: SELECT_SLOP / (metrics.cellH * zoom),
  });

  const nearSelected = (
    e: { clientX: number; clientY: number },
    project: ProjectDoc,
    ids: string[],
    p: Point,
  ): Layer | null => {
    if (!insideCanvas(p, canvas.cols, canvas.rows)) return null;
    const pos = cellPosOf(e);
    if (!pos) return null;
    return selectedUnder(project, ids, { x: pos.cx, y: pos.cy }, selectedPad());
  };

  const handleNear = (clientX: number, clientY: number) =>
    handleAt(handles, overlayRef.current?.getBoundingClientRect() ?? null, clientX, clientY, metrics, zoom);

  const moveNear = (clientX: number, clientY: number) =>
    moveHandleAt(moveHandle, overlayRef.current?.getBoundingClientRect() ?? null, clientX, clientY);

  const beginMove = (ids: string[], hitId: string, alt: boolean, at: Point): boolean => {
    const current = selectedLayersOf(canvas, ids);
    if (!current.length) return false;
    dragRef.current = {
      kind: 'move',
      start: at,
      base: current.map((layer) => structuredClone(layer)),
      ids: current.map((layer) => layer.id),
      hitId,
      alt,
      moved: false,
    };
    setCursor('move');
    return true;
  };

  const resolveCursor = (e: { clientX: number; clientY: number }, p: Point): string => {
    const state = useEditor.getState();
    const inner = insideCanvas(p, canvas.cols, canvas.rows);
    const handle = state.tool === 'select' ? handleNear(e.clientX, e.clientY) : null;
    const overMove = state.tool === 'select' && moveNear(e.clientX, e.clientY);
    const overSelected = Boolean(nearSelected(e, state.project, state.selectedIds, p));
    const overRegion = Boolean(inner && state.region && rectContains(state.region, p.x, p.y));
    return stageCursor(state.tool, inner, handle, overMove, overSelected, overRegion);
  };

  const updateCursor = (e: { clientX: number; clientY: number }, p: Point) => {
    setCursor((prev) => {
      const next = resolveCursor(e, p);
      return prev === next ? prev : next;
    });
  };

  const onPointerDown = (e: React.PointerEvent<HTMLCanvasElement>) => {
    if (e.button !== 0 || spaceDown) return;
    const p = pointOf(e);
    const state = useEditor.getState();
    const tool = state.tool;
    e.currentTarget.focus({ preventScroll: true });

    if (state.editingTextId) {
      (document.activeElement as HTMLElement | null)?.blur();
    }

    if (tool === 'select') {
      if (moveNear(e.clientX, e.clientY) && activeLayer && !isLocked(canvas, activeLayer.id) && selectionUnion) {
        if (beginMove(state.selectedIds, activeLayer.id, e.altKey, p)) {
          e.currentTarget.setPointerCapture(e.pointerId);
          return;
        }
      }
      const handle = handleNear(e.clientX, e.clientY);
      if (handle && activeLayer && !isLocked(canvas, activeLayer.id) && selectionUnion) {
        e.currentTarget.setPointerCapture(e.pointerId);
        dragRef.current = {
          kind: 'resize',
          handle,
          start: p,
          base: structuredClone(activeLayer),
          baseRect: { ...selectionUnion },
          moved: false,
        };
        setCursor(handleCursor(handle));
        return;
      }
    }

    if (!insideCanvas(p, canvas.cols, canvas.rows)) return;
    e.currentTarget.setPointerCapture(e.pointerId);

    if (tool === 'select') {
      const before = useEditor.getState().selectedIds;
      const underBefore = e.shiftKey ? null : nearSelected(e, state.project, before, p);
      if (underBefore) {
        beginMove(before, underBefore.id, e.altKey, p);
        return;
      }

      const hitLayer = topLayerAt(canvas, fontSizeOf(state.project), p, context, insideGroup, state.rev);
      if (hitLayer) {
        if (e.shiftKey) {
          state.toggleSelection(hitLayer.id);
          return;
        }
        if (!state.selectedIds.includes(hitLayer.id)) state.selectLayer(hitLayer.id);
      } else {
        const scope = contextOf(canvas, state.groupPath);
        const entered = scope.group;
        const insideGroup = entered
          ? rectContains(layerBounds(entered, fontSizeOf(state.project)), p.x, p.y)
          : false;
        if (!insideGroup) {
          const rootHit = topLayerAt(canvas, fontSizeOf(state.project), p, canvas.layers, false, state.rev);
          if (rootHit) state.selectLayer(rootHit.id);
          else state.exitAllGroups();
        } else if (!e.shiftKey) {
          state.clearSelection();
        }
      }

      const under = nearSelected(e, state.project, useEditor.getState().selectedIds, p);
      if (under) {
        beginMove(useEditor.getState().selectedIds, under.id, e.altKey, p);
        return;
      }

      const scope = contextOf(canvas, useEditor.getState().groupPath).layers;
      const rect = normalizeRect(p, p, canvas.cols, canvas.rows);
      dragRef.current = {
        kind: 'marquee',
        start: p,
        rect,
        baseIds: e.shiftKey ? useEditor.getState().selectedIds : [],
        additive: e.shiftKey,
        moved: false,
        scope,
      };
      setPreview({ rect, mode: 'marquee', count: 0 });
      setCursor('default');
      return;
    }

    if (tool === 'line') {
      const lineKind = state.lineKind;
      const draft = pendingLineRef.current;
      // 直线要拖出画布也继续收移动，折线 / 贝塞尔保证抬笔不丢
      e.currentTarget.setPointerCapture(e.pointerId);
      if (!draft || draft.kind !== lineKind || lineKind === 'straight') {
        pendingLineRef.current = { kind: lineKind, points: [p], cursor: p };
        state.setStatus(
          lineKind === 'polyline'
            ? '点击添加折点，双击或 Enter 收尾；Esc 取消'
            : lineKind === 'bezier'
              ? '点击起点、控制点、终点；Esc 取消'
              : '拖拽画直线，Shift 吸附水平 / 垂直 / 对角',
        );
        setPreview(lineDraftPreview(pendingLineRef.current));
        setCursor('crosshair');
        return;
      }
      if (lineKind === 'polyline') {
        if (p.x === draft.points[draft.points.length - 1].x && p.y === draft.points[draft.points.length - 1].y) {
          return;
        }
        const next: LineDraft = { ...draft, points: [...draft.points, p], cursor: p };
        pendingLineRef.current = next;
        setPreview(lineDraftPreview(next));
        return;
      }
      if (draft.points.length === 1) {
        const next: LineDraft = { ...draft, points: [...draft.points, p], cursor: p };
        pendingLineRef.current = next;
        state.setStatus('再点终点完成曲线；Esc 取消');
        setPreview(lineDraftPreview(next));
        return;
      }
      if (draft.points.length === 2) {
        const next: LineDraft = { ...draft, points: [...draft.points, p], cursor: p };
        pendingLineRef.current = next;
        finishLine(pendingLineRef, setPreview, setCursor);
      }
      return;
    }

    if (tool === 'region') {
      const region = state.region;
      if (region && rectContains(region, p.x, p.y)) {
        const layer = findLayer(canvas.layers, state.activeLayerId ?? '');
        if (!layer || layer.type !== 'raster') {
          state.setStatus('区域内容只能在栅格图层上移动');
          return;
        }
        if (isLocked(canvas, layer.id)) {
          state.setStatus('图层已锁定');
          return;
        }
        dragRef.current = {
          kind: 'regionMove',
          start: p,
          baseRegion: { ...region },
          baseCells: structuredClone(layer.cells),
          layerId: layer.id,
          moved: false,
        };
        setCursor('move');
        return;
      }
      if (region) state.setRegion(null);
      const rect = normalizeRect(p, p, canvas.cols, canvas.rows);
      dragRef.current = { kind: 'region', start: p, rect };
      setPreview({ rect, mode: 'region' });
      setCursor('crosshair');
      return;
    }

    if (tool === 'pencil') {
      const f = fractionOf(e);
      const fill = state.penMode === 'fill';
      const pen = fill ? state.fillPen : null;
      const shade = state.penMode === 'shade' ? state.shadePen : null;
      const edge = pen ? edgeFor(pen.nib, f.fx, f.fy) : null;
      state.begin();
      dragRef.current = {
        kind: 'pencil',
        last: p,
        pen,
        shade,
        edge,
      };
      onHover(p, pen ? f : null);
      if (fill && pen) {
        const existing = activeLayer?.type === 'raster' ? activeLayer.cells[cellKey(p.x, p.y)] : undefined;
        const empty = !existing || isBlankStyle(existing) || existing.ch === ' ' || existing.ch === '';
        const thin = empty && (pen.nib.kind === 'height' || pen.nib.kind === 'width');
        if (edge) setPenPreview({ edge, mode: 'first', level: thin ? 1 : undefined });
        state.paintStamp(p.x, p.y, f.fx, f.fy, {
          mode: 'fill',
          pen,
          edge: edge ?? undefined,
          first: true,
        });
      } else if (shade) {
        setPenPreview(null);
        state.paintStamp(p.x, p.y, f.fx, f.fy, { mode: 'shade', shade });
      } else {
        setPenPreview(null);
        state.paintStamp(p.x, p.y, f.fx, f.fy);
      }
      return;
    }

    if (tool === 'eraser') {
      const mode = altEraser(e.altKey, state.eraserMode);
      state.begin();
      dragRef.current = { kind: 'erase', last: p, mode };
      onHover(p, null);
      state.eraseCell(p.x, p.y, mode);
      return;
    }

    if (tool === 'picker') {
      state.pickCell(p.x, p.y);
      return;
    }

    // 文本工具点已有艺术字：只选中并聚焦右栏内容，不再叠一层空艺术字
    if (tool === 'text') {
      const scope = contextOf(canvas, state.groupPath).layers;
      const hit = topLayerAt(canvas, fontSizeOf(state.project), p, scope, insideGroup, state.rev);
      if (hit && hit.type === 'text' && hit.art) {
        state.selectLayer(hit.id);
        state.focusTextContent(hit.id);
        return;
      }
    }

    const rect = normalizeRect(p, p, canvas.cols, canvas.rows);
    dragRef.current = { kind: 'shape', tool, start: p, rect };
    setPreview({ rect, mode: 'shape' });
    setCursor('crosshair');
  };

  const onPointerMove = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const p = pointOf(e);
    const inBounds = insideCanvas(p, canvas.cols, canvas.rows);
    const state = useEditor.getState();

    const pending = pendingLineRef.current;
    if (pending) {
      const target = clampLinePoint(p, canvas.cols, canvas.rows);
      const cursor = pending.kind === 'straight' && e.shiftKey
        ? snapLineEnd(pending.points[0], target, canvas.cols, canvas.rows)
        : target;
      if (!pending.cursor || pending.cursor.x !== cursor.x || pending.cursor.y !== cursor.y) {
        const next: LineDraft = { ...pending, cursor };
        pendingLineRef.current = next;
        setPreview(lineDraftPreview(next));
      }
      onHover(inBounds ? p : null, null);
      updateCursor(e, p);
      return;
    }

    if (!dragRef.current) {
      onHover(inBounds ? p : null, inBounds ? fractionOf(e) : null);
      const next = resolveCursor(e, p);
      setCursor((prev) => (prev === next ? prev : next));
      return;
    }

    const drag = dragRef.current;

    if (drag.kind === 'pencil') {
      const f = fractionOf(e);
      // 落笔前后预览都跟随指针，出画布即收起
      onHover(inBounds ? p : null, inBounds ? f : null);
      if (!inBounds) return;
      if (drag.pen) {
        if (drag.edge) setPenPreview({ edge: drag.edge, mode: 'stroke' });
        // 档位按指针在各自格内的位置取：上一格被拖出后收边到满档，不跟着当前格跳成 1/8
        const pos = cellPosOf(e);
        for (const pt of segmentCells(drag.last, p)) {
          if (!insideCanvas(pt, canvas.cols, canvas.rows)) continue;
          const frac = pos ? fracInCell(pos.cx, pos.cy, pt) : f;
          state.paintStamp(pt.x, pt.y, frac.fx, frac.fy, {
            mode: 'fill',
            pen: drag.pen,
            edge: drag.edge ?? undefined,
            first: false,
          });
        }
        drag.last = p;
        return;
      }
      if (drag.shade) {
        for (const pt of segmentCells(drag.last, p)) {
          if (insideCanvas(pt, canvas.cols, canvas.rows)) {
            state.paintStamp(pt.x, pt.y, f.fx, f.fy, { mode: 'shade', shade: drag.shade });
          }
        }
        drag.last = p;
        return;
      }
      for (const pt of segmentCells(drag.last, p)) {
        if (insideCanvas(pt, canvas.cols, canvas.rows)) {
          state.paintStamp(pt.x, pt.y, f.fx, f.fy);
        }
      }
      drag.last = p;
      return;
    }

    if (drag.kind === 'erase') {
      onHover(inBounds ? p : null, null);
      if (!inBounds) return;
      for (const pt of segmentCells(drag.last, p)) {
        if (insideCanvas(pt, canvas.cols, canvas.rows)) state.eraseCell(pt.x, pt.y, drag.mode);
      }
      drag.last = p;
      return;
    }

    if (drag.kind === 'marquee') {
      drag.rect = normalizeRect(drag.start, p, canvas.cols, canvas.rows);
      drag.moved = drag.rect.w > 1 || drag.rect.h > 1;
      setPreview({
        rect: drag.rect,
        mode: 'marquee',
        count: countIntersect(canvas, fontSizeOf(state.project), drag.rect, drag.scope),
      });
      return;
    }

    if (drag.kind === 'shape') {
      const rect = normalizeRect(drag.start, p, canvas.cols, canvas.rows);
      const snap = drag.tool === 'shape' && e.shiftKey && state.shapeKind !== 'rect';
      drag.rect = snap ? snapShapeRect(drag.start, p, canvas.cols, canvas.rows) : rect;
      setPreview({ rect: drag.rect, mode: 'shape' });
      return;
    }

    if (drag.kind === 'region') {
      drag.rect = normalizeRect(drag.start, p, canvas.cols, canvas.rows);
      setPreview({ rect: drag.rect, mode: 'region' });
      return;
    }

    if (drag.kind === 'move') {
      const rawDx = p.x - drag.start.x;
      const rawDy = p.y - drag.start.y;
      if (!drag.moved) {
        if (!rawDx && !rawDy) return;
        drag.moved = true;
        state.begin();
        if (drag.alt) {
          const copies = state.duplicateSelectionLive();
          drag.base = copies.map((layer) => structuredClone(layer));
          drag.ids = copies.map((layer) => layer.id);
        }
      }
      const bounds = unionRect(drag.base.map((layer) => layerBounds(layer, fontSizeOf(state.project))));
      if (!bounds) return;
      const delta = clampMoveDelta(
        bounds,
        rawDx,
        rawDy,
        canvas.cols,
        canvas.rows,
        artOriginFloor(drag.base),
      );
      for (const base of drag.base) state.applyLayerMove(base, delta.dx, delta.dy);
      return;
    }

    if (drag.kind === 'resize') {
      const dx = p.x - drag.start.x;
      const dy = p.y - drag.start.y;
      if (!drag.moved) {
        if (!dx && !dy) return;
        drag.moved = true;
        state.begin();
      }
      const minW = layerMinSize(drag.base, 'w');
      const minH = layerMinSize(drag.base, 'h');
      const rect = resizeRect(
        drag.baseRect, drag.handle, dx, dy, minW, minH, canvas.cols, canvas.rows,
      );
      state.applyLayerRect(drag.base, rect);
      return;
    }

    if (drag.kind === 'regionMove') {
      const dx = p.x - drag.start.x;
      const dy = p.y - drag.start.y;
      if (!dx && !dy) return;
      if (!drag.moved) {
        drag.moved = true;
        state.begin();
      }
      state.applyRegionDrag(drag.layerId, drag.baseCells, drag.baseRegion, dx, dy);
    }
  };

  const endPointer = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = dragRef.current;
    dragRef.current = null;
    if (e.currentTarget.hasPointerCapture(e.pointerId)) e.currentTarget.releasePointerCapture(e.pointerId);
    return drag;
  };

  const onPointerCancel = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = endPointer(e);
    const pending = pendingLineRef.current;
    if (pending) {
      cancelLine(pendingLineRef, setPreview, setCursor);
      return;
    }

    setPreview(null);
    setPenPreview(null);
    if (!drag) return;
    if (drag.kind === 'pencil' || drag.kind === 'erase' || drag.kind === 'move'
      || drag.kind === 'resize' || drag.kind === 'regionMove') {
      useEditor.getState().revert();
    }
    if (drag.kind === 'regionMove') useEditor.getState().setRegion(drag.baseRegion);
  };

  const onPointerUp = (e: React.PointerEvent<HTMLCanvasElement>) => {
    const drag = endPointer(e);

    const pending = pendingLineRef.current;
    if (pending) {
      if (pending.kind === 'straight') {
        finishLine(pendingLineRef, setPreview, setCursor);
      } else {
        // 折线 / 贝塞尔是点击链，抬笔只结束这一下，草稿与预览留着
        setPreview(lineDraftPreview(pending));
      }
      return;
    }

    setPreview(null);
    if (!drag) return;

    const state = useEditor.getState();
    const p = pointOf(e);

    if (drag.kind === 'pencil' || drag.kind === 'erase') {
      if (drag.kind === 'pencil') setPenPreview(null);
      state.commit();
      updateCursor(e, p);
      return;
    }

    if (drag.kind === 'move') {
      if (drag.moved) {
        state.commit();
      } else if (state.selectedIds.length > 1) {
        state.selectLayer(drag.hitId);
      }
      updateCursor(e, p);
      return;
    }

    if (drag.kind === 'resize') {
      if (drag.moved) state.commit();
      else state.abort();
      updateCursor(e, p);
      return;
    }

    if (drag.kind === 'regionMove') {
      if (drag.moved) state.commit();
      updateCursor(e, p);
      return;
    }

    if (drag.kind === 'marquee') {
      if (drag.moved) {
        const rect = drag.rect;
        const hits = drag.scope.filter((layer) => {
          if (!isVisible(canvas, layer.id) || isLocked(canvas, layer.id)) return false;
          const bounds = layerHitBounds(layer, fontSizeOf(state.project));
          return Boolean(bounds && bounds.w > 0 && bounds.h > 0 && rectsIntersect(bounds, rect));
        }).map((layer) => layer.id);
        const ids = drag.additive
          ? Array.from(new Set([...drag.baseIds, ...hits]))
          : hits;
        state.setSelection(ids);
      }
      updateCursor(e, p);
      return;
    }

    if (drag.kind === 'region') {
      state.setRegion(drag.rect);
      updateCursor(e, p);
      return;
    }

    if (drag.kind === 'shape') {
      state.addLayerFromRect(drag.tool, drag.rect);
      updateCursor(e, p);
    }
  };

  const onDoubleClick = (e: React.MouseEvent<HTMLCanvasElement>) => {
    const state = useEditor.getState();
    if (state.tool === 'line' && pendingLineRef.current?.kind === 'polyline') {
      finishLine(pendingLineRef, setPreview, setCursor);
      return;
    }
    if (state.tool !== 'select' && state.tool !== 'text') return;
    const p = pointOf(e);
    if (!insideCanvas(p, canvas.cols, canvas.rows)) return;
    const scope = contextOf(canvas, state.groupPath);
    const layer = topLayerAt(canvas, fontSizeOf(state.project), p, scope.layers, insideGroup, state.rev);
    if (!layer) return;
    if (layer.type === 'text') {
      if (layer.art) {
        state.selectLayer(layer.id);
        state.focusTextContent(layer.id);
      } else {
        state.startTextEdit(layer.id);
      }
    } else if (layer.type === 'group') state.enterGroup(layer.id);
  };

  return { onPointerDown, onPointerMove, onPointerUp, onPointerCancel, onDoubleClick, resolveCursor, updateCursor };
};
