import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import { createPortal } from 'react-dom';
import { Lock, LockOpen, Pencil, Pin, PinOff, Trash2 } from 'lucide-react';
import type { PresetEntry } from '../../types';

export interface PresetMenuState<T> {
  item: T;
  x: number;
  y: number;
}

interface PresetTileMenuProps<T extends PresetEntry> {
  menu: PresetMenuState<T> | null;
  labelOf?: (item: T) => string;
  onClose: () => void;
  onRename?: (item: T, text: string) => void;
  onTogglePin: (item: T) => void;
  onToggleLock: (item: T) => void;
  onRemove: (item: T) => void;
}

// 预设条目右键菜单：贴边定位，外部点击 / 滚动 / 缩放 / Esc 关闭
export function PresetTileMenu<T extends PresetEntry>({
  menu,
  labelOf,
  onClose,
  onRename,
  onTogglePin,
  onToggleLock,
  onRemove,
}: PresetTileMenuProps<T>) {
  const menuRef = useRef<HTMLDivElement>(null);
  const [menuPos, setMenuPos] = useState<{ left: number; top: number } | null>(null);

  useEffect(() => {
    if (!menu) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopImmediatePropagation();
      onClose();
    };
    const onDown = (event: MouseEvent) => {
      if (menuRef.current?.contains(event.target as Node)) return;
      onClose();
    };
    document.addEventListener('keydown', onKey, true);
    document.addEventListener('mousedown', onDown, true);
    window.addEventListener('resize', onClose);
    window.addEventListener('scroll', onClose, true);
    return () => {
      document.removeEventListener('keydown', onKey, true);
      document.removeEventListener('mousedown', onDown, true);
      window.removeEventListener('resize', onClose);
      window.removeEventListener('scroll', onClose, true);
    };
  }, [menu, onClose]);

  useLayoutEffect(() => {
    if (!menu) {
      setMenuPos(null);
      return;
    }
    const element = menuRef.current;
    if (!element) return;
    const margin = 6;
    const left = Math.max(margin, Math.min(menu.x, window.innerWidth - element.offsetWidth - margin));
    const top = Math.max(margin, Math.min(menu.y, window.innerHeight - element.offsetHeight - margin));
    setMenuPos({ left, top });
  }, [menu]);

  if (!menu) return null;

  return createPortal(
    <div
      ref={menuRef}
      className="ed-preset-menu"
      role="menu"
      data-preset-overlay
      style={{
        left: menuPos?.left ?? menu.x,
        top: menuPos?.top ?? menu.y,
        visibility: menuPos ? 'visible' : 'hidden',
      }}
      onMouseDown={(event) => event.stopPropagation()}
      onContextMenu={(event) => event.preventDefault()}
    >
      {onRename ? (
        <button
          type="button"
          role="menuitem"
          onClick={() => {
            const text = labelOf?.(menu.item) ?? menu.item.name ?? '';
            onClose();
            onRename(menu.item, text);
          }}
        >
          <Pencil size={11} />
          重命名
        </button>
      ) : null}
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onTogglePin(menu.item);
          onClose();
        }}
      >
        {menu.item.pinned ? <PinOff size={11} /> : <Pin size={11} />}
        {menu.item.pinned ? '取消固定' : '固定'}
      </button>
      <button
        type="button"
        role="menuitem"
        onClick={() => {
          onToggleLock(menu.item);
          onClose();
        }}
      >
        {menu.item.locked ? <LockOpen size={11} /> : <Lock size={11} />}
        {menu.item.locked ? '取消锁定' : '锁定'}
      </button>
      <button
        type="button"
        role="menuitem"
        className="is-danger"
        onClick={() => {
          onRemove(menu.item);
          onClose();
        }}
      >
        <Trash2 size={11} />
        删除
      </button>
    </div>,
    document.body,
  );
}
