/**
 * 注入面 RPC：MCP 对齐、技能根挂载。
 *
 * 写技能内容（`skill.save` / `skill.remove` / `skill.enabled`）opencode 没有
 * 对应通道——它的技能就是文件，由前端写文件后挂根即可，所以这三条一律
 * 以能力不可用回绝，不声明也不假装能写。
 */
import path from "node:path";
import { stat } from "node:fs/promises";
import {
  errorCode,
  invalidParams,
  response,
  RpcFailure,
  type McpApplyParams,
  type McpServerSpec,
  type SkillMountParams,
} from "../protocol/index.js";
import { injectionDirectory, managedIds, mcpApply, mcpList } from "../opencode/mcp.js";
import { mountRoot } from "../opencode/skills.js";
import type { RequestHandler } from "./index.js";

function unavailable(capability: string): never {
  throw new RpcFailure(
    errorCode.CAPABILITY_UNAVAILABLE,
    `capability \`${capability}\` is not advertised`,
  );
}

/** 清单形状：id 必填且不重名；端点缺字段不算错，那一条会落成 failed */
function checkServers(servers: readonly McpServerSpec[]): void {
  const seen = new Set<string>();
  for (const server of servers) {
    const id = String(server?.id ?? "").trim();
    if (id === "") throw invalidParams("mcp server id is required");
    if (seen.has(id)) throw invalidParams(`mcp server \`${id}\` is declared twice`);
    if (server.transport === "sse") {
      // opencode 只有 local 与 remote 两种配置，sse 无处安放
      throw invalidParams(`mcp server \`${id}\` uses an unsupported transport`);
    }
  }
}

/** 挂载要求真实目录，与协议的「路径必须存在且是目录」一致 */
async function requireDirectory(target: string): Promise<void> {
  const info = await stat(target).catch(() => undefined);
  if (info === undefined || !info.isDirectory()) {
    throw invalidParams(`skills root \`${target}\` is not a directory`);
  }
}

export const injectHandlers: Record<string, RequestHandler> = {
  "mcp.list": async (runtime, request) => {
    const client = await runtime.client();
    runtime.writer.send(
      response(request.id, {
        servers: await mcpList(client, injectionDirectory(), managedIds(runtime.inject)),
      }),
    );
  },
  "mcp.apply": async (runtime, request) => {
    const params = request.params as unknown as McpApplyParams;
    if (!Array.isArray(params?.servers)) throw invalidParams("servers is required");
    checkServers(params.servers);
    const client = await runtime.client();
    const servers = await mcpApply(client, runtime.inject, params.servers);
    runtime.writer.send(response(request.id, { servers }));
  },
  "skill.mount": async (runtime, request) => {
    const params = request.params as unknown as SkillMountParams;
    const target = typeof params?.path === "string" ? params.path.trim() : "";
    if (target === "") throw invalidParams("path is required");
    const mounted = params.mounted !== false;
    if (mounted) await requireDirectory(target);
    const client = await runtime.client();
    await mountRoot(client, { directory: injectionDirectory() }, target, mounted);
    if (mounted) runtime.mountedSkills.add(path.resolve(target));
    else runtime.mountedSkills.delete(path.resolve(target));
    runtime.writer.send(response(request.id, null));
  },
  "skill.save": () => unavailable("skills.manage"),
  "skill.remove": () => unavailable("skills.manage"),
  "skill.enabled": () => unavailable("skills.manage"),
};
