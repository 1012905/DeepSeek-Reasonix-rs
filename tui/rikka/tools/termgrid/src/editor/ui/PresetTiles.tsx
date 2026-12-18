import {
  useCallback,
  useRef,
  useState,
  type CSSProperties,
  type MouseEvent as ReactMouseEvent,
  type PointerEvent as ReactPointerEvent,
  type ReactNode,
} from 'react';
import { Lock, Pin } from 'lucide-react';
import type { PresetEntry } from '../../types';
import { PresetTileMenu, type PresetMenuState } from './PresetTileMenu';
import { usePresetDrag } from './usePresetDrag';

// 预设条目：颜色磁贴与样式胶囊共用拖拽排序、右键菜单、点击抑制；有名字的样式可右键重命名
interface PresetTilesProps<T extends PresetEntry> {
  items: T[];
  titleOf: (item: T) => string;
  label: string;
  // tile：A 磁贴 + 下方小字；chip：A 与名字同一颗胶囊
  layout?: 'tile' | 'chip';
  activeId?: string | null;
  tileClassName?: string;
  tileStyle?: (item: T) => CSSProperties | undefined;
  render?: (item: T) => ReactNode;
  labelOf?: (item: T) => string;
  // 末尾“自定义”只表示当前没有选中任何预置，不参与点击 / 拖拽 / 固定 / 锁定
  customActive?: boolean;
  customVariant?: 'color' | 'style';
  customLabel?: string;
  onPick: (item: T) => void;
  onCustom?: () => void;
  onAddCustom?: () => void;
  onMove: (from: T, to: T, after: boolean) => void;
  onTogglePin: (item: T) => void;
  onToggleLock: (item: T) => void;
  onRemove: (item: T) => void;
  onRename?: (item: T, name: string) => void;
}

