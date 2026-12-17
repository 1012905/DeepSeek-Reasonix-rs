import { describe, expect, it } from 'vitest';
import { canClaimClipboard, type ClipboardGate } from '../src/editor/keys/clipboardGate';
import {
  adoptPayload,
  decodePayload,
  encodePayload,
  payloadFromRuntime,
  textOfPayload,
  type ClipboardPayload,
} from '../src/editor/store/clipboardPayload';

const gate = (overrides: Partial<ClipboardGate> = {}): ClipboardGate => ({
  inApp: true,
  editable: false,
  textSelected: false,
  objectSelected: true,
  overlayOpen: false,
  ...overrides,
});

describe('clipboard gate', () => {
  it('文字选区优先于对象选区', () => {
    expect(canClaimClipboard('copy', gate({ textSelected: true }))).toBe(false);
    expect(canClaimClipboard('cut', gate({ textSelected: true }))).toBe(false);
  });

  it('没有对象时不认领复制和剪切', () => {
    expect(canClaimClipboard('copy', gate({ objectSelected: false }))).toBe(false);
    expect(canClaimClipboard('cut', gate({ objectSelected: false }))).toBe(false);
  });

  it('输入控件与浮层让位，粘贴不受文字选区影响', () => {
    expect(canClaimClipboard('paste', gate({ editable: true }))).toBe(false);
    expect(canClaimClipboard('paste', gate({ overlayOpen: true }))).toBe(false);
    expect(canClaimClipboard('paste', gate({ textSelected: true }))).toBe(true);
  });

  it('应用外焦点不认领', () => {
    expect(canClaimClipboard('copy', gate({ inApp: false }))).toBe(false);
    expect(canClaimClipboard('paste', gate({ inApp: false }))).toBe(false);
  });
});

describe('clipboard payload', () => {
  it('图层载荷往返保留结构与可读文本', () => {
    const payload: ClipboardPayload = {
      format: 'termgrid.clipboard',
      version: 1,
      kind: 'layers',
      layers: [
        {
          id: 'layer-1',
          name: '标题',
          type: 'raster',
          visible: true,
          locked: false,
          cells: { '0,0': { ch: 'A' } },
        },
      ],
    };
    const decoded = decodePayload(encodePayload(payload));
    expect(decoded).toEqual(payload);
    expect(textOfPayload(payload)).toBe('标题');
  });

  it('选区载荷保留尺寸与格子', () => {
    const payload: ClipboardPayload = {
      format: 'termgrid.clipboard',
      version: 1,
      kind: 'region',
      w: 3,
      h: 2,
      cells: { '0,0': { ch: 'A' }, '1,1': { ch: 'B' } },
    };
    const decoded = decodePayload(encodePayload(payload));
    expect(decoded).toEqual(payload);
    expect(textOfPayload(payload)).toBe('A  \n B ');
  });

  it('拒绝版本不符、越界与空载荷', () => {
    expect(decodePayload('{"format":"termgrid.clipboard","version":2,"kind":"layers","layers":[]}')).toBeNull();
    expect(decodePayload('{"format":"termgrid.clipboard","version":1,"kind":"region","w":0,"h":2,"cells":{"0,0":{"ch":"A"}}}')).toBeNull();
    expect(decodePayload('{"format":"termgrid.clipboard","version":1,"kind":"region","w":2,"h":2,"cells":{}}')).toBeNull();
    expect(decodePayload('标题\n副标题')).toBeNull();
  });

  it('粘贴前把载荷放回运行时剪贴板', () => {
    const layers: ClipboardPayload = {
      format: 'termgrid.clipboard',
      version: 1,
      kind: 'layers',
      layers: [{ id: 'layer-2', name: '图层', type: 'raster', visible: true, locked: false, cells: {} }],
    };
    adoptPayload(layers);
    expect(payloadFromRuntime()).toEqual(layers);

    const region: ClipboardPayload = {
      format: 'termgrid.clipboard',
      version: 1,
      kind: 'region',
      w: 2,
      h: 1,
      cells: { '0,0': { ch: 'A' }, '1,0': { ch: 'B' } },
    };
    adoptPayload(region);
    expect(payloadFromRuntime()).toEqual(region);
  });
});
