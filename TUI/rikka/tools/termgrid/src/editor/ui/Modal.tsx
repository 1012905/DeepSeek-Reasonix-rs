import { useEffect, useRef, type ReactNode } from 'react';
import { X } from 'lucide-react';
import { IconButton } from './IconButton';

interface ModalProps {
  title: string;
  className?: string;
  footer?: ReactNode;
  onClose: () => void;
  children: ReactNode;
}

// 叠放的对话框只有最上层响应 Esc
const openModals: symbol[] = [];
// 对话框内再开的浮层：取色器 / 属性浮层用 ToolMenu，预设条目右键菜单自带类名
const NESTED_OVERLAY = '[role="dialog"]:not(.ed-modal), .ed-preset-menu';

// 对话框壳：遮罩、标题栏、正文与底栏；Esc 与点遮罩关闭，焦点先落在面板上
export function Modal({ title, className, footer, onClose, children }: ModalProps) {
  const panelRef = useRef<HTMLDivElement>(null);
  const idRef = useRef(Symbol('modal'));

  useEffect(() => {
    const id = idRef.current;
    openModals.push(id);
    return () => {
      const at = openModals.lastIndexOf(id);
      if (at >= 0) openModals.splice(at, 1);
    };
  }, []);

  useEffect(() => {
    const panel = panelRef.current;
    // 正文里的 autoFocus 输入框已经接管焦点时不再抢回
    if (panel && !panel.contains(document.activeElement)) panel.focus({ preventScroll: true });
  }, []);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape' || openModals[openModals.length - 1] !== idRef.current) return;
      const panel = panelRef.current;
      const active = document.activeElement;
      // 焦点已进内层浮层时 Esc 让给它自己收
      if (active && active !== document.body && !panel?.contains(active)) return;
      if (document.querySelector(NESTED_OVERLAY)) return;
      event.preventDefault();
      event.stopImmediatePropagation();
      onClose();
    };
    document.addEventListener('keydown', onKey, true);
    return () => document.removeEventListener('keydown', onKey, true);
  }, [onClose]);

  return (
    <div className="ed-modal-backdrop" onMouseDown={onClose}>
      <div
        ref={panelRef}
        className={className ? `ed-modal ${className}` : 'ed-modal'}
        role="dialog"
        aria-modal="true"
        aria-label={title}
        tabIndex={-1}
        onMouseDown={(event) => event.stopPropagation()}
        onKeyDown={(event) => event.stopPropagation()}
      >
        <header className="ed-modal-head">
          <span>{title}</span>
          <IconButton label="关闭 (Esc)" onClick={onClose}>
            <X size={14} />
          </IconButton>
        </header>
        <div className="ed-modal-body">{children}</div>
        {footer ? <footer className="ed-modal-foot">{footer}</footer> : null}
      </div>
    </div>
  );
}
