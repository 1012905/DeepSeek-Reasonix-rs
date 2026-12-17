import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import {
  Boxes, ChevronDown, ChevronUp, ChevronsDown, ChevronsUp, Copy, Eye, EyeOff,
  FolderOpen, Grid3X3, Lock, Merge, MessageSquarePlus, Pencil, Trash2, Ungroup, Unlock,
} from 'lucide-react';
import type { ReactNode } from 'react';
import type { Layer } from '../../types';
import {
  findLocationInCanvas, groupSelectionPlan, isLocked, mergeSelectionPlan, selectionFlags,
} from '../model/tree';
import { activeCanvasOf, selectedLayersOf, useEditor } from '../store';
import { shareLayersToChat } from '../ai/share';

export interface LayerMenuAnchor {
  x: number;
  y: number;
  layerId: string;
}

interface MenuItemProps {
  icon: ReactNode;
  label: string;
  shortcut?: string;
  disabled?: boolean;
  danger?: boolean;
  hint?: string;
  onClick: () => void;
}

const MenuItem = ({ icon, label, shortcut, disabled, danger, hint, onClick }: MenuItemProps) => (
  <button
    type="button"
    role="menuitem"
    className={`ed-layer-menu-item${danger ? ' is-danger' : ''}`}
    disabled={disabled}
    title={hint}
    onClick={onClick}
  >
    <span className="ed-layer-menu-icon">{icon}</span>
    <span className="ed-layer-menu-label">{label}</span>
    {shortcut ? <span className="ed-layer-menu-key">{shortcut}</span> : null}
  </button>
);

const Sep = () => <div className="ed-layer-menu-sep" role="separator" />;