export function PresetTiles<T extends PresetEntry>({
  items,
  titleOf,
  label,
  layout = 'tile',
  activeId,
  tileClassName,
  tileStyle,
  render,
  labelOf,
  customActive,
  customVariant = 'style',
  customLabel = '自定义',
  onPick,
  onCustom,
  onAddCustom,
  onMove,
  onTogglePin,
  onToggleLock,
  onRemove,
  onRename,
}: PresetTilesProps<T>) {
  const drag = usePresetDrag(items, onMove);
  const { dragId, dropTarget } = drag;
  const [menu, setMenu] = useState<PresetMenuState<T> | null>(null);
  const [editing, setEditing] = useState<{ id: string; draft: string } | null>(null);
  const skipBlur = useRef(false);
  const closeMenu = useCallback(() => setMenu(null), []);

  const startRename = (item: T, text: string) => {
    skipBlur.current = false;
    setEditing({ id: item.id, draft: text });
  };

  const commitRename = () => {
    if (skipBlur.current) {
      skipBlur.current = false;
      return;
    }
    if (!editing || !onRename) return;
    const item = items.find((entry) => entry.id === editing.id);
    setEditing(null);
    if (item) onRename(item, editing.draft);
  };

  // Escape 取消后输入框卸载，若还派发 blur 就跳过这次提交
  const cancelRename = () => {
    skipBlur.current = true;
    setEditing(null);
  };

  const startDrag = (item: T, event: ReactPointerEvent<HTMLButtonElement>) => {
    drag.start(item, event);
    closeMenu();
  };

  const openMenu = (item: T, event: ReactMouseEvent<HTMLButtonElement>) => {
    event.preventDefault();
    event.stopPropagation();
    drag.cancel();
    setMenu({ item, x: event.clientX, y: event.clientY });
  };

  const handleClick = (item: T) => {
    if (drag.consumeClickSuppression()) return;
    closeMenu();
    onPick(item);
  };

  const customClass = [
    'ed-preset-tile',
    'is-custom',
    customVariant === 'color' ? 'is-color' : 'is-style',
    customActive ? 'is-active' : '',
  ].filter(Boolean).join(' ');
  const customText = customVariant === 'color' ? customLabel : '自';
  const dropHint = (id: string) => (
    dropTarget && dropTarget.id === id
      ? dropTarget.after ? 'is-drop-after' : 'is-drop-before'
      : ''
  );

  return (
    <>
      <div className={layout === 'chip' ? 'ed-preset-chips' : 'ed-preset-grid'} role="group" aria-label={label}>
        {items.map((item) => {
          if (layout === 'chip') {
            const chipClass = [
              'ed-preset-chip',
              'is-draggable',
              dragId === item.id ? 'is-dragging' : '',
              dropHint(item.id),
              activeId === item.id ? 'is-active' : '',
            ].filter(Boolean).join(' ');
            if (editing && editing.id === item.id && onRename) {
              return (
                <div key={item.id} className="ed-preset-chip is-editing">
                  {render?.(item)}
                  <input
                    className="ed-preset-chip-input"
                    value={editing.draft}
                    autoFocus
                    maxLength={16}
                    spellCheck={false}
                    onChange={(event) => setEditing({ id: item.id, draft: event.target.value })}
                    onBlur={commitRename}
                    onKeyDown={(event) => {
                      event.stopPropagation();
                      if (event.nativeEvent.isComposing) return;
                      if (event.key === 'Enter') {
                        event.preventDefault();
                        commitRename();
                      } else if (event.key === 'Escape') {
                        event.preventDefault();
                        cancelRename();
                      }
                    }}
                  />
                </div>
              );
            }
            const chipText = labelOf?.(item) ?? '';
            return (
              <button
                key={item.id}
                type="button"
                data-preset-key={item.id}
                className={chipClass}
                title={titleOf(item)}
                aria-label={titleOf(item)}
                onClick={() => handleClick(item)}
                onContextMenu={(event) => openMenu(item, event)}
                onPointerDown={(event) => startDrag(item, event)}
                onPointerMove={drag.move}
                onPointerUp={drag.end}
                onPointerCancel={drag.cancel}
                onLostPointerCapture={drag.cancel}
              >
                <span className="ed-preset-chip-pv">{render?.(item)}</span>
                {labelOf ? (
                  <span
                    className="ed-preset-chip-name"
                    title={onRename ? `${chipText} · 双击重命名` : chipText}
                    onDoubleClick={onRename ? (event) => {
                      event.preventDefault();
                      event.stopPropagation();
                      startRename(item, chipText);
                    } : undefined}
                  >
                    {chipText}
                  </span>
                ) : null}
                {item.locked ? <Lock className="ed-preset-lock" size={8} strokeWidth={2.5} aria-hidden /> : null}
                {item.pinned ? <Pin className="ed-preset-pin" size={8} strokeWidth={2.5} aria-hidden /> : null}
              </button>
            );
          }
          const className = [
            'ed-preset-tile',
            tileClassName,
            'is-draggable',
            dragId === item.id ? 'is-dragging' : '',
            dropHint(item.id),
            activeId === item.id ? 'is-active' : '',
          ].filter(Boolean).join(' ');
          const tile = (
            <button
              key={item.id}
              type="button"
              data-preset-key={item.id}
              className={className}
              style={tileStyle?.(item)}
              title={titleOf(item)}
              aria-label={titleOf(item)}
              onClick={() => handleClick(item)}
              onContextMenu={(event) => openMenu(item, event)}
              onPointerDown={(event) => startDrag(item, event)}
              onPointerMove={drag.move}
              onPointerUp={drag.end}
              onPointerCancel={drag.cancel}
              onLostPointerCapture={drag.cancel}
            >
              {render?.(item)}
              {item.locked ? <Lock className="ed-preset-lock" size={8} strokeWidth={2.5} aria-hidden /> : null}
              {item.pinned ? <Pin className="ed-preset-pin" size={8} strokeWidth={2.5} aria-hidden /> : null}
            </button>
          );
          if (!labelOf) return tile;
          const text = labelOf(item);
          return (
            <div key={item.id} className="ed-preset-card">
              {tile}
              {editing && editing.id === item.id && onRename ? (
                <input
                  className="ed-preset-name is-editing"
                  value={editing.draft}
                  autoFocus
                  maxLength={16}
                  spellCheck={false}
                  onChange={(event) => setEditing({ id: item.id, draft: event.target.value })}
                  onBlur={commitRename}
                  onKeyDown={(event) => {
                    event.stopPropagation();
                    if (event.nativeEvent.isComposing) return;
                    if (event.key === 'Enter') {
                      event.preventDefault();
                      commitRename();
                    } else if (event.key === 'Escape') {
                      event.preventDefault();
                      cancelRename();
                    }
                  }}
                />
              ) : (
                <div
                  className="ed-preset-name"
                  title={onRename ? `${text} · 双击重命名` : text}
                  onDoubleClick={onRename ? (event) => {
                    event.preventDefault();
                    event.stopPropagation();
                    startRename(item, text);
                  } : undefined}
                >
                  {text}
                </div>
              )}
            </div>
          );
        })}
        {customActive !== undefined && layout === 'chip' ? (
          onCustom ? (
            <button
              type="button"
              className={`ed-preset-chip is-custom${customActive ? ' is-active' : ''}`}
              aria-label={`${customLabel} · 断开当前预设项；双击加入预设`}
              aria-pressed={customActive}
              title={`${customLabel} · 点此断开当前预设项；双击加入预设`}
              onClick={onCustom}
              onDoubleClick={onAddCustom}
            >
              <span className="ed-preset-chip-name">{customLabel}</span>
            </button>
          ) : (
            <div
              className={`ed-preset-chip is-custom${customActive ? ' is-active' : ''}`}
              role="status"
              aria-label={customLabel}
              title={`${customLabel} · 当前不写回任何预设项`}
              onDoubleClick={onAddCustom}
            >
              <span className="ed-preset-chip-name">{customLabel}</span>
            </div>
          )
        ) : null}
        {customActive !== undefined && layout !== 'chip' ? (
          <div className={`ed-preset-card is-custom${customVariant === 'color' ? ' is-color' : ''}`}>
            {onCustom ? (
              <button
                type="button"
                className={`${customClass} is-clickable`}
                aria-label={`${customLabel} · 断开当前预设项；双击加入预设`}
                aria-pressed={customActive}
                title={`${customLabel} · 点此断开当前预设项；双击加入预设`}
                onClick={onCustom}
                onDoubleClick={onAddCustom}
              >
                <span className="ed-preset-custom-text">{customText}</span>
              </button>
            ) : (
              <div
                className={customClass}
                role="status"
                aria-label={customLabel}
                title={`${customLabel} · 当前不写回任何预设项`}
                onDoubleClick={onAddCustom}
              >
                <span className="ed-preset-custom-text">{customText}</span>
              </div>
            )}
            {customVariant === 'style' ? <div className="ed-preset-name">{customLabel}</div> : null}
          </div>
        ) : null}
      </div>
      <PresetTileMenu
        menu={menu}
        labelOf={labelOf}
        onClose={closeMenu}
        onRename={onRename ? (item, text) => startRename(item, text) : undefined}
        onTogglePin={onTogglePin}
        onToggleLock={onToggleLock}
        onRemove={onRemove}
      />
    </>
  );
}
