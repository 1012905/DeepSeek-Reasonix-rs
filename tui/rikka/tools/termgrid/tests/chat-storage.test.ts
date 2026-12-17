import { describe, expect, it } from 'vitest';
import type { ChatSessionRecord, ChatWorkspaceIndex } from '@rikka-agentjs/chat-core';

import {
  CHAT_INDEX_KEY,
  CHAT_SESSION_KEY_PREFIX,
  createPlatformChatStorage,
} from '../src/editor/ai/chat-storage';
import type { Storage } from '../src/platform/types';

const index = (sessionIds: string[]): ChatWorkspaceIndex => ({
  version: 1,
  activeId: sessionIds[0] ?? null,
  settings: null,
  sessionIds,
});

const record = (id: string, updatedAt = 1): ChatSessionRecord => ({
  version: 1,
  id,
  title: id,
  renamed: false,
  createdAt: 1,
  updatedAt,
  unread: false,
  messages: [],
  usage: {} as ChatSessionRecord['usage'],
});

const memory = (): { source: Pick<Storage, 'read' | 'write' | 'remove' | 'keys'>; map: Map<string, string> } => {
  const map = new Map<string, string>();
  return {
    map,
    source: {
      read: (key) => map.get(key) ?? null,
      write: (key, value) => {
        map.set(key, value);
        return true;
      },
      remove: (key) => map.delete(key),
      keys: (prefix) => [...map.keys()].filter((key) => key.startsWith(prefix)),
    },
  };
};

describe('平台聊天存档适配', () => {
  it('索引与会话往返', async () => {
    const { source, map } = memory();
    const storage = createPlatformChatStorage(source);

    await storage.writeIndex(index(['ws_a']));
    await storage.writeSession(record('ws_a'));

    expect(await storage.readIndex()).toEqual(index(['ws_a']));
    expect(await storage.readSession('ws_a')).toMatchObject({ id: 'ws_a', title: 'ws_a' });
    expect(JSON.parse(map.get(`${CHAT_SESSION_KEY_PREFIX}ws_a`)!)).toMatchObject({ id: 'ws_a' });
  });

  it('索引缺失时按会话文件重建，恢复顺序按更新时间', async () => {
    const { source, map } = memory();
    map.set(`${CHAT_SESSION_KEY_PREFIX}ws_a`, JSON.stringify(record('ws_a', 1)));
    map.set(`${CHAT_SESSION_KEY_PREFIX}ws_b`, JSON.stringify(record('ws_b', 2)));
    const storage = createPlatformChatStorage(source);

    expect(await storage.readIndex()).toEqual({
      version: 1,
      activeId: null,
      settings: null,
      sessionIds: ['ws_a', 'ws_b'],
    });
  });

  it('索引漏项时补齐会话', async () => {
    const { source, map } = memory();
    map.set(CHAT_INDEX_KEY, JSON.stringify(index(['ws_a'])));
    map.set(`${CHAT_SESSION_KEY_PREFIX}ws_b`, JSON.stringify(record('ws_b', 2)));
    const storage = createPlatformChatStorage(source);

    expect(await storage.readIndex()).toEqual(index(['ws_a', 'ws_b']));
  });

  it('非法 id 不读不写，坏索引按会话文件重建，坏会话报 format', async () => {
    const { source, map } = memory();
    const storage = createPlatformChatStorage(source);

    expect(await storage.readSession('../x')).toBeNull();
    await expect(storage.writeSession(record('../x'))).rejects.toMatchObject({ code: 'format' });

    map.set(CHAT_INDEX_KEY, '{"version":');
    expect(await storage.readIndex()).toBeNull();

    map.set(`${CHAT_SESSION_KEY_PREFIX}ws_a`, JSON.stringify(record('ws_a')));
    expect(await storage.readIndex()).toEqual({
      version: 1,
      activeId: null,
      settings: null,
      sessionIds: ['ws_a'],
    });

    map.set(`${CHAT_SESSION_KEY_PREFIX}ws_a`, '{"version":');
    await expect(storage.readSession('ws_a')).rejects.toMatchObject({ code: 'format' });
  });

  it('写失败报 unavailable，删除走 remove', async () => {
    const { source, map } = memory();
    const failing = createPlatformChatStorage({
      ...source,
      write: () => false,
    });

    await expect(failing.writeIndex(index(['ws_a']))).rejects.toMatchObject({ code: 'unavailable' });
    await expect(failing.writeSession(record('ws_a'))).rejects.toMatchObject({ code: 'unavailable' });

    const storage = createPlatformChatStorage(source);
    await storage.writeSession(record('ws_a'));
    await storage.deleteSession('ws_a');
    expect(map.has(`${CHAT_SESSION_KEY_PREFIX}ws_a`)).toBe(false);
  });
});
