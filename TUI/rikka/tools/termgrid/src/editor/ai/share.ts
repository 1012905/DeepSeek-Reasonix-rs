import { useEditor } from '../store';
import { activeCanvasOf } from '../store/selectors';
import { termgridAi } from './instance';
import { canvasReferenceText, layerReferenceText } from './reference';

const appendDraft = (text: string): void => {
  const state = useEditor.getState();
  state.setAiOpen(true);
  const workspace = termgridAi().workspace;
  if (!workspace.activeSession) workspace.create();
  const session = workspace.activeSession;
  if (!session) return;
  const current = session.snapshot.draft.text;
  if (current.includes(text)) return;
  session.setDraft(current.trim() ? `${current.replace(/\s+$/, '')}\n\n${text}` : text);
};

export const shareLayersToChat = (ids: string[]): void => {
  const canvas = activeCanvasOf(useEditor.getState().project);
  const text = layerReferenceText(canvas, ids);
  if (text) appendDraft(text);
};

export const shareCanvasToChat = (canvasId: string): void => {
  const state = useEditor.getState();
  const canvas = state.project.canvases.find((item) => item.id === canvasId);
  if (!canvas) return;
  appendDraft(canvasReferenceText(canvas, state.project.activeCanvasId === canvas.id));
};
