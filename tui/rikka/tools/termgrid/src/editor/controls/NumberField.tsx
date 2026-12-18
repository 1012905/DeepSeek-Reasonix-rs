import { useRef } from 'react';
import { useEditor } from '../store';

// 数字输入：聚焦时开一笔撤销，失焦时提交或丢弃
export function NumberField({
  label,
  value,
  min,
  max,
  disabled,
  onChange,
}: {
  label: string;
  value: number;
  min?: number;
  max?: number;
  disabled?: boolean;
  onChange: (value: number) => void;
}) {
  const begin = useEditor((s) => s.begin);
  const commit = useEditor((s) => s.commit);
  const abort = useEditor((s) => s.abort);
  const dirty = useRef(false);
  return (
    <label className={`ed-field${disabled ? ' is-disabled' : ''}`}>
      <span>{label}</span>
      <input
        type="number"
        value={Number.isFinite(value) ? value : 0}
        min={min}
        max={max}
        disabled={disabled}
        onFocus={() => {
          begin();
          dirty.current = false;
        }}
        onChange={(e) => {
          const next = e.target.valueAsNumber;
          if (!Number.isFinite(next)) return;
          dirty.current = true;
          onChange(next);
        }}
        onBlur={() => {
          if (dirty.current) commit();
          else abort();
        }}
      />
    </label>
  );
}
