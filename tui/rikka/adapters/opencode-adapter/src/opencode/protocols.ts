import type { ProtocolChoice } from "../protocol/index.js";

export const PROTOCOLS: ProtocolChoice[] = [
  { id: "openai-compatible", label: "OpenAI Compatible" },
  { id: "openai", label: "OpenAI Responses" },
  { id: "anthropic", label: "Anthropic Messages" },
  { id: "google", label: "Google Gemini" },
];

const PROTOCOL_PACKAGES: Record<string, string> = {
  "openai-compatible": "@opencode/ai/providers/openai-compatible",
  openai: "@opencode/ai/providers/openai",
  anthropic: "@opencode/ai/providers/anthropic",
  google: "@opencode/ai/providers/google",
};

/** 旧 npm scope 与 aisdk 前缀都归一，避免把历史写法当成未知协议 */
export function normalizePackage(value: string): string {
  const scoped = value.replace(/^@opencode-ai\/ai\//, "@opencode/ai/");
  return scoped.startsWith("aisdk:") ? scoped.slice("aisdk:".length) : scoped;
}

export function packageForProtocol(protocol: string | undefined): string | undefined {
  if (protocol === undefined || protocol.length === 0) return undefined;
  return PROTOCOL_PACKAGES[protocol] ?? protocol;
}

export function protocolOfPackage(value: string | undefined): string | undefined {
  if (value === undefined || value.length === 0) return undefined;
  const normalized = normalizePackage(value);
  for (const [id, packageName] of Object.entries(PROTOCOL_PACKAGES)) {
    if (normalized === packageName) return id;
  }
  return normalized;
}
