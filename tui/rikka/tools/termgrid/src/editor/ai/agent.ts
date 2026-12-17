import { Agent } from '@rikka-agentjs/agent';
import {
  ChatSession,
  ChatWorkspaceStore,
  settingsToLLM,
  type ChatSettings,
  type ChatSettingsInput,
  type ChatSettingsView,
  type ChatStorage,
  type ChatWorkspaceCreateInput,
} from '@rikka-agentjs/chat-core';
import { createWorkerCodeRuntime, type CodeRuntime } from '@rikka-agentjs/code-runtime';
import CodeWorker from '@rikka-agentjs/code-runtime/worker?worker';
import type { StoreApi } from 'zustand';

import { httpFetch } from '../../platform';
import type { DesignHost } from '../api';
import { createDesignContext } from '../api/core';
import { createTermgridCodeApis } from '../api/code-api';
import { createStoreDesignHost } from '../api/store-host';
import { bindProgramTransaction } from '../api/transaction';
import type { EditorStore } from '../store/types';
import { FILE_LIMITS, clearSessionFiles, createLocalFileStorage, sessionFileKey } from './files';
import { writePreviewImage } from './images';
import { projectContext, TERMGRID_SYSTEM_PROMPT } from './prompt';
import { FALLBACK_SETTINGS, loadStoredSettings, saveStoredSettings } from './settings';

export interface TermgridAi {
  workspace: ChatWorkspaceStore;
  host: DesignHost;
  flush(): Promise<void>;
  dispose(): void;
}

/** 所有 LLM 配置都带上宿主的 fetch：桌面端走 Rust，浏览器用原生 */
const llmConfig = (settings: ChatSettings, apiKey?: string) => ({
  ...settingsToLLM(settings, apiKey),
  customFetch: httpFetch,
});

class TermgridChatSession extends ChatSession {
  override applySettings(input: ChatSettingsInput = {}): boolean {
    if (!super.applySettings(input)) return false;
    const apiKey = input.apiKey === null ? '' : input.apiKey?.trim() || undefined;
    saveStoredSettings(this.snapshot.settings, apiKey);
    return true;
  }
}

/** 关闭会话时删聊天记录与虚拟文件；dispose 与恢复回滚不动文件 */
class TermgridWorkspaceStore extends ChatWorkspaceStore {
  override close(id: string): boolean {
    const closed = super.close(id);
    if (closed) clearSessionFiles(sessionFileKey(id));
    return closed;
  }
}

/** 组装 termgrid 的 AI 会话组：每会话独立 Agent，共享宿主、运行时与全局设置 */
export const createTermgridAi = (
  store: StoreApi<EditorStore>,
  storage: ChatStorage | null,
): TermgridAi => {
  const stored = loadStoredSettings();
  const { apiKey: storedApiKey = '', ...storedSettings } = stored ?? {
    ...FALLBACK_SETTINGS,
    apiKey: '',
  };
  let currentApiKey = storedApiKey;

  const settingsView: ChatSettingsView = {
    ...storedSettings,
    hasApiKey: Boolean(currentApiKey),
  };

  const host = createStoreDesignHost(store);
  const runtime: CodeRuntime = createWorkerCodeRuntime({
    workerFactory: () => new CodeWorker(),
  });
  let disposed = false;

  const createSession = (input: ChatWorkspaceCreateInput): ChatSession => {
    let agent: Agent | null = null;

    // 只覆盖本会话的图片写入，其余宿主方法仍读写同一个编辑器
    const sessionHost: DesignHost = {
      ...host,
      writeImage: async (image) => {
        const fileStore = agent?.fileStore;
        if (!fileStore) throw new Error('虚拟文件未启用，无法保存预览图');
        return writePreviewImage(fileStore, image);
      },
    };

    const fileStorage = createLocalFileStorage(sessionFileKey(input.id));
    const settings = input.settings ?? storedSettings;

    const created = new Agent({
      llm: llmConfig(settings, currentApiKey || undefined),
      stream: true,
      presentation: 'code',
      codeRuntime: runtime,
      // 成功调用自带 `函数名: ok`，AI 不必为确认结果额外读状态
      codeCallOutput: true,
      // 虚拟文件按会话 id 隔离；localStorage 不可用时退回纯内存
      files: { storage: fileStorage, ...FILE_LIMITS },
      codeApis: createTermgridCodeApis(createDesignContext(sessionHost)),
      systemPrompt: TERMGRID_SYSTEM_PROMPT,
      contexts: [{ label: 'project', provide: () => projectContext(host.state()) }],
      maxStepsPerTurn: 24,
    });
    agent = created;

    if (input.messages?.length || input.usage) {
      created.replaceMessages([...(input.messages ?? [])], input.usage ? { usage: input.usage } : {});
    }

    // 事务桥的 program 状态按 Agent 隔离；编辑器事务仍是同一个 host
    const offTransaction = bindProgramTransaction(host, {
      onToolCall: (listener) => created.on('toolcall', listener),
      onToolResult: (listener) => created.on('toolresult', listener),
      onTurnEnd: (listener) => created.on('turnend', listener),
    });
    created.on('dispose', () => {
      offTransaction();
    });

    return new TermgridChatSession({
      agent: created,
      // 换接口地址或密钥时 ChatSession 会重建 LLM，必须再带上同一套 transport
      buildLLM: llmConfig,
      getApiKey: () => currentApiKey || undefined,
    });
  };

  const workspace = new TermgridWorkspaceStore({
    settings: settingsView,
    createSession,
    onApiKeyChange: (apiKey) => {
      currentApiKey = apiKey;
    },
    ...(storage ? { storage } : {}),
    autosave: { debounceMs: 500 },
    onStorageError: (error) => {
      console.warn('[termgrid] AI 会话存档失败', error);
      store.getState().setStatus('AI 会话保存失败');
    },
  });

  return {
    workspace,
    host,
    flush: () => workspace.flush(),
    dispose: () => {
      if (disposed) return;
      disposed = true;
      workspace.dispose();
      void runtime.dispose();
    },
  };
};
