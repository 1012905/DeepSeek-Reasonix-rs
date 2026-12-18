import {
  CHAT_STORAGE_VERSION,
  ChatStorageError,
  createIndexedDBChatStorage,
  type ChatSessionRecord,
  type ChatStorage,
  type ChatWorkspaceIndex,
} from '@rikka-agentjs/chat-core';

import { isDesktop, storage } from '../../platform';
import type { Storage } from '../../platform/types';

export const CHAT_INDEX_KEY = 'rikka-tui:ai:chat:index';
export const CHAT_SESSION_KEY_PREFIX = 'rikka-tui:ai:chat:';

const SESSION_ID = /^[A-Za-z0-9_-]{1,64}$/;
const sessionKey = (id: string) => `${CHAT_SESSION_KEY_PREFIX}${id}`;

export const isChatSessionId = (value: unknown): value is string =>
  typeof value === 'string' && SESSION_ID.test(value);

const parse = <T>(raw: string, key: string): T => {
  try {
    return JSON.parse(raw) as T;
  } catch {
    throw new ChatStorageError('format', `聊天存档无法解析：${key}`);
  }
};

const write = (source: Pick<Storage, 'write'>, key: string, value: unknown): void => {
  if (!source.write(key, JSON.stringify(value))) {
    throw new ChatStorageError('unavailable', `聊天存档无法写入：${key}`);
  }
};

const readSession = (source: Pick<Storage, 'read'>, id: string): ChatSessionRecord | null => {
  if (!isChatSessionId(id)) return null;
  const raw = source.read(sessionKey(id));
  return raw === null ? null : parse<ChatSessionRecord>(raw, sessionKey(id));
};

/** 扫会话文件重建索引：索引丢失或漏项时仍能恢复正文 */
const rebuildIndex = (source: Pick<Storage, 'read' | 'keys'>): ChatWorkspaceIndex | null => {
  const records: ChatSessionRecord[] = [];
  for (const key of source.keys(CHAT_SESSION_KEY_PREFIX)) {
    if (key === CHAT_INDEX_KEY) continue;
    const id = key.slice(CHAT_SESSION_KEY_PREFIX.length);
    if (!isChatSessionId(id)) continue;
    let record: ChatSessionRecord | null;
    try {
      record = readSession(source, id);
    } catch (error) {
      if (error instanceof ChatStorageError && error.code === 'version') throw error;
      continue;
    }
    if (!record || record.id !== id) continue;
    records.push(record);
  }
  if (records.length === 0) return null;
  records.sort((a, b) => a.updatedAt - b.updatedAt);
  return {
    version: CHAT_STORAGE_VERSION,
    activeId: null,
    settings: null,
    sessionIds: records.map((record) => record.id),
  };
};

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  typeof value === 'object' && value !== null && !Array.isArray(value);

/** 索引存在时补齐漏写的会话文件，并过滤非法 id */
const normalizeIndex = (
  raw: Record<string, unknown>,
  source: Pick<Storage, 'read' | 'keys'>,
): ChatWorkspaceIndex => {
  if (raw.version !== CHAT_STORAGE_VERSION) return raw as unknown as ChatWorkspaceIndex;

  const ids = new Set<string>();
  if (Array.isArray(raw.sessionIds)) {
    for (const value of raw.sessionIds) if (isChatSessionId(value)) ids.add(value);
  }
  for (const key of source.keys(CHAT_SESSION_KEY_PREFIX)) {
    if (key === CHAT_INDEX_KEY) continue;
    const id = key.slice(CHAT_SESSION_KEY_PREFIX.length);
    if (isChatSessionId(id)) ids.add(id);
  }

  return {
    version: CHAT_STORAGE_VERSION,
    activeId: isChatSessionId(raw.activeId) && ids.has(raw.activeId) ? raw.activeId : null,
    settings: isPlainObject(raw.settings) ? (raw.settings as unknown as ChatWorkspaceIndex['settings']) : null,
    sessionIds: [...ids],
  };
};

/** 桌面端接平台存档，浏览器端走 IndexedDB */
export const createPlatformChatStorage = (
  source: Pick<Storage, 'read' | 'write' | 'remove' | 'keys'> = storage,
): ChatStorage => ({
  async readIndex() {
    const raw = source.read(CHAT_INDEX_KEY);
    if (raw === null) return rebuildIndex(source);
    let parsed: unknown;
    try {
      parsed = JSON.parse(raw);
    } catch {
      return rebuildIndex(source);
    }
    if (!isPlainObject(parsed)) return rebuildIndex(source);
    return normalizeIndex(parsed, source);
  },

  async writeIndex(index) {
    write(source, CHAT_INDEX_KEY, index);
  },

  async readSession(id) {
    return readSession(source, id);
  },

  async writeSession(record) {
    if (!isChatSessionId(record.id)) {
      throw new ChatStorageError('format', `非法聊天会话 id：${record.id}`);
    }
    write(source, sessionKey(record.id), record);
  },

  async deleteSession(id) {
    if (isChatSessionId(id)) source.remove(sessionKey(id));
  },
});

export const createChatStorage = (): ChatStorage => {
  if (isDesktop) return createPlatformChatStorage();
  try {
    return createIndexedDBChatStorage({
      databaseName: 'rikka-tui-chat',
      storeName: 'records',
    });
  } catch (error) {
    // 无 IndexedDB 的浏览器退回平台存档；配额失败会照常上报
    console.warn('[termgrid] IndexedDB 不可用，AI 会话退回浏览器存档', error);
    return createPlatformChatStorage();
  }
};
