import { invoke } from '@tauri-apps/api/core';
import { listen } from '@tauri-apps/api/event';
import { join } from '@tauri-apps/api/path';
import { getCurrentWindow } from '@tauri-apps/api/window';
import { open, save } from '@tauri-apps/plugin-dialog';
import { writeText } from '@tauri-apps/plugin-clipboard-manager';
import { fetch as tauriFetch } from '@tauri-apps/plugin-http';
import type { ExportFile, OpenedFile, Platform, Storage } from './types';

// 逻辑存档名 → 存档目录里的文件。文件名是给人看的，键是代码里的常量
const FILES: [string, string][] = [
  ['termgrid.project.v1', 'project.json'],
  ['termgrid.prefs.v1', 'prefs.json'],
  ['rikka-tui:ai:settings', 'ai-settings.json'],
  ['rikka-tui:ai:chat:index', 'ai-chat-index.json'],
];
const CHAT_KEY = 'rikka-tui:ai:chat:';
const CHAT_FILE = /^ai-chat-([A-Za-z0-9_-]{1,64})\.json$/;
const SESSION_FILES_KEY = 'rikka-tui:ai:files:session:';
const SESSION_FILES_FILE = /^ai-files-session-([A-Za-z0-9_-]{1,64})\.json$/;

const fileOf = (key: string): string => {
  const known = FILES.find(([name]) => name === key);
  if (known) return known[1];
  if (key.startsWith(CHAT_KEY)) return `ai-chat-${key.slice(CHAT_KEY.length)}.json`;
  if (key.startsWith(SESSION_FILES_KEY)) {
    return `ai-files-session-${key.slice(SESSION_FILES_KEY.length)}.json`;
  }
  return `${key.replace(/[^A-Za-z0-9._-]+/g, '-')}.json`;
};

// 存档目录里不认识的文件一律不接管，用户自己放的东西不会被改写
const keyOf = (file: string): string | null => {
  const known = FILES.find(([, name]) => name === file);
  if (known) return known[0];
  const chat = CHAT_FILE.exec(file);
  if (chat) return `${CHAT_KEY}${chat[1]}`;
  const files = SESSION_FILES_FILE.exec(file);
  return files ? `${SESSION_FILES_KEY}${files[1]}` : null;
};

const listeners = new Set<(ok: boolean) => void>();
const cache = new Map<string, string>();
// null 表示这条存档要删掉
const dirty = new Map<string, string | null>();
let timer: number | undefined;
let running: Promise<void> | null = null;
let closeHooked = false;

const notify = (ok: boolean) => {
  for (const listener of listeners) listener(ok);
};

const drain = async (): Promise<void> => {
  let ok = true;
  while (dirty.size) {
    const batch = [...dirty];
    dirty.clear();
    for (const [file, value] of batch) {
      try {
        if (value === null) await invoke('store_delete', { name: file });
        else await invoke('store_write', { name: file, contents: value });
      } catch (error) {
        ok = false;
        dirty.set(file, value);
        console.warn(`[termgrid] 无法写入存档 ${file}`, error);
      }
    }
    // 写失败就停在队列里，等下次改动再试，不在同一轮里死循环
    if (!ok) break;
  }
  notify(ok);
};

const flush = (): Promise<void> => {
  if (timer !== undefined) {
    window.clearTimeout(timer);
    timer = undefined;
  }
  running ??= drain().finally(() => {
    running = null;
  });
  return running;
};

// 上游（项目 500ms、偏好 400ms）已经节流过，这里只做一点点合并，避免同一次改动写两遍
const schedule = () => {
  if (running) return;
  window.clearTimeout(timer);
  timer = window.setTimeout(() => {
    timer = undefined;
    void flush();
  }, 120);
};

