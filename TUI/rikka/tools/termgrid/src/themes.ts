import { colord } from 'colord';
import type { CanvasDoc, ColorRef, ColorSlot } from './types';

export interface Theme {
  id: string;
  name: string;
  bg: string;
  fg: string;
  ansi: string[];
}

export const THEMES: Theme[] = [
  {
    id: 'xterm',
    name: 'xterm',
    bg: '#000000',
    fg: '#e5e5e5',
    ansi: [
      '#000000', '#cd0000', '#00cd00', '#cdcd00',
      '#0000ee', '#cd00cd', '#00cdcd', '#e5e5e5',
      '#7f7f7f', '#ff0000', '#00ff00', '#ffff00',
      '#5c5cff', '#ff00ff', '#00ffff', '#ffffff',
    ],
  },
  {
    id: 'dracula',
    name: 'Dracula',
    bg: '#282a36',
    fg: '#f8f8f2',
    ansi: [
      '#21222c', '#ff5555', '#50fa7b', '#f1fa8c',
      '#bd93f9', '#ff79c6', '#8be9fd', '#f8f8f2',
      '#6272a4', '#ff6e6e', '#69ff94', '#ffffa5',
      '#d6acff', '#ff92df', '#a4ffff', '#ffffff',
    ],
  },
  {
    id: 'nord',
    name: 'Nord',
    bg: '#2e3440',
    fg: '#d8dee9',
    ansi: [
      '#3b4252', '#bf616a', '#a3be8c', '#ebcb8b',
      '#81a1c1', '#b48ead', '#88c0d0', '#e5e9f0',
      '#4c566a', '#bf616a', '#a3be8c', '#ebcb8b',
      '#81a1c1', '#b48ead', '#8fbcbb', '#eceff4',
    ],
  },
  {
    id: 'tokyo-night',
    name: 'Tokyo Night',
    bg: '#1a1b26',
    fg: '#c0caf5',
    ansi: [
      '#15161e', '#f7768e', '#9ece6a', '#e0af68',
      '#7aa2f7', '#bb9af7', '#7dcfff', '#a9b1d6',
      '#414868', '#f7768e', '#9ece6a', '#e0af68',
      '#7aa2f7', '#bb9af7', '#7dcfff', '#c0caf5',
    ],
  },
  {
    id: 'gruvbox',
    name: 'Gruvbox Dark',
    bg: '#282828',
    fg: '#ebdbb2',
    ansi: [
      '#282828', '#cc241d', '#98971a', '#d79921',
      '#458588', '#b16286', '#689d6a', '#a89984',
      '#928374', '#fb4934', '#b8bb26', '#fabd2f',
      '#83a598', '#d3869b', '#8ec07c', '#ebdbb2',
    ],
  },
  {
    id: 'one-dark',
    name: 'One Dark',
    bg: '#282c34',
    fg: '#abb2bf',
    ansi: [
      '#282c34', '#e06c75', '#98c379', '#e5c07b',
      '#61afef', '#c678dd', '#56b6c2', '#abb2bf',
      '#5c6370', '#e06c75', '#98c379', '#e5c07b',
      '#61afef', '#c678dd', '#56b6c2', '#ffffff',
    ],
  },
  {
    id: 'solarized-dark',
    name: 'Solarized Dark',
    bg: '#002b36',
    fg: '#839496',
    ansi: [
      '#073642', '#dc322f', '#859900', '#b58900',
      '#268bd2', '#d33682', '#2aa198', '#eee8d5',
      '#002b36', '#cb4b16', '#586e75', '#657b83',
      '#839496', '#6c71c4', '#93a1a1', '#fdf6e3',
    ],
  },
  {
    id: 'solarized-light',
    name: 'Solarized Light',
    bg: '#fdf6e3',
    fg: '#586e75',
    ansi: [
      '#073642', '#dc322f', '#859900', '#b58900',
      '#268bd2', '#d33682', '#2aa198', '#eee8d5',
      '#002b36', '#cb4b16', '#586e75', '#657b83',
      '#839496', '#6c71c4', '#93a1a1', '#fdf6e3',
    ],
  },
  {
    id: 'catppuccin',
    name: 'Catppuccin Mocha',
    bg: '#1e1e2e',
    fg: '#cdd6f4',
    ansi: [
      '#45475a', '#f38ba8', '#a6e3a1', '#f9e2af',
      '#89b4fa', '#f5c2e7', '#94e2d5', '#bac2de',
      '#585b70', '#f38ba8', '#a6e3a1', '#f9e2af',
      '#89b4fa', '#f5c2e7', '#94e2d5', '#cdd6f4',
    ],
  },
];

