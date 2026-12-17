import { useEffect, useLayoutEffect, useRef, useState } from 'react';
import type { CSSProperties } from 'react';
import { createPortal } from 'react-dom';
import type { AttrSpec } from './AttrCards';

// 多选型属性的选型浮层：变体 chips，三态仍由卡片本体切换
export function AttrFlyout({
  open,
  anchor,
  spec,
  onClose,
}: {
  open: boolean;
  anchor: HTMLElement | null;
  spec: AttrSpec;
  onClose: () => void;
}) {
  const layerRef = useRef<HTMLDivElement>(null);
  const [pos, setPos] = useState<{ left: number; top: number; side: 'left' | 'right'; arrow: number } | null>(null);

  useEffect(() => {
    if (!open) {
      setPos(null);
      return;
    }
    const onKey = (event: KeyboardEvent) => {
      if (event.key !== 'Escape') return;
      event.stopImmediatePropagation();
      onClose();
    };
    const onDown = (event: MouseEvent) => {
      const target = event.target as Node;
      if (layerRef.current?.contains(target)) return;
      if (anchor?.contains(target)) return;
      onClose();
    };
    // 捕获阶段判定：宿主浮层冒泡阶段 stopPropagation 时也能收起
    document.addEventListener('keydown', onKey, true);
    document.addEventListener('mousedown', onDown, true);
    return () => {
      document.removeEventListener('keydown', onKey, true);
      document.removeEventListener('mousedown', onDown, true);
    };
  }, [open, anchor, onClose]);

  useLayoutEffect(() => {
    if (!open) return;
    const place = () => {
      const layer = layerRef.current;
      if (!layer || !anchor) return;
      const rect = anchor.getBoundingClientRect();
      const w = layer.offsetWidth;
      const h = layer.offsetHeight;
      const gap = 8;
      const margin = 10;
      let side: 'left' | 'right' = 'right';
      let left = rect.right + gap;
      if (left + w > window.innerWidth - margin) {
        side = 'left';
        left = rect.left - w - gap;
      }
      left = Math.max(margin, Math.min(left, window.innerWidth - w - margin));
      let top = rect.top;
      if (top + h > window.innerHeight - margin) top = rect.bottom - h;
      top = Math.max(margin, Math.min(top, window.innerHeight - h - margin));
      const arrow = Math.max(10, Math.min(h - 20, rect.top + rect.height / 2 - top - 4));
      setPos((prev) => (
        prev
        && Math.abs(prev.left - left) < 0.5
        && Math.abs(prev.top - top) < 0.5
        && prev.side === side
        && prev.arrow === arrow
          ? prev
          : { left, top, side, arrow }
      ));
    };
    place();
    const layer = layerRef.current;
    const observer = layer ? new ResizeObserver(place) : null;
    if (layer && observer) observer.observe(layer);
    window.addEventListener('resize', place);
    window.addEventListener('scroll', place, true);
    return () => {
      observer?.disconnect();
      window.removeEventListener('resize', place);
      window.removeEventListener('scroll', place, true);
    };
  }, [open, anchor]);

  if (!open || !anchor || !spec.variants) return null;

  const style: CSSProperties & { '--arrow-top': string } = {
    left: pos?.left ?? 0,
    top: pos?.top ?? 0,
    visibility: pos ? 'visible' : 'hidden',
    '--arrow-top': `${pos?.arrow ?? 0}px`,
  };

  return createPortal(
    <div
      ref={layerRef}
      className={`ed-attr-flyout is-side-${pos?.side ?? 'right'}`}
      role="dialog"
      aria-label={`${spec.label}${spec.variantLabel ?? ''}选项`}
      style={style}
      onMouseDown={(event) => event.stopPropagation()}
    >
      <div className="ed-attr-flyout-head">
        <span>{spec.label}</span>
        <button type="button" className="ed-attr-flyout-x" onClick={onClose} aria-label="关闭">×</button>
      </div>
      <div className="ed-attr-flyout-label">{spec.variantLabel}</div>
      <div
        className="ed-attr-variants"
        style={{ gridTemplateColumns: `repeat(${spec.variants.length}, minmax(0, 1fr))` }}
      >
        {spec.variants.map((variant) => (
          <button
            key={variant.value}
            type="button"
            className={`ed-attr-chip${
              spec.state === 'value' && spec.onValue === variant.value ? ' is-active' : ''
            }`}
            aria-pressed={spec.state === 'value' && spec.onValue === variant.value}
            onClick={() => {
              spec.setVariant?.(variant.value);
              onClose();
            }}
          >
            {variant.label}
          </button>
        ))}
      </div>
    </div>,
    document.body,
  );
}
