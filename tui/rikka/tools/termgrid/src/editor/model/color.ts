import { colord } from 'colord';
import { hexToRgb } from '../../themes';

export interface Hsv {
  h: number;
  s: number;
  v: number;
}

export const clamp01 = (value: number) => Math.max(0, Math.min(1, value));

export const rgbToHsv = (r: number, g: number, b: number): Hsv => {
  const rn = r / 255;
  const gn = g / 255;
  const bn = b / 255;
  const max = Math.max(rn, gn, bn);
  const min = Math.min(rn, gn, bn);
  const d = max - min;
  let h = 0;
  if (d) {
    if (max === rn) h = ((gn - bn) / d) % 6;
    else if (max === gn) h = (bn - rn) / d + 2;
    else h = (rn - gn) / d + 4;
    h *= 60;
    if (h < 0) h += 360;
  }
  return { h, s: max === 0 ? 0 : d / max, v: max };
};

export const hexToHsv = (hex: string): Hsv => {
  const [r, g, b] = hexToRgb(hex);
  return rgbToHsv(r, g, b);
};

export const hsvToHex = ({ h, s, v }: Hsv): string => colord({ h, s: s * 100, v: v * 100 }).toHex();

// 只接受 3 / 6 位 HEX；其他 CSS 颜色语法与带透明度的写法不进入文档
export const normalizeHex = (raw: string): string | null => {
  const value = raw.trim();
  if (!/^#?(?:[0-9a-f]{3}|[0-9a-f]{6})$/i.test(value)) return null;
  return colord(value.startsWith('#') ? value : `#${value}`).toHex();
};
