import type { ExportFile, OpenedFile, Platform, Storage } from './types';

/** 连续下载之间留出的间隔，避免浏览器把后一张当弹窗拦掉 */
const DOWNLOAD_GAP = 250;

const listeners = new Set<(ok: boolean) => void>();
const notify = (ok: boolean) => {
  for (const listener of listeners) listener(ok);
};

// 浏览器：存档仍在 localStorage，读写同步，没有排队概念
const storage: Storage = {
  hydrate: async () => {},

  read: (key) => {
    try {
      return localStorage.getItem(key);
    } catch {
      return null;
    }
  },

  write: (key, value) => {
    try {
      localStorage.setItem(key, value);
      return true;
    } catch {
      notify(false);
      return false;
    }
  },

  remove: (key) => {
    try {
      localStorage.removeItem(key);
    } catch {
      // 存储不可用时没有条目可删
    }
  },

  keys: (prefix) => {
    const out: string[] = [];
    try {
      for (const key of Object.keys(localStorage)) {
        if (key.startsWith(prefix)) out.push(key);
      }
    } catch {
      // 存储不可用时当作空
    }
    return out;
  },

  flush: async () => {},

  onStatus: (listener) => {
    listeners.add(listener);
  },
};

const download = (file: ExportFile): void => {
  const url = URL.createObjectURL(file.data);
  const anchor = document.createElement('a');
  anchor.href = url;
  anchor.download = file.name;
  anchor.click();
  setTimeout(() => URL.revokeObjectURL(url), 2000);
};

export const webPlatform: Platform = {
  storage,

  httpFetch: (input, init) => globalThis.fetch(input, init),

  saveFiles: async (files) => {
    files.forEach((file, index) => {
      if (index === 0) download(file);
      else setTimeout(() => download(file), index * DOWNLOAD_GAP);
    });
    return true;
  },

  // 取消时浏览器只发 cancel 事件，用不到 change；两者都收，谁先到算谁
  openJsonFile: () => new Promise<OpenedFile | null>((resolve) => {
    const input = document.createElement('input');
    input.type = 'file';
    input.accept = '.json,application/json';
    input.style.display = 'none';
    const finish = (result: OpenedFile | null) => {
      input.remove();
      resolve(result);
    };
    input.addEventListener('cancel', () => finish(null));
    input.addEventListener('change', () => {
      const file = input.files?.[0];
      if (!file) {
        finish(null);
        return;
      }
      void file.text().then((text) => finish({ name: file.name, text }), () => finish(null));
    });
    document.body.appendChild(input);
    input.click();
  }),

  writeClipboard: async (text) => {
    try {
      await navigator.clipboard.writeText(text);
      return true;
    } catch {
      return false;
    }
  },

  onBeforeClose: () => {},
};
