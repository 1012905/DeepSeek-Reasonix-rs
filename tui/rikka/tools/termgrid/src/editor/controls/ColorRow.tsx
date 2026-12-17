import type { ColorSlot } from '../../types';
import { colorState } from '../../types';
import { colorRefLabel, refFromHex, resolveColor } from '../../themes';
import { useActiveTheme } from '../store';
import { useColorPicker } from './color';
import { StyleRow, Tri } from './rows';

// 颜色槽：三态加当前色块，点「具体」或色块打开取色器
export const ColorRow = ({
  label,
  value,
  mixed = false,
  fallbackHex,
  onChange,
}: {
  label: string;
  value?: ColorSlot;
  mixed?: boolean;
  fallbackHex: string;
  onChange: (value?: ColorSlot) => void;
}) => {
  const theme = useActiveTheme();
  const picker = useColorPicker({ value, fallback: fallbackHex, onChange });
  const state = colorState(value);
  const ref = typeof value === 'object' ? value : null;
  const hex = resolveColor(value, theme, fallbackHex) ?? fallbackHex;
  return (
    <>
      <StyleRow label={label}>
        <Tri
          state={state}
          mixed={mixed}
          clearLabel="默认"
          valueLabel="具体"
          onChange={(next) => {
            if (next === 'unset') {
              onChange(undefined);
            } else if (next === 'clear') {
              onChange('default');
            } else {
              if (state !== 'value') onChange(refFromHex(hex, theme));
              picker.openPicker();
            }
          }}
        />
        <button
          ref={picker.anchorRef}
          type="button"
          className={`ed-color-chip${ref ? '' : ' is-none'}${mixed ? ' is-mixed' : ''}`}
          style={ref && !mixed ? { background: hex } : undefined}
          title={mixed ? '多值 · 打开取色器' : ref ? `打开取色器 · ${colorRefLabel(ref)}` : '打开取色器'}
          aria-label="打开取色器"
          onClick={picker.toggle}
        />
        {ref && !mixed ? <span className="ed-color-ref">{colorRefLabel(ref)}</span> : null}
      </StyleRow>
      {picker.picker}
    </>
  );
};
