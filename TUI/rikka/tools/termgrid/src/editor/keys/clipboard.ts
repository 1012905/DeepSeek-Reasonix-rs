import { useEffect } from 'react';
import { useEditor, type EditorStore } from '../store';
import {
  CLIPBOARD_MIME,
  adoptPayload,
  decodePayload,
  encodePayload,
  payloadFromRuntime,
  textOfPayload,
  type ClipboardPayload,
} from '../store/clipboardPayload';
import { isEditableTarget } from './shortcuts';
import { canClaimClipboard, type ClipboardGate } from './clipboardGate';
import { isDesktop, writeClipboard } from '../../platform';

const OVERLAY_SELECTOR = '.ed-modal-backdrop, .ed-dropdown, .ed-canvas-menu, .ed-layer-menu, .ed-tool-menu, [role="dialog"]';

// 非折叠且有内容的页面文字选区；输入框内部的选区不算（输入框由 isEditableTarget 挡）
export const hasTextSelection = (): boolean => {
  const selection = window.getSelection();
  if (!selection) return false;
  return selection.rangeCount > 0 && !selection.isCollapsed && selection.toString().length > 0;
};

export const hasOpenOverlay = (): boolean => Boolean(document.querySelector(OVERLAY_SELECTOR));

// 独立页面里 body 也算应用焦点；嵌在宿主页时必须落在 #root 内
const appOwnsFocus = (): boolean => {
  const active = document.activeElement;
  if (!active || active === document.body || active === document.documentElement) return true;
  const root = document.getElementById('root');
  return !root || root.contains(active);
};

const readGate = (
  state: Pick<EditorStore, 'region' | 'selectedIds'>,
  target: EventTarget | null,
): ClipboardGate => ({
  inApp: appOwnsFocus(),
  editable: isEditableTarget(target) || isEditableTarget(document.activeElement),
  textSelected: hasTextSelection(),
  objectSelected: Boolean(state.region) || state.selectedIds.length > 0,
  overlayOpen: hasOpenOverlay(),
});

const writeEventPayload = (data: DataTransfer | null, payload: ClipboardPayload): void => {
  if (!data) return;
  const json = encodePayload(payload);
  let custom = true;
  try {
    data.setData(CLIPBOARD_MIME, json);
  } catch {
    // 不支持自定义 MIME 的浏览器退回 JSON 文本，至少保证同应用回粘
    custom = false;
  }
  try {
    data.setData('text/plain', custom ? textOfPayload(payload) : json);
  } catch {
    // 剪贴板事件不可写时保持内部缓冲可用
  }
};

const payloadFromEvent = (data: DataTransfer | null): ClipboardPayload | null => {
  if (!data) return null;
  return decodePayload(data.getData(CLIPBOARD_MIME)) ?? decodePayload(data.getData('text/plain'));
};

const writePayloadToSystem = async (payload: ClipboardPayload): Promise<boolean> => {
  const json = encodePayload(payload);
  const text = textOfPayload(payload);
  // 桌面端只有系统级文本剪贴板：自定义 MIME 走不了，JSON 文本仍保证同应用往返
  if (isDesktop) return writeClipboard(json);
  if (!navigator.clipboard) return false;
  try {
    if (typeof ClipboardItem !== 'undefined' && navigator.clipboard.write) {
      await navigator.clipboard.write([
        new ClipboardItem({
          'text/plain': new Blob([text], { type: 'text/plain' }),
          [CLIPBOARD_MIME]: new Blob([json], { type: CLIPBOARD_MIME }),
        }),
      ]);
      return true;
    }
  } catch {
    // 自定义 MIME 被拒时退回 JSON 文本，保留同应用往返
  }
  try {
    await navigator.clipboard.writeText(json);
    return true;
  } catch {
    return false;
  }
};

// 菜单复制：应用内动作 + 系统剪贴板写入，键盘粘贴与外部应用都拿得到
export const copySelectionToSystemClipboard = (
  state: Pick<EditorStore, 'copySelection'>,
): boolean => {
  if (!state.copySelection()) return false;
  const payload = payloadFromRuntime();
  if (payload) void writePayloadToSystem(payload);
  return true;
};

export const useNativeClipboard = () => {
  useEffect(() => {
    const onCopy = (event: ClipboardEvent) => {
      const state = useEditor.getState();
      if (!canClaimClipboard('copy', readGate(state, event.target))) return;
      if (!state.copySelection()) return;
      event.preventDefault();
      const payload = payloadFromRuntime();
      if (payload) writeEventPayload(event.clipboardData, payload);
    };

    const onCut = (event: ClipboardEvent) => {
      const state = useEditor.getState();
      if (!canClaimClipboard('cut', readGate(state, event.target))) return;
      if (!state.cutSelection()) return;
      event.preventDefault();
      const payload = payloadFromRuntime();
      if (payload) writeEventPayload(event.clipboardData, payload);
    };

    const onPaste = (event: ClipboardEvent) => {
      const state = useEditor.getState();
      if (!canClaimClipboard('paste', readGate(state, event.target))) return;
      const payload = payloadFromEvent(event.clipboardData);
      if (!payload) return;
      event.preventDefault();
      adoptPayload(payload);
      state.pasteClipboard();
    };

    document.addEventListener('copy', onCopy);
    document.addEventListener('cut', onCut);
    document.addEventListener('paste', onPaste);
    return () => {
      document.removeEventListener('copy', onCopy);
      document.removeEventListener('cut', onCut);
      document.removeEventListener('paste', onPaste);
    };
  }, []);
};
