import { useEffect, useRef } from 'react';
import { Check, type LucideIcon } from 'lucide-react';
import { ToolMenu } from '../ui';

export interface ToolKindItem<T extends string = string> {
  value: T;
  label: string;
  icon: LucideIcon;
}

// 工具种类菜单：图形 / 线的右键共用，当前项打勾，键盘可在选项间循环
export function ToolKindMenu<T extends string>({
  anchor,
  current,
  items,
  title,
  onPick,
  onClose,
}: {
  anchor: DOMRect;
  current: T;
  items: ToolKindItem<T>[];
  title: string;
  onPick: (value: T) => void;
  onClose: () => void;
}) {
  const listRef = useRef<HTMLDivElement>(null);

  useEffect(() => {
    // ToolMenu 首帧还是 visibility: hidden，等定位落定后再把焦点放进当前项
    const timer = window.setTimeout(() => {
      const buttons = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('[role="menuitemradio"]') ?? []);
      const active = buttons.find((item) => item.getAttribute('aria-checked') === 'true') ?? buttons[0];
      active?.focus();
    }, 0);
    return () => window.clearTimeout(timer);
  }, []);

  const onKeyDown = (event: React.KeyboardEvent) => {
    if (!['ArrowDown', 'ArrowUp', 'Home', 'End', 'Enter', ' '].includes(event.key)) return;
    event.preventDefault();
    event.stopPropagation();
    const buttons = Array.from(listRef.current?.querySelectorAll<HTMLButtonElement>('button') ?? []);
    const index = buttons.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === 'Enter' || event.key === ' ') {
      if (index >= 0) onPick(items[index].value);
      return;
    }
    let next = index;
    if (event.key === 'Home') next = 0;
    else if (event.key === 'End') next = buttons.length - 1;
    else if (event.key === 'ArrowDown') next = index < 0 ? 0 : (index + 1) % buttons.length;
    else next = index <= 0 ? buttons.length - 1 : index - 1;
    buttons[next]?.focus();
  };

  return (
    <ToolMenu anchor={anchor} label={title} start onClose={onClose} className="ed-tool-menu ed-kind-menu-shell">
      <div className="ed-kind-menu ed-menu-list" role="menu" aria-label={title} ref={listRef} onKeyDown={onKeyDown}>
        {items.map((item) => {
          const Icon = item.icon;
          const active = item.value === current;
          return (
            <button
              key={item.value}
              type="button"
              role="menuitemradio"
              aria-checked={active}
              className={`ed-kind-menu-item${active ? ' is-active' : ''}`}
              onClick={() => onPick(item.value)}
            >
              <Icon size={14} />
              <span>{item.label}</span>
              {active ? <Check className="ed-kind-menu-check" size={13} strokeWidth={2} /> : null}
            </button>
          );
        })}
      </div>
    </ToolMenu>
  );
}
