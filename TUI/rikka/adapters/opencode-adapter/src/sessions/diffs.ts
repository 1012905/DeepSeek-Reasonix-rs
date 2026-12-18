import type { ContentBlock, DiffStatus } from "../protocol/index.js";
import { emitBlock } from "./blocks.js";
import type { SessionState } from "./state.js";
import type { SessionStore } from "./store.js";

const MAX_PATCH_BYTES = 256 * 1024;

/**
 * 工具结果里的文件变更：opencode 的 `metadata.files` 已经是 FileDiff 列表
 *
 * 权威 diff 来自结果而不是参数，参数只是意图。没有 `files` 的工具（例如 write）
 * 这里不发块，正文只保留工具结果
 */
export function emitToolDiffs(
  store: SessionStore,
  state: SessionState,
  turn: string,
  callId: string,
  metadata: unknown,
  send = true,
  at?: number,
  /** 子代理内部的活动：diff 同样挂在父卡的子树里 */
  delegate?: string,
): void {
  for (const diff of fileDiffs(metadata)) {
    const block: ContentBlock = {
      kind: "diff",
      path: diff.file,
      patch: capPatch(diff.patch),
      status: diff.status,
      ...(callId.length === 0 ? {} : { call_id: callId }),
      ...(diff.additions === undefined ? {} : { additions: diff.additions }),
      ...(diff.deletions === undefined ? {} : { deletions: diff.deletions }),
    };
    emitBlock(store, state, turn, block, send, at, delegate);
  }
}

interface FileDiff {
  file: string;
  patch: string;
  status: DiffStatus;
  additions?: number;
  deletions?: number;
}

function fileDiffs(metadata: unknown): FileDiff[] {
  if (metadata === null || typeof metadata !== "object") return [];
  const files = (metadata as { files?: unknown }).files;
  if (!Array.isArray(files)) return [];
  const out: FileDiff[] = [];
  for (const item of files) {
    if (item === null || typeof item !== "object") continue;
    const file = (item as { file?: unknown }).file;
    const patch = (item as { patch?: unknown }).patch;
    if (typeof file !== "string" || file.length === 0) continue;
    if (typeof patch !== "string" || patch.length === 0) continue;
    out.push({
      file,
      patch,
      status: statusOf((item as { status?: unknown }).status),
      additions: countOf((item as { additions?: unknown }).additions),
      deletions: countOf((item as { deletions?: unknown }).deletions),
    });
  }
  return out;
}

function statusOf(value: unknown): DiffStatus {
  return value === "added" || value === "deleted" ? value : "modified";
}

function countOf(value: unknown): number | undefined {
  return typeof value === "number" && Number.isInteger(value) && value >= 0
    ? value
    : undefined;
}

/** 单文件 patch 上限：按行截断，统计继续保留；前端还有一层同样的预算 */
function capPatch(patch: string): string {
  const bytes = Buffer.from(patch, "utf8");
  if (bytes.length <= MAX_PATCH_BYTES) return patch;
  const head = bytes.subarray(0, MAX_PATCH_BYTES);
  const newline = head.lastIndexOf(0x0a);
  return head.subarray(0, newline >= 0 ? newline + 1 : head.length).toString("utf8");
}