export default function LayerContextMenu({
  anchor,
  onClose,
  onRename,
}: {
  anchor: LayerMenuAnchor;
  onClose: () => void;
  onRename: (id: string) => void;
}) {
  const s = useEditor();
  const canvas = activeCanvasOf(s.project);
  const location = findLocationInCanvas(canvas, anchor.layerId);
  const layer: Layer | null = location?.layer ?? null;
  const selected = selectedLayersOf(canvas, s.selectedIds);
  const flags = layer ? selectionFlags(canvas, layer.id) : null;
  const menuRef = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState({ left: anchor.x, top: anchor.y });
  const [ready, setReady] = useState(false);

  useLayoutEffect(() => {
    const menu = menuRef.current;
    if (!menu) return;
    const margin = 8;
    const rect = menu.getBoundingClientRect();
    const left = anchor.x + rect.width + margin > window.innerWidth
      ? Math.max(margin, anchor.x - rect.width)
      : anchor.x;
    const top = anchor.y + rect.height + margin > window.innerHeight
      ? Math.max(margin, anchor.y - rect.height)
      : anchor.y;
    setPos({ left, top });
    setReady(true);
  }, [anchor.x, anchor.y]);

  useEffect(() => {
    if (!ready) return;
    menuRef.current?.querySelector<HTMLButtonElement>('button:not(:disabled)')?.focus();
  }, [ready]);

  useEffect(() => {
    if (!layer) onClose();
  }, [layer, onClose]);

  useEffect(() => {
    const onPointerDown = (event: PointerEvent) => {
      if (!menuRef.current?.contains(event.target as Node)) onClose();
    };
    const onScroll = (event: Event) => {
      if (!menuRef.current?.contains(event.target as Node)) onClose();
    };
    window.addEventListener('pointerdown', onPointerDown, true);
    window.addEventListener('blur', onClose);
    window.addEventListener('resize', onClose);
    document.addEventListener('scroll', onScroll, true);
    return () => {
      window.removeEventListener('pointerdown', onPointerDown, true);
      window.removeEventListener('blur', onClose);
      window.removeEventListener('resize', onClose);
      document.removeEventListener('scroll', onScroll, true);
    };
  }, [onClose]);

  if (!layer || !flags) return null;

  const count = selected.length;
  const shareIds = s.selectedIds.includes(layer.id) ? selected.map((item) => item.id) : [layer.id];
  const shareHint = `把${shareIds.length > 1 ? `${shareIds.length} 个图层` : '该图层'}的信息插入 AI 输入框`;
  const deletable = selected.filter((item) => !isLocked(canvas, item.id)).length;
  const canDelete = deletable > 0;
  const groupPlan = groupSelectionPlan(canvas, s.selectedIds);
  const canGroup = groupPlan.ok;
  const mergePlan = mergeSelectionPlan(canvas, s.selectedIds);
  const selectedGroups = selected.filter((item): item is Extract<Layer, { type: 'group' }> => item.type === 'group');
  const canUngroup = selectedGroups.length > 0
    && selectedGroups.every((group) => !isLocked(canvas, group.id));
  const canEnter = layer.type === 'group' && !flags.locked && flags.visible;
  const rasterizableType = layer.type === 'text' || layer.type === 'shape' || layer.type === 'line';
  const canRasterize = count === 1 && rasterizableType && !flags.locked;
  const hasGroupSection = count >= 2
    || selectedGroups.length > 0
    || layer.type === 'group'
    || (count === 1 && rasterizableType);

  const orderIndex = location?.index ?? 0;
  const orderLength = location?.siblings.length ?? 0;
  const canRaise = count === 1 && !flags.locked && orderIndex < orderLength - 1;
  const canLower = count === 1 && !flags.locked && orderIndex > 0;

  const allVisible = selected.every((item) => item.visible);
  const nextVisible = !allVisible;
  const allLocked = selected.every((item) => item.locked);
  const nextLocked = !allLocked;
  const deleteLabel = deletable > 1 ? `删除 ${deletable} 个图层` : '删除图层';
  const groupLabel = '组合选中图层';
  const visibilityLabel = count > 1
    ? (nextVisible ? '显示选中图层' : '隐藏选中图层')
    : (nextVisible ? '显示图层' : '隐藏图层');
  const lockLabel = count > 1
    ? (nextLocked ? '锁定选中图层' : '解锁选中图层')
    : (nextLocked ? '锁定图层' : '解锁图层');
  const run = (action: () => void) => () => {
    action();
    onClose();
  };
  const toggleVisible = () => {
    for (const item of selected) {
      if (item.visible !== nextVisible) s.toggleVisible(item.id);
    }
  };
  const toggleLock = () => {
    for (const item of selected) {
      if (item.locked !== nextLocked) s.toggleLock(item.id);
    }
  };
  const closeForRename = () => onRename(layer.id);

  return createPortal(
    <div
      ref={menuRef}
      className="ed-layer-menu"
      style={{ left: pos.left, top: pos.top, visibility: ready ? 'visible' : 'hidden' }}
      role="menu"
      aria-label={`${layer.name} 操作`}
      tabIndex={-1}
      onContextMenu={(event) => event.preventDefault()}
      onKeyDown={(event) => {
        event.stopPropagation();
        if (event.key === 'Escape') {
          event.preventDefault();
          onClose();
          return;
        }
        if (event.key === 'Tab') {
          onClose();
          return;
        }
        if (!['ArrowDown', 'ArrowUp', 'Home', 'End'].includes(event.key)) return;
        event.preventDefault();
        const items = Array.from(menuRef.current?.querySelectorAll<HTMLButtonElement>('button:not(:disabled)') ?? []);
        const index = items.indexOf(document.activeElement as HTMLButtonElement);
        let next = index;
        if (event.key === 'Home') next = 0;
        else if (event.key === 'End') next = items.length - 1;
        else if (event.key === 'ArrowDown') next = index < 0 ? 0 : (index + 1) % items.length;
        else next = index <= 0 ? items.length - 1 : index - 1;
        items[next]?.focus();
      }}
    >
      <MenuItem
        icon={<MessageSquarePlus size={14} />}
        label="添加到会话"
        hint={shareHint}
        onClick={run(() => shareLayersToChat(shareIds))}
      />
      <Sep />
      {count === 1 ? (
        <MenuItem icon={<Pencil size={14} />} label="重命名" shortcut="双击" onClick={closeForRename} />
      ) : null}
      <MenuItem icon={<Copy size={14} />} label="创建副本" shortcut="Ctrl+D" onClick={run(() => s.duplicateSelection())} />
      <MenuItem icon={<Trash2 size={14} />} label={deleteLabel} shortcut="Delete" danger disabled={!canDelete}
        hint={!canDelete ? '选中的图层都已锁定' : undefined} onClick={run(() => s.deleteSelected())} />

      {hasGroupSection ? <Sep /> : null}

      {count >= 2 ? (
        <MenuItem icon={<Boxes size={14} />} label={groupLabel} shortcut="Ctrl+G" disabled={!canGroup}
          hint={!canGroup ? groupPlan.reason : undefined} onClick={run(() => s.groupSelection())} />
      ) : null}
      {count >= 2 ? (
        <MenuItem icon={<Merge size={14} />} label="合并图层" disabled={!mergePlan.ok}
          hint={!mergePlan.ok ? mergePlan.reason : undefined} onClick={run(() => s.mergeLayers())} />
      ) : null}
      {selectedGroups.length > 0 ? (
        <MenuItem icon={<Ungroup size={14} />} label="解散组合" shortcut="Ctrl+Shift+G" disabled={!canUngroup}
          hint={!canUngroup ? '锁定的组合不能解组' : undefined} onClick={run(() => s.ungroupSelected())} />
      ) : null}
      {layer.type === 'group' ? (
        <MenuItem icon={<FolderOpen size={14} />} label="进入组合" disabled={!canEnter}
          hint={!canEnter ? (flags.locked ? '锁定的组合不能进入' : '隐藏的组合不能进入') : undefined}
          onClick={run(() => s.enterGroup(layer.id))} />
      ) : null}
      {count === 1 && rasterizableType ? (
        <MenuItem icon={<Grid3X3 size={14} />} label="栅格化" disabled={!canRasterize}
          hint={!canRasterize ? '锁定的图层不能栅格化' : undefined} onClick={run(() => s.rasterizeLayer(layer.id))} />
      ) : null}

      {count === 1 ? (
        <>
          <Sep />
          <MenuItem icon={<ChevronUp size={14} />} label="上移一层" disabled={!canRaise}
            hint={!canRaise ? (flags.locked ? '锁定的图层不能调整层级' : '已经在最上层') : undefined}
            onClick={run(() => s.moveLayerOrder(layer.id, 1))} />
          <MenuItem icon={<ChevronDown size={14} />} label="下移一层" disabled={!canLower}
            hint={!canLower ? (flags.locked ? '锁定的图层不能调整层级' : '已经在最下层') : undefined}
            onClick={run(() => s.moveLayerOrder(layer.id, -1))} />
          <MenuItem icon={<ChevronsUp size={14} />} label="置于顶层" disabled={!canRaise}
            hint={!canRaise ? (flags.locked ? '锁定的图层不能调整层级' : '已经在最上层') : undefined}
            onClick={run(() => s.bringToFront(layer.id))} />
          <MenuItem icon={<ChevronsDown size={14} />} label="置于底层" disabled={!canLower}
            hint={!canLower ? (flags.locked ? '锁定的图层不能调整层级' : '已经在最下层') : undefined}
            onClick={run(() => s.sendToBack(layer.id))} />
        </>
      ) : null}

      <Sep />
      <MenuItem
        icon={nextVisible ? <Eye size={14} /> : <EyeOff size={14} />}
        label={visibilityLabel}
        onClick={run(toggleVisible)}
      />
      <MenuItem
        icon={nextLocked ? <Lock size={14} /> : <Unlock size={14} />}
        label={lockLabel}
        onClick={run(toggleLock)}
      />
    </div>,
    document.body,
  );
}
