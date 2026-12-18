import type { ToolId } from '../../types';
import { TOOLS } from '../toolMeta';

// 快捷键唯一来源：分派、菜单文案与帮助面板都从这里取

export type ShortcutGroup = '工具' | '编辑' | '文件' | '选择与变换' | '视图与界面';

export type ShortcutId =
  | 'file.save' | 'file.export'
  | 'edit.undo' | 'edit.redo' | 'edit.cut' | 'edit.copy' | 'edit.paste'
  | 'edit.duplicate' | 'edit.selectAll' | 'edit.group' | 'edit.ungroup'
  | 'edit.delete' | 'edit.escape' | 'edit.nudge' | 'edit.nudgeFast'
  | 'view.fit' | 'view.actual'
  | `tool.${ToolId}`;

export interface Shortcut {
  id: ShortcutId;
  group: ShortcutGroup;
  label: string;
  // 匹配用的组合；同一动作可有多组
  combos: string[];
  // 展示用的写法，缺省取 combos
  chords?: string[];
  // app 由 App 分派；stage 依赖舞台视图状态，由 Stage 分派；clipboard 由原生剪贴板事件分派
  scope: 'app' | 'stage' | 'clipboard';
  // 缺省阻止默认行为；Esc 与工具键保持原行为
  preventDefault?: boolean;
}

const ARROWS = ['ArrowLeft', 'ArrowRight', 'ArrowUp', 'ArrowDown'];

// 工具键与 Delete、Esc 不带修饰键也生效：Shift 一并接受，和重构前一致
const withShift = (combo: string) => [combo, `Shift+${combo}`];

const toolShortcuts: Shortcut[] = TOOLS.map((tool) => ({
  id: `tool.${tool.id}` as ShortcutId,
  group: '工具',
  label: tool.label,
  combos: withShift(tool.key),
  chords: [tool.key],
  scope: 'app',
  preventDefault: false,
}));

export const SHORTCUTS: Shortcut[] = [
  ...toolShortcuts,
  { id: 'edit.undo', group: '编辑', label: '撤销', combos: ['Ctrl+Z'], scope: 'app' },
  { id: 'edit.redo', group: '编辑', label: '重做', combos: ['Ctrl+Shift+Z', 'Ctrl+Y'], scope: 'app' },
  { id: 'edit.cut', group: '编辑', label: '剪切图层或选区内容', combos: ['Ctrl+X'], scope: 'clipboard' },
  { id: 'edit.copy', group: '编辑', label: '复制图层或选区内容', combos: ['Ctrl+C'], scope: 'clipboard' },
  { id: 'edit.paste', group: '编辑', label: '粘贴', combos: ['Ctrl+V'], scope: 'clipboard' },
  { id: 'edit.duplicate', group: '编辑', label: '复制一份', combos: ['Ctrl+D'], scope: 'app' },
  { id: 'edit.selectAll', group: '编辑', label: '全选当前层级图层', combos: ['Ctrl+A'], scope: 'app' },
  { id: 'edit.group', group: '编辑', label: '组合选中图层', combos: ['Ctrl+G'], scope: 'app' },
  { id: 'edit.ungroup', group: '编辑', label: '解散选中组合', combos: ['Ctrl+Shift+G'], scope: 'app' },
  { id: 'file.save', group: '文件', label: '保存项目文件', combos: ['Ctrl+S'], scope: 'app' },
  { id: 'file.export', group: '文件', label: '打开 PNG 导出', combos: ['Ctrl+E'], scope: 'app' },
  {
    id: 'edit.nudge',
    group: '选择与变换',
    label: '移动 1 格',
    combos: ARROWS,
    chords: ['方向键'],
    scope: 'app',
  },
  {
    id: 'edit.nudgeFast',
    group: '选择与变换',
    label: '移动 10 格',
    combos: ARROWS.map((key) => `Shift+${key}`),
    chords: ['Shift + 方向键'],
    scope: 'app',
  },
  {
    id: 'edit.delete',
    group: '选择与变换',
    label: '删除选中图层或选区数据',
    combos: ['Delete', 'Backspace', 'Shift+Delete', 'Shift+Backspace'],
    chords: ['Delete', 'Backspace'],
    scope: 'app',
  },
  {
    id: 'edit.escape',
    group: '选择与变换',
    label: '中断拖拽并回滚、退出文本编辑；在组内逐级退出，否则取消选择',
    combos: ['Esc', 'Shift+Esc'],
    chords: ['Esc'],
    scope: 'app',
    preventDefault: false,
  },
  {
    id: 'view.fit',
    group: '视图与界面',
    label: '适配窗口',
    combos: ['Shift+1', 'Ctrl+0'],
    scope: 'stage',
  },
  {
    id: 'view.actual',
    group: '视图与界面',
    label: '100% 显示',
    combos: ['Shift+0', 'Ctrl+1'],
    scope: 'stage',
  },
];

export const SHORTCUT_GROUPS: ShortcutGroup[] = ['工具', '编辑', '文件', '选择与变换', '视图与界面'];

export const findShortcut = (id: ShortcutId): Shortcut => {
  const found = SHORTCUTS.find((shortcut) => shortcut.id === id);
  if (!found) throw new Error(`未登记的快捷键：${id}`);
  return found;
};

export const chordsOf = (shortcut: Shortcut): string[] => shortcut.chords ?? shortcut.combos;

const SHORT_CHORDS: Record<string, string> = { Delete: 'Del' };

// 菜单里空间紧，Delete 简写成 Del；其余原样
export const chordText = (combo: string, short = false): string => combo
  .split('+')
  .map((part) => (short ? SHORT_CHORDS[part] ?? part : part))
  .join('+');

const modifierState = (event: KeyboardEvent) => ({
  ctrl: event.ctrlKey || event.metaKey,
  shift: event.shiftKey,
  alt: event.altKey,
});

// 组合要求修饰键完全一致：Ctrl+S 不会被 S 命中，反之亦然
export const matchesCombo = (event: KeyboardEvent, combo: string): boolean => {
  const parts = combo.split('+');
  const key = parts.pop() ?? '';
  const wanted = {
    ctrl: parts.includes('Ctrl'),
    shift: parts.includes('Shift'),
    alt: parts.includes('Alt'),
  };
  const actual = modifierState(event);
  if (wanted.ctrl !== actual.ctrl || wanted.shift !== actual.shift || wanted.alt !== actual.alt) {
    return false;
  }
  if (/^[0-9]$/.test(key)) return event.code === `Digit${key}` || event.key === key;
  if (key === 'Delete' || key === 'Backspace' || key === 'Enter') return event.key === key;
  if (key === 'Esc') return event.key === 'Escape';
  if (key.startsWith('Arrow')) return event.key === key;
  return event.key.toLowerCase() === key.toLowerCase();
};

export const matchShortcut = (event: KeyboardEvent, scope: 'app' | 'stage'): ShortcutId | null => {
  for (const shortcut of SHORTCUTS) {
    if (shortcut.scope !== scope) continue;
    if (shortcut.combos.some((combo) => matchesCombo(event, combo))) return shortcut.id;
  }
  return null;
};

// 焦点在输入控件时不触发全局快捷键
export const isEditableTarget = (target: EventTarget | null): boolean => (
  target instanceof HTMLElement
  && !!target.closest('input, textarea, select, [contenteditable="true"]')
);
