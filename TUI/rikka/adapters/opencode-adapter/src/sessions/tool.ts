import path from "node:path";

import type { BlobStore } from "../blobs.js";
import type { ContentBlock } from "../protocol/index.js";
import { emitBlock } from "./blocks.js";
import type { SessionState } from "./state.js";
import type { SessionStore } from "./store.js";

export interface ToolOutcome {
  callId: string;
  /** 工具名与原始入参；write/read 成功时用它补文件正文 */
  name?: string;
  input?: unknown;
  /** opencode 的 `ToolContent[]`：文本与文件混排 */
  content: any[];
  /** 失败消息；成功时为 `undefined` */
  error?: string;
}

/** 中途接上或事件缺失时拿不到工具名，用官方客户端同样的占位，别让标题空着 */
export const TOOL_NAME_FALLBACK = "tool";

/** 流式工具的参数是不完整的原始串，不能当 JSON 解析 */
export function toolArguments(
  name: string,
  input: unknown,
  cwd?: string,
  streaming = false,
): string {
  if (streaming) return String(input ?? "");
  return JSON.stringify(displayInput(name, input, cwd));
}

/** shell 的标题把工作目录放在命令前，按会话 cwd 取相对 */
function displayInput(name: string, input: unknown, cwd?: string): unknown {
  if (input === null || typeof input !== "object") return input ?? {};
  if (name !== "shell" && name !== "bash") return input;
  const record = input as Record<string, unknown>;
  if (typeof record.command !== "string" || record.command.trim().length === 0) return input;
  const workdir =
    typeof record.workdir === "string" ? displayWorkdir(record.workdir, cwd) : undefined;
  return {
    ...record,
    command: workdir === undefined ? record.command : `cd ${workdir} && ${record.command}`,
  };
}

function displayWorkdir(workdir: string, cwd?: string): string | undefined {
  const target = workdir.trim();
  if (target.length === 0 || target === ".") return undefined;
  const windows = isWindowsPath(target) || (cwd !== undefined && isWindowsPath(cwd));
  const parser = windows ? path.win32 : path.posix;
  if (!parser.isAbsolute(target)) return slash(target);
  if (cwd === undefined || cwd.length === 0) return slash(target);
  const relative = parser.relative(cwd, target);
  if (relative.length === 0) return undefined;
  if (parser.isAbsolute(relative) || relative.startsWith("..")) return slash(target);
  return slash(relative);
}

function isWindowsPath(value: string): boolean {
  return /^[A-Za-z]:[\\/]/.test(value) || value.startsWith("\\\\");
}

function slash(value: string): string {
  return value.replace(/\\/g, "/");
}

/** 工具名 → 参数里的展示字段；按顺序取第一个实际存在的键 */
const KEY_FIELDS: Record<string, readonly string[]> = {
  bash: ["command"],
  shell: ["command"],
  execute: ["code"],
  read: ["path", "filePath"],
  write: ["path", "filePath"],
  edit: ["filePath", "path"],
  list: ["path"],
  glob: ["pattern"],
  grep: ["pattern"],
  webfetch: ["url"],
  websearch: ["query"],
  experimental_image_generate: ["path", "prompt"],
  subagent: ["description"],
  skill: ["name"],
  patch: ["filePath", "path"],
  lsp_diagnostics: ["filePath", "path"],
};

/** 入参已是对象才能判断字段是否存在；流式原始串返回 undefined */
export function keyFieldOf(name: string, input: unknown): string | undefined {
  if (input === null || typeof input !== "object") return undefined;
  const record = input as Record<string, unknown>;
  return KEY_FIELDS[name]?.find((key) => key in record);
}

/**
 * 一次工具调用的结果块：先文本结果，再按内容顺序补图片与文件引用。
 *
 * 实时流与历史回放共用这里。回放要重建的正是「实时里看得到的东西」，
 * 所以两者的块序列必须由同一段代码产出，不能各写一份。
 */
export async function emitToolResult(
  store: SessionStore,
  state: SessionState,
  turn: string,
  blobs: BlobStore,
  outcome: ToolOutcome,
  send = true,
  at?: number,
  /** 子代理内部的活动：整组块都包这层归属 */
  delegate?: string,
): Promise<void> {
  const read = readFileContent(outcome);
  const text = read === undefined ? textOf(outcome.content) : "";
  emitBlock(
    store,
    state,
    turn,
    {
      kind: "tool_result",
      call_id: outcome.callId,
      output: text.length > 0 ? text : (outcome.error ?? ""),
      is_error: outcome.error !== undefined,
    },
    send,
    at,
    delegate,
  );
  if (outcome.name !== "write") {
    await emitFiles(store, state, turn, blobs, outcome.callId, outcome.content, send, at, delegate);
  }
  emitFileContent(store, state, turn, outcome, send, at, delegate);
  if (read !== undefined) {
    const block: ContentBlock = {
      kind: "file_content",
      path: read.path,
      text: read.text,
      ...(read.startLine === 1 ? {} : { start_line: read.startLine }),
      ...(read.truncated ? { truncated: true } : {}),
      ...(outcome.callId.length === 0 ? {} : { call_id: outcome.callId }),
    };
    emitBlock(store, state, turn, block, send, at, delegate);
  }
}

