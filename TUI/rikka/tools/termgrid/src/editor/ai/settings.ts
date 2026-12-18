import { DEFAULT_CONTEXT_WINDOW, type ChatSettings } from '@rikka-agentjs/chat-core';
import { storage } from '../../platform';

// 对外品牌使用 rikka-tui；密钥只存在本机存档
const STORAGE_KEY = 'rikka-tui:ai:settings';

/** 首次使用时的占位配置，用户在设置面板里确认或替换 */
export const FALLBACK_SETTINGS: ChatSettings = {
  baseURL: 'https://api.openai.com/v1',
  model: 'gpt-5-mini',
  reasoning: '',
  contextWindow: DEFAULT_CONTEXT_WINDOW,
  tools: true,
  streaming: true,
  vision: false,
  reasoningSupported: true,
  namedToolChoice: true,
  replayReasoning: false,
};

export interface StoredSettings extends ChatSettings {
  apiKey: string;
}

function isHttpUrl(value: unknown): value is string {
  if (typeof value !== 'string') return false;
  try {
    const url = new URL(value);
    return url.protocol === 'http:' || url.protocol === 'https:';
  } catch {
    return false;
  }
}

function positiveInteger(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isInteger(value) && value > 0 ? value : undefined;
}

function finiteNumber(value: unknown): number | undefined {
  return typeof value === 'number' && Number.isFinite(value) ? value : undefined;
}

function bool(value: unknown, fallback: boolean): boolean {
  return typeof value === 'boolean' ? value : fallback;
}

export function loadStoredSettings(): StoredSettings | null {
  const raw = storage.read(STORAGE_KEY);
  if (!raw) return null;

  let data: Record<string, unknown>;
  try {
    data = JSON.parse(raw) as Record<string, unknown>;
  } catch {
    return null;
  }
  if (!isHttpUrl(data.baseURL) || typeof data.model !== 'string' || data.model.trim() === '') {
    return null;
  }

  const maxTokens = positiveInteger(data.maxTokens);
  const temperature = finiteNumber(data.temperature);
  return {
    baseURL: data.baseURL.trim(),
    model: data.model.trim(),
    apiKey: typeof data.apiKey === 'string' ? data.apiKey : '',
    reasoning: typeof data.reasoning === 'string' ? data.reasoning : '',
    contextWindow: positiveInteger(data.contextWindow) ?? DEFAULT_CONTEXT_WINDOW,
    ...(maxTokens !== undefined ? { maxTokens } : {}),
    ...(temperature !== undefined ? { temperature } : {}),
    tools: bool(data.tools, true),
    streaming: bool(data.streaming, true),
    vision: bool(data.vision, false),
    reasoningSupported: bool(data.reasoningSupported, true),
    namedToolChoice: bool(data.namedToolChoice, true),
    replayReasoning: bool(data.replayReasoning, false),
  };
}

export function saveStoredSettings(settings: ChatSettings, apiKey?: string): void {
  if (!isHttpUrl(settings.baseURL) || settings.model.trim() === '') return;

  const next: StoredSettings = {
    baseURL: settings.baseURL.trim(),
    model: settings.model.trim(),
    apiKey: apiKey ?? loadStoredSettings()?.apiKey ?? '',
    reasoning: settings.reasoning,
    contextWindow: settings.contextWindow,
    ...(settings.maxTokens !== undefined ? { maxTokens: settings.maxTokens } : {}),
    ...(settings.temperature !== undefined ? { temperature: settings.temperature } : {}),
    tools: settings.tools,
    streaming: settings.streaming,
    vision: settings.vision,
    reasoningSupported: settings.reasoningSupported,
    namedToolChoice: settings.namedToolChoice,
    replayReasoning: settings.replayReasoning,
  };
  const json = JSON.stringify(next);
  if (storage.read(STORAGE_KEY) === json) return;
  storage.write(STORAGE_KEY, json);
}
