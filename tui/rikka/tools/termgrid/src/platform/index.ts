import type { Platform, Storage } from './types';
import { webPlatform } from './web';

export type { ExportFile, OpenedFile, Storage } from './types';

// Tauri 注入的内部对象；没有它就是在普通浏览器里跑
export const isDesktop = typeof window !== 'undefined' && '__TAURI_INTERNALS__' in window;

let current: Platform = webPlatform;

/**
 * 进编辑器之前调用：桌面端把存档读进内存，之后存储读写仍然同步
 * 必须在 import App 之前跑完，store 在模块求值时就同步读存档
 */
export const bootPlatform = async (): Promise<void> => {
  if (!isDesktop) return;
  try {
    const { desktopPlatform } = await import('./desktop');
    await desktopPlatform.storage.hydrate();
    current = desktopPlatform;
  } catch (error) {
    // 存档读不出来也要能进编辑器：退回浏览器存档，至少不让启动卡死
    console.warn('[termgrid] 桌面存档不可用，改用浏览器存储', error);
  }
};

export const storage: Storage = {
  hydrate: () => current.storage.hydrate(),
  read: (key) => current.storage.read(key),
  write: (key, value) => current.storage.write(key, value),
  remove: (key) => current.storage.remove(key),
  keys: (prefix) => current.storage.keys(prefix),
  flush: () => current.storage.flush(),
  onStatus: (listener) => current.storage.onStatus(listener),
};

export const httpFetch: typeof fetch = (input, init) => current.httpFetch(input, init);

export const saveFiles = (files: Parameters<Platform['saveFiles']>[0]) => current.saveFiles(files);

export const openJsonFile = () => current.openJsonFile();

export const writeClipboard = (text: string) => current.writeClipboard(text);

export const onBeforeClose = (handler: () => Promise<void>) => current.onBeforeClose(handler);