/**
 * write 的结果没有 `metadata.files`，也不带文件内容；完整正文只在调用入参里。
 * 成功时发一块带 `call_id` 的 file_content，交给前端挂进工具卡。它不是 diff：
 * write 没有旧内容，拼不出真实 patch。
 */
function emitFileContent(
  store: SessionStore,
  state: SessionState,
  turn: string,
  outcome: ToolOutcome,
  send: boolean,
  at?: number,
  delegate?: string,
): void {
  if (outcome.name !== "write" || outcome.error !== undefined) return;
  if (outcome.input === null || typeof outcome.input !== "object") return;
  const input = outcome.input as { path?: unknown; content?: unknown };
  if (typeof input.path !== "string" || input.path.length === 0) return;
  if (typeof input.content !== "string") return;
  const block: ContentBlock = {
    kind: "file_content",
    path: input.path,
    text: input.content,
    ...(outcome.callId.length === 0 ? {} : { call_id: outcome.callId }),
  };
  emitBlock(store, state, turn, block, send, at, delegate);
}

interface ReadFileContent {
  path: string;
  text: string;
  startLine: number;
  truncated: boolean;
}

/**
 * read 的文本结果形如：
 * `Read file path, lines 12-13` + `12: ...` + `[Output truncated...]`。
 * 去掉标题和行号前缀后还原正文；图片/PDF/目录的文本不是这个形状，返回 undefined。
 */
function readFileContent(outcome: ToolOutcome): ReadFileContent | undefined {
  if (outcome.name !== "read" || outcome.error !== undefined) return undefined;
  if (outcome.input === null || typeof outcome.input !== "object") return undefined;
  const input = outcome.input as { path?: unknown };
  if (typeof input.path !== "string" || input.path.length === 0) return undefined;
  const lines = textOf(outcome.content).split("\n");
  if (!lines[0]?.startsWith("Read file ")) return undefined;
  const body: string[] = [];
  let startLine: number | undefined;
  let truncated = false;
  for (const line of lines.slice(1)) {
    if (line.startsWith("[Output truncated")) {
      truncated = true;
      continue;
    }
    const match = /^(\d+): (.*)$/.exec(line);
    if (!match) return undefined;
    if (startLine === undefined) startLine = Number(match[1]);
    body.push(match[2] ?? "");
  }
  return {
    path: input.path,
    text: body.join("\n"),
    startLine: startLine ?? 1,
    truncated,
  };
}

async function emitFiles(
  store: SessionStore,
  state: SessionState,
  turn: string,
  blobs: BlobStore,
  callId: string,
  content: any[],
  send: boolean,
  at?: number,
  delegate?: string,
): Promise<void> {
  for (const item of content) {
    if (item?.type !== "file") continue;
    const uri = typeof item.uri === "string" ? item.uri : undefined;
    if (uri === undefined) continue;
    const mime = typeof item.mime === "string" ? item.mime : "";
    if (mime.startsWith("image/")) {
      const ref = await blobs.declare(
        state.id,
        uri,
        mime,
        typeof item.name === "string" ? item.name : undefined,
      );
      if (ref) {
        emitBlock(
          store,
          state,
          turn,
          { kind: "image", blob: ref, call_id: callId },
          send,
          at,
          delegate,
        );
        continue;
      }
      // 声明不了（来源不可读、超预算）时不发取不到的图片引用，退回下面的文件引用
    }
    const path = localPath(uri);
    if (path !== undefined) {
      emitBlock(store, state, turn, { kind: "file_ref", path }, send, at, delegate);
    }
  }
}

function textOf(content: any[]): string {
  return content
    .filter((item) => item?.type === "text")
    .map((item) => String(item.text ?? ""))
    .join("\n");
}

/** 非本地 URI 不映射为 FileRef */
function localPath(uri: string): string | undefined {
  if (!uri.startsWith("file:")) return undefined;
  try {
    return decodeURIComponent(new URL(uri).pathname).replace(/^\/+/, "");
  } catch {
    return undefined;
  }
}