export const getTheme = (id: string): Theme => THEMES.find((t) => t.id === id) ?? THEMES[0];

// 画布主题：内置主题 + 可选默认前景覆盖
export const themeOf = (canvas: Pick<CanvasDoc, 'theme' | 'defaultFg'>): Theme => {
  const base = getTheme(canvas.theme);
  const fg = canvas.defaultFg ? resolveRef(canvas.defaultFg, base) : undefined;
  return fg ? { ...base, fg } : base;
};

export const rgbToHex = (r: number, g: number, b: number) => colord({ r, g, b }).toHex();

export const hexToRgb = (hex: string): [number, number, number] => {
  const { r, g, b } = colord(hex).toRgb();
  return [r, g, b];
};

const CUBE = [0, 95, 135, 175, 215, 255];

export const buildPalette = (theme: Theme): string[] => {
  const out = theme.ansi.slice(0, 16);
  for (let r = 0; r < 6; r += 1) {
    for (let g = 0; g < 6; g += 1) {
      for (let b = 0; b < 6; b += 1) out.push(rgbToHex(CUBE[r], CUBE[g], CUBE[b]));
    }
  }
  for (let i = 0; i < 24; i += 1) {
    const level = 8 + i * 10;
    out.push(rgbToHex(level, level, level));
  }
  return out;
};

export const luminance = (hex: string) => {
  const [r, g, b] = hexToRgb(hex);
  return (0.299 * r + 0.587 * g + 0.114 * b) / 255;
};

export const isLight = (hex: string) => luminance(hex) > 0.55;

const paletteCache = new Map<string, string[]>();

export const paletteFor = (theme: Theme): string[] => {
  let palette = paletteCache.get(theme.id);
  if (!palette) {
    palette = buildPalette(theme);
    paletteCache.set(theme.id, palette);
  }
  return palette;
};

export const resolveRef = (ref: ColorRef, theme: Theme): string => {
  if (ref.kind === 'rgb') return rgbToHex(ref.r, ref.g, ref.b);
  return paletteFor(theme)[ref.index] ?? theme.fg;
};

// 具体色在界面上的短标签：索引直接给数字，RGB 给大写十六进制
export const colorRefLabel = (ref: ColorRef) =>
  ref.kind === 'palette' ? String(ref.index) : rgbToHex(ref.r, ref.g, ref.b).toUpperCase();

// 不设与置空在求值阶段都落回 fallback，区别只存在于合成阶段
export const resolveColor = (
  slot: ColorSlot | undefined,
  theme: Theme,
  fallback: string | null,
): string | null => {
  if (slot === undefined || slot === 'default' || typeof slot === 'string') return fallback;
  return resolveRef(slot, theme);
};

// 把已求值的 hex 转回色板索引，命中则存索引，否则存 RGB
export const refFromHex = (hex: string, theme: Theme): ColorRef => {
  const palette = paletteFor(theme);
  const index = palette.findIndex((item) => item.toLowerCase() === hex.toLowerCase());
  if (index >= 0) return { kind: 'palette', index };
  const [r, g, b] = hexToRgb(hex);
  return { kind: 'rgb', r, g, b };
};
