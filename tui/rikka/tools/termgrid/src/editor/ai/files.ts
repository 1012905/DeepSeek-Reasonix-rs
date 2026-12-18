import { isTextMime, type StoredVirtualFile, type VirtualFileStorage } from '@rikka-agentjs/agent';
import { storage } from '../../platform';

// 与 AI 设置同前缀；虚拟文件按会话 id 隔离，不随项目切换
export const AI_FILES_SESSION_PREFIX = 'rikka-tui:ai:files:session:';

export const sessionFileKey = (id: string): string => `${AI_FILES_SESSION_PREFIX}${id}`;

// 文本与图片分开计量：localStorage 只有 5 MB，图片才是大头
export const TEXT_FILE_BYTES = 32 * 1024;
export const IMAGE_FILE_BYTES = 2 * 1024 * 1024;
export const MAX_FILE_COUNT = 40;
export const FILE_TOTAL_BYTES = 4 * 1024 * 1024;

/** 传给 Agent 的虚拟文件限额，与下面的存档清洗保持一致 */
export const FILE_LIMITS = {
  maxFileBytes: TEXT_FILE_BYTES,
  maxBinaryBytes: IMAGE_FILE_BYTES,
  maxFiles: MAX_FILE_COUNT,
  maxTotalBytes: FILE_TOTAL_BYTES,
} as const;

const NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,63}$/;
const encoder = new TextEncoder();

const isPlainObject = (value: unknown): value is Record<string, unknown> =>
  Object.prototype.toString.call(value) === '[object Object]';

const isStoredFile = (value: unknown): value is StoredVirtualFile => {
  if (!isPlainObject(value)) return false;
  if (typeof value.content !== 'string') return false;
  if (typeof value.mime !== 'string' || value.mime === '') return false;
  if (value.width !== undefined && typeof value.width !== 'number') return false;
  if (value.height !== undefined && typeof value.height !== 'number') return false;
  return true;
};

const base64Bytes = (base64: string): number => {
  const padding = base64.endsWith('==') ? 2 : base64.endsWith('=') ? 1 : 0;
  return Math.floor((base64.length * 3) / 4) - padding;
};

/** 丢弃非法名、坏条目与超限文件，保证坏数据不会让 file_* 工具持续报错 */
const sanitizeFileMap = (map: Record<string, unknown>): Record<string, StoredVirtualFile> => {
  const files: Record<string, StoredVirtualFile> = {};
  let count = 0;
  let total = 0;
  for (const [name, value] of Object.entries(map)) {
    if (count >= MAX_FILE_COUNT || total >= FILE_TOTAL_BYTES) break;
    if (!NAME_PATTERN.test(name)) continue;
    if (!isStoredFile(value)) continue;
    const text = isTextMime(value.mime);
    const bytes = text ? encoder.encode(value.content).length : base64Bytes(value.content);
    if (bytes > (text ? TEXT_FILE_BYTES : IMAGE_FILE_BYTES)) continue;
    if (total + bytes > FILE_TOTAL_BYTES) break;
    files[name] = value;
    count += 1;
    total += bytes;
  }
  return files;
};

/** 删除某个会话的文件；关闭会话时调用 */
export const clearSessionFiles = (key: string): void => {
  storage.remove(key);
};

/** 存档版虚拟文件；读坏了当空表，本地内容不可信，不能因为一行坏数据卡死全部文件工具 */
export const createLocalFileStorage = (key: string): VirtualFileStorage => ({
  load: () => {
    const raw = storage.read(key);
    if (!raw) return {};
    try {
      const parsed: unknown = JSON.parse(raw);
      return isPlainObject(parsed) ? sanitizeFileMap(parsed) : {};
    } catch {
      return {};
    }
  },

  // 空表直接删文件；写入失败由平台的落盘通知走自动保存报错
  save: (files) => {
    if (Object.keys(files).length === 0) {
      storage.remove(key);
      return;
    }
    storage.write(key, JSON.stringify(files));
  },
});