const storage: Storage = {
  hydrate: async () => {
    const names = await invoke<string[]>('store_list');
    for (const file of names) {
      const key = keyOf(file);
      if (!key) continue;
      const value = await invoke<string | null>('store_read', { name: file });
      if (value !== null) cache.set(key, value);
    }
  },

  read: (key) => cache.get(key) ?? null,

  write: (key, value) => {
    cache.set(key, value);
    dirty.set(fileOf(key), value);
    schedule();
    return true;
  },

  remove: (key) => {
    cache.delete(key);
    dirty.set(fileOf(key), null);
    schedule();
  },

  keys: (prefix) => [...cache.keys()].filter((key) => key.startsWith(prefix)),

  flush,

  onStatus: (listener) => {
    listeners.add(listener);
  },
};

const CHUNK = 0x8000;

const toBase64 = (bytes: Uint8Array): string => {
  let binary = '';
  for (let offset = 0; offset < bytes.length; offset += CHUNK) {
    binary += String.fromCharCode(...bytes.subarray(offset, offset + CHUNK));
  }
  return btoa(binary);
};

const extOf = (name: string): string => name.slice(name.lastIndexOf('.') + 1).toLowerCase();

const filterOf = (name: string) => {
  const ext = extOf(name);
  return { name: ext === 'png' ? 'PNG 图片' : 'TermGrid 项目', extensions: [ext] };
};

// 用户手输文件名时补上扩展名，避免存出一个没有后缀的文件
const withExt = (path: string, ext: string): string =>
  (path.toLowerCase().endsWith(`.${ext}`) ? path : `${path}.${ext}`);

const uniqueName = (name: string, used: Set<string>): string => {
  if (!used.has(name)) {
    used.add(name);
    return name;
  }
  const dot = name.lastIndexOf('.');
  const stem = dot > 0 ? name.slice(0, dot) : name;
  const ext = dot > 0 ? name.slice(dot) : '';
  for (let index = 2; ; index += 1) {
    const candidate = `${stem}-${index}${ext}`;
    if (!used.has(candidate)) {
      used.add(candidate);
      return candidate;
    }
  }
};

const baseName = (path: string): string => path.split(/[\\/]/).pop() ?? path;

const write = async (path: string, file: ExportFile) => {
  const bytes = new Uint8Array(await file.data.arrayBuffer());
  await invoke('write_file', { path, data: toBase64(bytes) });
};

export const desktopPlatform: Platform = {
  storage,

  // 插件由 Rust 的 reqwest 发出，不受 WebView CORS 限制
  httpFetch: (input, init) => tauriFetch(input, init),

  saveFiles: async (files) => {
    if (!files.length) return true;
    try {
      if (files.length === 1) {
        const [file] = files;
        const target = await save({ defaultPath: file.name, filters: [filterOf(file.name)] });
        if (typeof target !== 'string') return true;
        await write(withExt(target, extOf(file.name)), file);
        return true;
      }
      // 多张 PNG 逐张弹保存框没法用，选一次目录全部写进去
      const dir = await open({ directory: true, multiple: false, title: '选择导出目录' });
      if (typeof dir !== 'string') return true;
      const used = new Set<string>();
      for (const file of files) {
        await write(await join(dir, uniqueName(file.name, used)), file);
      }
      return true;
    } catch (error) {
      console.warn('[termgrid] 导出写入失败', error);
      return false;
    }
  },

  openJsonFile: async (): Promise<OpenedFile | null> => {
    const picked = await open({
      multiple: false,
      directory: false,
      filters: [{ name: 'TermGrid 项目', extensions: ['json'] }],
    });
    if (typeof picked !== 'string') return null;
    const text = await invoke<string>('read_text_file', { path: picked });
    return { name: baseName(picked), text };
  },

  writeClipboard: async (text) => {
    try {
      await writeText(text);
      return true;
    } catch {
      return false;
    }
  },

  onBeforeClose: (handler) => {
    if (closeHooked) return;
    closeHooked = true;
    const win = getCurrentWindow();
    // 点 X 由 Rust 侧在 app 事件里拦下并 hide，通常不会送到前端；这里兜底防止 SDK 收到后自己销毁窗口
    void win.onCloseRequested(async (event) => {
      event.preventDefault();
      await handler();
    });
    // 托盘「退出」：落盘完再真的结束进程
    void listen('termgrid://quit', async () => {
      await handler();
      await invoke('quit_app');
    });
  },
};
