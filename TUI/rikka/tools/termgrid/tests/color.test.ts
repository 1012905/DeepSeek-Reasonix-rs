import { describe, expect, it } from 'vitest';
import { hexToHsv, hsvToHex, normalizeHex, rgbToHsv } from '../src/editor/model/color';
import { slotKey, tabForSlot } from '../src/editor/controls/color/slot';

// 输入一律归一成小写 #rrggbb，非法串交回 null
describe('normalizeHex', () => {
  it('接受缩写、大小写与缺省 #', () => {
    expect(normalizeHex('#ABC')).toBe('#aabbcc');
    expect(normalizeHex('AbCdEf')).toBe('#abcdef');
    expect(normalizeHex(' #fff ')).toBe('#ffffff');
  });

  it('位数不对、非十六进制或其他 CSS 颜色写法都不收', () => {
    expect(normalizeHex('#abcd')).toBeNull();
    expect(normalizeHex('#12345678')).toBeNull();
    expect(normalizeHex('xyz')).toBeNull();
    expect(normalizeHex('#12g')).toBeNull();
    expect(normalizeHex('rgb(1, 2, 3)')).toBeNull();
  });
});

// HSV 与 RGB 双向换算在色相边界和灰阶上稳定
describe('HSV 换算', () => {
  it('灰阶无饱和度，纯色落在原色相', () => {
    expect(rgbToHsv(0, 0, 0)).toEqual({ h: 0, s: 0, v: 0 });
    expect(rgbToHsv(255, 255, 255)).toEqual({ h: 0, s: 0, v: 1 });
    expect(rgbToHsv(255, 0, 0)).toEqual({ h: 0, s: 1, v: 1 });
  });

  it('色相 360 与 0 同色', () => {
    expect(hsvToHex({ h: 360, s: 1, v: 1 })).toBe('#ff0000');
    expect(hsvToHex({ h: 0, s: 1, v: 1 })).toBe('#ff0000');
  });

  it('hex → hsv → hex 往返不漂移', () => {
    for (const hex of ['#000000', '#ffffff', '#ff0000', '#00ff00', '#0000ff', '#ffff00', '#808080', '#804020']) {
      expect(hsvToHex(hexToHsv(hex))).toBe(hex);
    }
  });
});

// 槽值到分区与键的换算：前 16 个索引归主题色，其余归 256 色
describe('取色槽换算', () => {
  it('按类型与索引分区', () => {
    expect(tabForSlot({ kind: 'palette', index: 3 })).toBe('theme');
    expect(tabForSlot({ kind: 'palette', index: 16 })).toBe('palette');
    expect(tabForSlot({ kind: 'rgb', r: 1, g: 2, b: 3 })).toBe('custom');
    expect(tabForSlot('default')).toBe('custom');
    expect(tabForSlot(undefined)).toBe('custom');
  });

  it('键区分色板、RGB、置空与未设', () => {
    expect(slotKey({ kind: 'palette', index: 7 })).toBe('palette:7');
    expect(slotKey({ kind: 'rgb', r: 1, g: 2, b: 3 })).toBe('rgb:1,2,3');
    expect(slotKey('default')).toBe('default');
    expect(slotKey(undefined)).toBe('unset');
  });
});
