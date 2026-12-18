import { ChatStorageError } from '@rikka-agentjs/chat-core';

import { useEditor } from '../store';
import { createTermgridAi, type TermgridAi } from './agent';
import { createChatStorage, createPlatformChatStorage } from './chat-storage';

// 编辑器只有一份 AI 会话组：面板渲染与右键引用共用同一组会话、草稿与视觉队列
let instance: TermgridAi | null = null;
let init: Promise<void> | null = null;

const errorCode = (error: unknown): string | null =>
  error instanceof ChatStorageError ? error.code : null;

/** 启动时先恢复会话存档，再挂载 AI 面板 */
export const initTermgridAi = (): Promise<void> => {
  if (init) return init;
  init = (async () => {
    const primary = createTermgridAi(useEditor, createChatStorage());
    let failure: unknown = null;
    try {
      await primary.workspace.hydrate();
      instance = primary;
      return;
    } catch (error) {
      failure = error;
      // 存档损坏或版本不认识时保底可用，不让启动卡死；原存档原样保留
      console.warn('[termgrid] AI 会话恢复失败', error);
      const code = errorCode(error);
      useEditor.setState({
        aiStorageError:
          code === 'unavailable'
            ? 'AI 会话存档暂不可用，已切换备用存储'
            : code === 'version'
              ? 'AI 会话存档版本不兼容，历史未载入；本次聊天不保存'
              : 'AI 会话存档损坏，历史未载入；本次聊天不保存',
      });
      primary.dispose();
    }

    const unavailable = errorCode(failure) === 'unavailable';
    const fallback = createTermgridAi(useEditor, unavailable ? createPlatformChatStorage() : null);
    try {
      await fallback.workspace.hydrate();
    } catch (error) {
      console.warn('[termgrid] AI 临时会话初始化失败', error);
      useEditor.setState({ aiStorageError: 'AI 会话存档不可用，本次聊天不保存' });
    }
    instance = fallback;
  })();
  return init;
};

export const termgridAi = (): TermgridAi => {
  if (!instance) throw new Error('AI 会话组尚未初始化');
  return instance;
};

export const flushTermgridAi = async (): Promise<void> => {
  if (instance) await instance.flush();
};
