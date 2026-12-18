import { afterEach, describe, expect, it, vi } from 'vitest';

import { TEXT_FILE_BYTES, createLocalFileStorage, sessionFileKey } from '../src/editor/ai/files';

const KEY = sessionFileKey('session-a');
const text = (content: string) => ({ content, mime: 'text/plain' });

const install = (map = new Map<string, string>()) => {
  vi.stubGlobal('localStorage', {
    getItem: (key: string) => map.get(key) ?? null,
    setItem: (key: string, value: string) => { map.set(key, String(value)); },
    removeItem: (key: string) => { map.delete(key); },
  });
  return map;
};

afterEach(() => {
  vi.unstubAllGlobals();
});

describe('虚拟文件存档适配', () => {
  it('写入后原样读回', () => {
    const map = install();
    const storage = createLocalFileStorage(KEY);
    const files = {
      'a.js': text('x'),
      'shot.png': { content: 'AAAA', mime: 'image/png', width: 4, height: 2 },
    };

    storage.save(files);

    expect(storage.load()).toEqual(files);
    expect(JSON.parse(map.get(KEY)!)).toEqual(files);
  });

  it('空快照删掉键，不留空对象', () => {
    const map = install();
    map.set(KEY, JSON.stringify({ 'a.js': text('x') }));
    createLocalFileStorage(KEY).save({});
    expect(map.has(KEY)).toBe(false);
  });

  it('坏 JSON 与坏条目都当空表或丢弃', () => {
    const map = install();
    const storage = createLocalFileStorage(KEY);

    map.set(KEY, '{"a.js":');
    expect(storage.load()).toEqual({});
    map.set(KEY, '{"a.js":1}');
    expect(storage.load()).toEqual({});
    map.set(KEY, '["a.js"]');
    expect(storage.load()).toEqual({});

    map.set(KEY, JSON.stringify({
      'a.js': { content: 'x' },
      'b.js': text('ok'),
      'c.js': { content: 'x', mime: '' },
    }));
    expect(storage.load()).toEqual({ 'b.js': text('ok') });
  });

  it('超限文件在加载时丢掉', () => {
    const map = install();
    map.set(KEY, JSON.stringify({ 'big.txt': text('x'.repeat(TEXT_FILE_BYTES + 1)) }));
    expect(createLocalFileStorage(KEY).load()).toEqual({});
  });

  it('不同会话使用不同 key', () => {
    const map = install();
    const other = sessionFileKey('session-b');
    createLocalFileStorage(other).save({ 'a.js': text('x') });
    expect(JSON.parse(map.get(other)!)).toEqual({ 'a.js': text('x') });
    expect(createLocalFileStorage(KEY).load()).toEqual({});
  });

  // 写失败由平台的落盘通知统一报给状态栏，文件层不该把异常抛进 AI 工具调用
  it('写失败不抛错', () => {
    install();
    const storage = createLocalFileStorage(KEY);
    vi.stubGlobal('localStorage', {
      getItem: () => null,
      setItem: () => { throw new Error('quota'); },
      removeItem: () => {},
    });
    expect(() => storage.save({ 'a.js': text('x') })).not.toThrow();
  });
});
