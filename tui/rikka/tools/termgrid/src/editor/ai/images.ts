import type { VirtualFileStore } from '@rikka-agentjs/agent';

import { DesignError, type PreviewImageInput, type WrittenImage } from '../api/core';

const PREVIEW_NAME = /^preview-(\d+)\.png$/;

/** 预览图按 preview-N.png 递增命名，写进会话的虚拟文件库 */
export const writePreviewImage = async (
  store: VirtualFileStore,
  input: PreviewImageInput,
): Promise<WrittenImage> => {
  const next = (await store.list()).reduce((max, file) => {
    const match = PREVIEW_NAME.exec(file.name);
    return match ? Math.max(max, Number(match[1]) + 1) : max;
  }, 1);
  const name = `preview-${next}.png`;
  try {
    const written = await store.writeBinary(name, input.base64, {
      mime: input.mime,
      width: input.width,
      height: input.height,
    });
    return { name: written.name, bytes: written.bytes };
  } catch (error) {
    const reason = error instanceof Error ? error.message : String(error);
    throw new DesignError('limit-exceeded', `图片写入失败：${reason}；可以降低 scale 或删除旧图`);
  }
};
