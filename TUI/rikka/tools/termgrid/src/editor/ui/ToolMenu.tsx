import { useEffect, useLayoutEffect, useRef, useState, type ReactNode } from 'react';
import { createPortal } from 'react-dom';

// 锚定浮层：贴在锚点下方或侧边并避让视口，图形样式 / 笔头 / 字形 / 取色器共用
export function ToolMenu({
  anchor,
  onClose,
  title,
  label,
  action,
  narrow,
  wide,
  start,
  keepOpenOn,
  className = 'ed-tool-menu',
  placement = 'below',
  gap = 6,
  margin = 6,
  followScroll,
  ignore,
  escapeUnless,
  children,
}: {
  anchor: DOMRect | HTMLElement;
  onClose: () => void;
  title?: string;
  // 对话框读屏名，缺省用 title
  label?: string;
  action?: ReactNode;
  narrow?: boolean;
  wide?: boolean;
  // 贴锚点左缘展开，适合从一个小预览按钮下拉的面板
  start?: boolean;
  // 面板内再开的取色器 / 常驻菜单 / 属性浮层不当作外部点击
  keepOpenOn?: string;
  // 根节点类名，取色器换成自带外观的 ed-cp
  className?: string;
  placement?: 'below' | 'side';
  // 与锚点的距离和视口内边距
  gap?: number;
  margin?: number;
  // 锚点在滚动容器里时跟随重定位，而不是收起
  followScroll?: boolean;
  // 额外的不算外部点击，比如点锚点本身只做开合
  ignore?: (target: EventTarget | null) => boolean;
  // 返回真时 Esc 先让给内层浮层
  escapeUnless?: () => boolean;
  children: ReactNode;
}) {
  const menuRef = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number } | null>(null);

  useEffect(() => {
    const kept = (target: EventTarget | null) =>
      !!keepOpenOn && target instanceof Element && !!target.closest(keepOpenOn);
    const onDown = (event: MouseEvent) => {
      // 右键不当作外部点击，面板内右键不该收起浮层
      if (event.button === 2) return;
      if (menuRef.current?.contains(event.target as Node)) return;
      if (kept(event.target)) return;
      if (ignore?.(event.target)) return;
      onClose();
    };
    const onScroll = (event: Event) => {
      if (followScroll) return;
      if (menuRef.current?.contains(event.target as Node)) return;
      if (kept(event.target)) return;
      if (ignore?.(event.target)) return;
      onClose();
    };
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      if (escapeUnless?.()) return;
      if (keepOpenOn && document.querySelector(keepOpenOn)) return;
      event.stopImmediatePropagation();
      onClose();
    };
    const onResize = () => {
      if (!followScroll) onClose();
    };
    document.addEventListener('mousedown', onDown, true);
    document.addEventListener('keydown', onKey, true);
    window.addEventListener('resize', onResize);
    window.addEventListener('scroll', onScroll, true);
    return () => {
      document.removeEventListener('mousedown', onDown, true);
      document.removeEventListener('keydown', onKey, true);
      window.removeEventListener('resize', onResize);
      window.removeEventListener('scroll', onScroll, true);
    };
  }, [onClose, keepOpenOn, followScroll, ignore, escapeUnless]);

  useLayoutEffect(() => {
    const element = menuRef.current;
    if (!element) return;
    const rectOf = () => (anchor instanceof Element ? anchor.getBoundingClientRect() : anchor);
    const place = () => {
      const rect = rectOf();
      const width = element.offsetWidth;
      const height = element.offsetHeight;
      let left: number;
      let top: number;
      if (placement === 'side') {
        left = rect.right + gap;
        if (left + width > window.innerWidth - margin) left = rect.left - width - gap;
        top = rect.top;
        if (top + height > window.innerHeight - margin) top = rect.bottom - height;
        left = Math.max(margin, Math.min(left, window.innerWidth - width - margin));
        top = Math.max(margin, Math.min(top, window.innerHeight - height - margin));
      } else {
        const centered = rect.left + rect.width / 2 - width / 2;
        left = Math.max(margin, Math.min(
          start ? rect.left : centered,
          window.innerWidth - width - margin,
        ));
        top = Math.max(margin, Math.min(rect.bottom + gap, window.innerHeight - height - margin));
      }
      setPos((prev) => (
        prev && Math.abs(prev.left - left) < 0.5 && Math.abs(prev.top - top) < 0.5
          ? prev
          : { left, top }
      ));
    };
    place();
    // 展开属性卡、预设行增减都会改面板高度，跟着重新贴住锚点
    const observer = new ResizeObserver(place);
    observer.observe(element);
    if (followScroll) {
      window.addEventListener('resize', place);
      window.addEventListener('scroll', place, true);
    }
    return () => {
      observer.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [anchor, start, placement, gap, margin, followScroll]);

  const rootClassName = [
    className,
    narrow ? 'is-narrow' : '',
    wide ? 'is-wide' : '',
  ].filter(Boolean).join(' ');

  return createPortal(
    <div
      ref={menuRef}
      className={rootClassName}
      role="dialog"
      aria-label={label ?? title}
      style={{ left: pos?.left ?? 0, top: pos?.top ?? 0, visibility: pos ? 'visible' : 'hidden' }}
    >
      {title || action ? (
        <div className="ed-tool-menu-head">
          <span className="ed-tool-menu-title">{title}</span>
          {action}
        </div>
      ) : null}
      {children}
    </div>,
    document.body,
  );
}
