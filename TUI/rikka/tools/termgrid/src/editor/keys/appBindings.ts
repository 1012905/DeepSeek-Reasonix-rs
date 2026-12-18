import { useEffect, useRef } from 'react';
import type { ToolId } from '../../types';
import { exportProject } from '../../core/export';
import { useEditor, type EditorStore } from '../store';
import { TOOLS } from '../toolMeta';
import { findShortcut, isEditableTarget, matchShortcut, type ShortcutId } from './shortcuts';
import { hasTextSelection } from './clipboard';

type ToolShortcutId = `tool.${ToolId}`;
// 舞台快捷键依赖画布视图状态，留在 Stage 注册；剪贴板快捷键走原生 copy / cut / paste 事件
type ClipboardShortcutId = 'edit.cut' | 'edit.copy' | 'edit.paste';
type AppShortcutId = Exclude<
  ShortcutId,
  ToolShortcutId | 'view.fit' | 'view.actual' | ClipboardShortcutId
>;

// 有页面文字选区时，这些键交还浏览器：Ctrl+A 全选文字、Delete 删不了非编辑文本，但不该误删图层
const YIELDS_TO_TEXT_SELECTION: ReadonlySet<ShortcutId> = new Set(['edit.selectAll', 'edit.delete']);

export interface AppShortcutEnv {
  onExport: () => void;
}

// 返回 false 表示这次按键没有被消费，调用方不阻止默认行为（无选中时方向键仍可滚动列表）
type Binding = (state: EditorStore, env: AppShortcutEnv, event: KeyboardEvent) => boolean | void;

const nudge = (step: number): Binding => (state, _env, event) => {
  if (!state.selectedIds.length) return false;
  const dx = event.key === 'ArrowLeft' ? -step : event.key === 'ArrowRight' ? step : 0;
  const dy = event.key === 'ArrowUp' ? -step : event.key === 'ArrowDown' ? step : 0;
  state.moveSelectionBy(dx, dy);
  return true;
};

const ACTION_BINDINGS: Record<AppShortcutId, Binding> = {
  'file.save': (state) => void exportProject(state.project),
  'file.export': (_state, env) => env.onExport(),
  'edit.undo': (state) => state.undo(),
  'edit.redo': (state) => state.redo(),
  'edit.duplicate': (state) => state.duplicateSelection(),
  'edit.selectAll': (state) => state.selectAll(),
  'edit.group': (state) => state.groupSelection(),
  'edit.ungroup': (state) => state.ungroupSelected(),
  'edit.delete': (state) => {
    if (state.region) state.deleteRegionContent();
    else if (state.selectedIds.length) state.deleteSelected();
  },
  'edit.escape': (state) => {
    if (state.groupPath.length) state.exitGroup();
    else if (state.selectedIds.length || state.region) state.clearSelection();
  },
  'edit.nudge': nudge(1),
  'edit.nudgeFast': nudge(10),
};

const TOOL_BINDINGS = Object.fromEntries(
  TOOLS.map((tool) => [`tool.${tool.id}`, (state: EditorStore) => state.setTool(tool.id)]),
) as unknown as Record<ToolShortcutId, Binding>;

const BINDINGS: Record<AppShortcutId | ToolShortcutId, Binding> = {
  ...ACTION_BINDINGS,
  ...TOOL_BINDINGS,
};

export const useAppShortcuts = (env: AppShortcutEnv) => {
  const envRef = useRef(env);
  envRef.current = env;

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (isEditableTarget(event.target)) return;
      const id = matchShortcut(event, 'app');
      if (!id) return;
      if (YIELDS_TO_TEXT_SELECTION.has(id) && hasTextSelection()) return;
      // app 作用域不会返回 view.*
      const handled = BINDINGS[id as AppShortcutId | ToolShortcutId](useEditor.getState(), envRef.current, event);
      if (handled !== false && findShortcut(id).preventDefault !== false) event.preventDefault();
    };
    window.addEventListener('keydown', onKeyDown);
    return () => window.removeEventListener('keydown', onKeyDown);
  }, []);
};
