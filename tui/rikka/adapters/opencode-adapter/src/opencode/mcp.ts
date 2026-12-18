/**
 * MCP 注入：清单 → opencode 运行时集合。
 *
 * 运行时集合只在 opencode 进程内存里，重启即失效；持久性由前端清单负责。
 * 差异基线是这里自己的记账（`injected`），不是 `mcp.list`——后者只有
 * name/status/title，分不出来源，按它做差异会把用户自己配的服务器删掉。
 * 投影同理：只回记账里的 id，用户自配的服务器不归前端管。
 */
import type { OpenCodeClient } from "@opencode/client";
import type { McpServerSpec, McpState, McpStatus } from "../protocol/index.js";

/** opencode 的两种配置形状，客户端按 `type` 判别 */
export type McpConfig =
  | {
      type: "local";
      command: string[];
      environment?: Record<string, string>;
      disabled?: boolean;
    }
  | {
      type: "remote";
      url: string;
      headers?: Record<string, string>;
      disabled?: boolean;
    };

/** 按 key 排序，让同一份内容比得出"没变" */
function sorted(map: Record<string, string> | undefined): Record<string, string> | undefined {
  if (map === undefined || Object.keys(map).length === 0) return undefined;
  return Object.fromEntries(Object.entries(map).sort(([left], [right]) => left.localeCompare(right)));
}

/** 清单条目 → opencode 配置；与传输方式对不上的字段忽略 */
export function toConfig(spec: McpServerSpec): McpConfig {
  const disabled = spec.enabled === false;
  if (spec.transport === "stdio") {
    const environment = sorted(spec.env);
    return {
      type: "local",
      command: [spec.command ?? "", ...(spec.args ?? [])],
      ...(environment === undefined ? {} : { environment }),
      ...(disabled ? { disabled } : {}),
    };
  }
  const headers = sorted(spec.headers);
  return {
    type: "remote",
    url: spec.url ?? "",
    ...(headers === undefined ? {} : { headers }),
    ...(disabled ? { disabled } : {}),
  };
}

/** 同一份配置的指纹；用来判断"这条真的变了" */
export function fingerprint(spec: McpServerSpec): string {
  return JSON.stringify(toConfig(spec));
}

export interface McpPlan {
  /** 新增或内容变了的 */
  upserts: McpServerSpec[];
  /** 记账里有、清单里没了的 */
  removes: string[];
}

/** 差异：以记账为基线，幂等 */
export function planApply(
  injected: Map<string, McpServerSpec>,
  desired: readonly McpServerSpec[],
): McpPlan {
  const upserts: McpServerSpec[] = [];
  const seen = new Set<string>();
  for (const spec of desired) {
    seen.add(spec.id);
    const previous = injected.get(spec.id);
    if (previous === undefined || fingerprint(previous) !== fingerprint(spec)) upserts.push(spec);
  }
  const removes = [...injected.keys()].filter((id) => !seen.has(id));
  return { upserts, removes };
}

interface OpenCodeMcpRow {
  name?: string;
  title?: string;
  status?: { status?: string; error?: string };
}

const STATUSES: Record<string, McpStatus> = {
  connected: "connected",
  pending: "pending",
  failed: "failed",
  disabled: "disabled",
  needs_auth: "needs_auth",
};

export function toState(row: OpenCodeMcpRow): McpState {
  const raw = row.status?.status ?? "pending";
  const state: McpState = {
    id: String(row.name ?? ""),
    status: STATUSES[raw] ?? "pending",
  };
  if (row.title !== undefined && row.title !== "") state.title = row.title;
  const error = row.status?.error;
  if (error !== undefined && error !== "") state.error = error;
  return state;
}

const location = (directory: string): { location: { directory: string } } => ({
  location: { directory },
});

/** opencode 的集合按目录生效；没有会话时以进程 cwd 为准（与建会话的默认一致） */
export function injectionDirectory(): string {
  return process.cwd();
}

export interface InjectBookkeeping {
  /** 我注入过哪些服务器，按 id 记配置指纹的来源 */
  injected: Map<string, McpServerSpec>;
  /** 上一次对齐的整份清单，重连后照它补一遍 */
  desired: McpServerSpec[];
}

/** 当前由适配器管理的那一份 id；`mcp.list` 据此过滤用户自配的服务器 */
export function managedIds(book: InjectBookkeeping): Set<string> {
  return new Set(book.injected.keys());
}

/** 读 agent 侧投影；传 `only` 时只保留自己管理的那一份。`tools` opencode 不给，省略不编 */
export async function mcpList(
  client: OpenCodeClient,
  directory: string = injectionDirectory(),
  only?: ReadonlySet<string>,
): Promise<McpState[]> {
  const result = await client.mcp.list(location(directory));
  return (result.data ?? [])
    .map((row: unknown) => toState(row as OpenCodeMcpRow))
    .filter((state) => only === undefined || only.has(state.id));
}

/**
 * 整份对齐：先加/替换，再删掉记账里多出来的。
 *
 * 单条连不上只记在这一条上，不整体报错——一个坏的服务器不该挡住其余。
 */
export async function mcpApply(
  client: OpenCodeClient,
  book: InjectBookkeeping,
  desired: readonly McpServerSpec[],
  directory: string = injectionDirectory(),
): Promise<McpState[]> {
  const plan = planApply(book.injected, desired);
  const failures = new Map<string, string>();
  for (const id of plan.removes) {
    try {
      await client.experimental.mcp.remove({ server: id, ...location(directory) });
      book.injected.delete(id);
    } catch (error) {
      // 记账保留：下一次对齐会重试这一条
      failures.set(id, describe(error));
    }
  }
  for (const spec of plan.upserts) {
    try {
      await client.experimental.mcp.add({
        server: spec.id,
        config: toConfig(spec),
        ...location(directory),
      });
      book.injected.set(spec.id, spec);
    } catch (error) {
      // 记账不写：下一次对齐会重试这一条
      failures.set(spec.id, describe(error));
    }
  }
  book.desired = [...desired];

  const managed = new Set([...managedIds(book), ...failures.keys()]);
  const rows = await mcpList(client, directory, managed);
  for (const [id, error] of failures) {
    const existing = rows.find((row) => row.id === id);
    if (existing !== undefined) {
      existing.status = "failed";
      existing.error = error;
    } else {
      rows.push({ id, status: "failed", error });
    }
  }
  rows.sort((left, right) => left.id.localeCompare(right.id));
  return rows;
}

/**
 * 重连后补一遍：opencode 的集合活在服务进程里，服务重启就空了。
 * 记账一并清掉，让差异重新算。
 */
export async function reapply(client: OpenCodeClient, book: InjectBookkeeping): Promise<void> {
  const desired = book.desired;
  book.injected.clear();
  if (desired.length === 0) return;
  await mcpApply(client, book, desired);
}

function describe(error: unknown): string {
  return error instanceof Error ? error.message : String(error);
}
