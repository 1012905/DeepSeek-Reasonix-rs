import { useCallback, useRef, useState, type ReactNode } from 'react';
import type { ColorRef } from '../../../types';
import type { Theme } from '../../../themes';
import { resolveColor } from '../../../themes';
import { useColorPicker } from '../../controls';

// 第二栏画笔选项组：摘要按钮开锚定浮层，色块直接开取色器；填充与阴影共用
export function PenOptionsGroup({
  label,
  summary,
  summaryLabel,
  summaryTitle,
  colorLabel,
  color,
  theme,
  onColorChange,
  renderPanel,
}: {
  label: string;
  summary: ReactNode;
  summaryLabel: string;
  summaryTitle: string;
  colorLabel: string;
  color?: ColorRef;
  theme: Theme;
  onColorChange: (color?: ColorRef) => void;
  renderPanel: (
    anchor: DOMRect,
    close: () => void,
    ignore: (target: EventTarget | null) => boolean,
  ) => ReactNode;
}) {
  const [anchor, setAnchor] = useState<DOMRect | null>(null);
  const summaryRef = useRef<HTMLButtonElement>(null);
  const ignoreSummary = useCallback((target: EventTarget | null) => target === summaryRef.current, []);
  const hex = color ? resolveColor(color, theme, theme.fg) ?? theme.fg : theme.fg;
  const picker = useColorPicker({
    value: color,
    fallback: theme.fg,
    theme,
    placement: 'below',
    onChange: (next) => onColorChange(typeof next === 'object' ? next : undefined),
  });

  const toggleSummary = () => {
    if (anchor) {
      setAnchor(null);
      return;
    }
    const rect = summaryRef.current?.getBoundingClientRect();
    if (rect) setAnchor(rect);
  };

  return (
    <span className="ed-options-group">
      <span className="ed-options-label">{label}</span>
      <button
        ref={summaryRef}
        type="button"
        className={`ed-preview-btn ed-pen-summary${anchor ? ' is-open' : ''}`}
        aria-label={summaryLabel}
        aria-haspopup="dialog"
        aria-expanded={!!anchor}
        title={summaryTitle}
        onClick={toggleSummary}
      >
        {summary}
        <i className="ed-preview-btn-corner" aria-hidden />
      </button>
      <button
        ref={picker.anchorRef}
        type="button"
        className={`ed-pen-color${picker.open ? ' is-open' : ''}`}
        style={{ background: hex }}
        aria-label={`${colorLabel}，点击打开取色器`}
        aria-haspopup="dialog"
        aria-expanded={picker.open}
        title={`${colorLabel} · 点击取色`}
        onClick={picker.toggle}
      />
      {anchor ? renderPanel(anchor, () => setAnchor(null), ignoreSummary) : null}
      {picker.picker}
    </span>
  );
}
