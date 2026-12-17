import { useCallback, useRef, useState } from 'react';
import type { ColorSlot } from '../../../types';
import type { Theme } from '../../../themes';
import ColorPicker from './ColorPicker';

export interface UseColorPickerOptions {
  value?: ColorSlot;
  fallback: string;
  theme?: Theme;
  placement?: 'side' | 'below';
  onChange: (value: ColorSlot) => void;
}

// 色块与取色器的唯一接线：锚点、开合状态和浮层都从这里出
export function useColorPicker({
  value,
  fallback,
  theme,
  placement,
  onChange,
}: UseColorPickerOptions) {
  const [open, setOpen] = useState(false);
  const anchorRef = useRef<HTMLButtonElement>(null);
  const toggle = useCallback(() => setOpen((prev) => !prev), []);
  const openPicker = useCallback(() => setOpen(true), []);
  const close = useCallback(() => setOpen(false), []);

  const picker = (
    <ColorPicker
      open={open}
      anchor={anchorRef.current}
      value={value}
      fallback={fallback}
      theme={theme}
      placement={placement}
      onChange={onChange}
      onClose={close}
    />
  );

  return { anchorRef, open, toggle, openPicker, picker };
}
