import { RotateCcw } from 'lucide-react';
import type { ColorRef } from '../../types';
import type { Theme } from '../../themes';
import { colorRefLabel, resolveRef } from '../../themes';
import { useColorPicker } from './color';

// 单个颜色字段：色块 + 当前值；留空表示跟随主题。compact 只留色块，具体色旁给复位图标
export function ColorField({
  label,
  value,
  fallback,
  theme,
  onChange,
  emptyLabel = '跟随主题',
  clearLabel = '跟随主题',
  disabled = false,
  compact = false,
}: {
  label: string;
  value?: ColorRef;
  fallback: string;
  theme: Theme;
  onChange: (value?: ColorRef) => void;
  emptyLabel?: string;
  clearLabel?: string;
  disabled?: boolean;
  compact?: boolean;
}) {
  const hex = value ? resolveRef(value, theme) : fallback;
  const picker = useColorPicker({
    theme,
    value,
    fallback,
    onChange: (next) => onChange(typeof next === 'object' ? next : undefined),
  });
  return (
    <div className={`ed-field${compact ? ' is-compact' : ' ed-field-wide'}${disabled ? ' is-disabled' : ''}`}>
      <span>{label}</span>
      <div className="ed-color-field">
        <button
          ref={picker.anchorRef}
          type="button"
          className="ed-color-chip"
          style={{ background: hex }}
          title="打开取色器"
          aria-label="打开取色器"
          disabled={disabled}
          onClick={picker.toggle}
        />
        {compact ? null : (
          <span className="ed-color-ref">
            {value ? `${colorRefLabel(value)} · ${hex.toUpperCase()}` : `${emptyLabel} · ${fallback.toUpperCase()}`}
          </span>
        )}
        {value ? (
          compact ? (
            <button
              type="button"
              className="ed-color-clear"
              title={clearLabel}
              aria-label={clearLabel}
              disabled={disabled}
              onClick={() => onChange(undefined)}
            >
              <RotateCcw size={11} />
            </button>
          ) : (
            <button
              type="button"
              className="ed-color-follow"
              disabled={disabled}
              onClick={() => onChange(undefined)}
            >
              {clearLabel}
            </button>
          )
        ) : null}
      </div>
      {picker.picker}
    </div>
  );
}
