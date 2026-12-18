import type { LineKind } from '../../types';
import type { Point } from '../model/grid';
import { useEditor } from '../store';
import type { OverlayPreview } from './scene';

export interface LineDraft {
  kind: LineKind;
  points: Point[];
  cursor: Point | null;
}

export interface LineDraftRef {
  current: LineDraft | null;
}

export const lineDraftPreview = (draft: LineDraft): OverlayPreview => ({
  mode: 'line',
  line: { kind: draft.kind, points: draft.points, cursor: draft.cursor },
});

// 取消草稿时把状态栏提示换成 status；缺省清空，避免切工具后残留操作提示
export const cancelLine = (
  ref: LineDraftRef,
  setPreview: (preview: OverlayPreview | null) => void,
  setCursor: (cursor: string) => void,
  status = '',
): boolean => {
  if (!ref.current) return false;
  ref.current = null;
  setPreview(null);
  setCursor('default');
  useEditor.getState().setStatus(status);
  return true;
};

// 落层失败时 addLineLayer 自己给状态提示；成功后清掉操作提示
export const finishLine = (
  ref: LineDraftRef,
  setPreview: (preview: OverlayPreview | null) => void,
  setCursor: (cursor: string) => void,
): boolean => {
  const draft = ref.current;
  if (!draft) return false;
  ref.current = null;
  setPreview(null);
  const points = draft.kind === 'straight'
    ? (draft.cursor ? [draft.points[0], draft.cursor] : draft.points)
    : draft.points;
  const state = useEditor.getState();
  if (state.addLineLayer(draft.kind, points)) state.setStatus('');
  setCursor('default');
  return true;
};
