import {
  businessError,
  invalidParams,
  response,
  type CommandSpec,
  type CompletionItem,
  type Request,
  type SkillSpec,
} from "../protocol/index.js";
import type { AdapterRuntime } from "../runtime.js";
import { isUnder } from "../opencode/skills.js";
import { optionalNumber, requireNumber, requireString } from "./params.js";

const BLOB_CHUNK_BYTES = 256 * 1024;

export async function commandInvoke(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const command = requireString(request.params, "command");
  const args = Array.isArray(request.params.args) ? request.params.args.map(String) : [];
  const client = await runtime.client();
  await client.session.command({
    sessionID: session,
    name: command,
    text: args.join(" "),
  });
  runtime.writer.send(response(request.id, { output: null }));
}

export async function commandsList(runtime: AdapterRuntime, request: Request): Promise<void> {
  requireString(request.params, "session");
  const client = await runtime.client();
  const result = await client.command.list({});
  // `goal` 是前端保留名：它的控制走 goal.* 方法，不再作为适配器命令列出来
  const commands: CommandSpec[] = (result.data ?? [])
    .filter((command: any) => command.name !== "goal")
    .map((command: any) => ({
    name: String(command.name),
      description: String(command.description ?? ""),
    }));
  runtime.writer.send(response(request.id, { commands }));
}

export async function skillsList(runtime: AdapterRuntime, request: Request): Promise<void> {
  // 会话可选：落地页没有会话，按它给的目录查；两者都缺时用进程 cwd
  const session = typeof request.params?.session === "string" ? request.params.session : undefined;
  const cwd = typeof request.params?.cwd === "string" ? request.params.cwd : undefined;
  let directory = cwd;
  if (session !== undefined) {
    const state = runtime.store.get(session);
    if (!state) throw businessError(`unknown session \`${session}\``, { session });
    directory = state.cwd ?? cwd;
  }
  const client = await runtime.client();
  const result = await client.skill.list({
    ...(directory === undefined ? {} : { location: { directory } }),
  });
  // opencode 的 Skill.Info 没有 `when_to_use`；缺省就整个字段不写。
  // 空名退回 id：空名技能在 `/skill:` 里敲不出来，也不能进候选
  const skills: SkillSpec[] = (result.data ?? []).map((skill: any) => {
    const entry: SkillSpec = {
      name: String(skill.name || skill.id || ""),
      description: String(skill.description ?? ""),
    };
    const path = typeof skill.path === "string" ? skill.path : undefined;
    if (path !== undefined) {
      entry.path = path;
      // 落在挂过的根下就是我注入的那一份；opencode 报不出 scope 与开关，省略不编
      if ([...runtime.mountedSkills].some((root) => isUnder(path, root))) entry.injected = true;
    }
    return entry;
  });
  runtime.writer.send(response(request.id, { skills }));
}

export async function filesComplete(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const query = requireString(request.params, "query");
  const limit = optionalNumber(request.params, "limit") ?? 10;
  const client = await runtime.client();
  const state = runtime.store.get(session);
  const result = await client.file.find({
    query,
    limit,
    ...(state?.cwd === undefined ? {} : { location: { directory: state.cwd } }),
  });
  const items: CompletionItem[] = (result.data ?? []).map((entry: any) => ({
    value: String(entry.path),
    label: String(entry.path),
    kind: entry.type === "directory" ? "directory" : "file",
  }));
  runtime.writer.send(response(request.id, { items }));
}

export async function blobGet(runtime: AdapterRuntime, request: Request): Promise<void> {
  const session = requireString(request.params, "session");
  const blob = requireString(request.params, "blob");
  const offset = optionalNumber(request.params, "offset") ?? 0;
  const maxBytes = optionalNumber(request.params, "max_bytes") ?? BLOB_CHUNK_BYTES;
  if (!Number.isInteger(offset) || offset < 0) throw invalidParams("offset must be a non-negative integer");
  if (!Number.isInteger(maxBytes) || maxBytes <= 0) throw invalidParams("max_bytes must be positive");
  if (!runtime.store.get(session)) throw businessError(`unknown session \`${session}\``, { session });
  const chunk = await runtime.blobs.chunk(blob, offset, Math.min(maxBytes, BLOB_CHUNK_BYTES));
  if (!chunk) throw businessError(`unknown blob \`${blob}\``, { session });
  runtime.writer.send(
    response(request.id, {
      bytes_b64: Buffer.from(chunk.bytes).toString("base64"),
      ...(chunk.next === undefined ? {} : { next_offset: chunk.next }),
    }),
  );
}

export function blobPut(runtime: AdapterRuntime, request: Request): void {
  const session = requireString(request.params, "session");
  if (!runtime.store.get(session)) throw businessError(`unknown session \`${session}\``, { session });
  const size = requireNumber(request.params, "size");
  const offset = requireNumber(request.params, "offset");
  if (!Number.isInteger(size) || size < 0) throw invalidParams("size must be a non-negative integer");
  if (!Number.isInteger(offset) || offset < 0) throw invalidParams("offset must be a non-negative integer");
  if (typeof request.params.bytes_b64 !== "string") throw invalidParams("bytes_b64 must be a string");

  const result = runtime.blobs.putChunk(session, {
    session,
    blob: requireString(request.params, "blob"),
    mime: requireString(request.params, "mime"),
    size,
    sha256: requireString(request.params, "sha256"),
    ...(typeof request.params.name === "string" ? { name: request.params.name } : {}),
    offset,
    bytes_b64: request.params.bytes_b64,
  });
  if ("error" in result) throw businessError(result.error, { session });
  runtime.writer.send(response(request.id, result.next === undefined ? {} : { next_offset: result.next }));
}

export function flowPause(runtime: AdapterRuntime, request: Request): void {
  const session = requireString(request.params, "session");
  const state = runtime.store.ensure(session);
  state.paused = true;
  runtime.writer.send(response(request.id, null));
}

export function flowResume(runtime: AdapterRuntime, request: Request): void {
  const session = requireString(request.params, "session");
  const state = runtime.store.ensure(session);
  state.paused = false;
  runtime.store.flush(state);
  runtime.writer.send(response(request.id, null));
}

export const miscHandlers = {
  "command.invoke": commandInvoke,
  "commands.list": commandsList,
  "skills.list": skillsList,
  "files.complete": filesComplete,
  "blob.get": blobGet,
  "blob.put": blobPut,
  "flow.pause": flowPause,
  "flow.resume": flowResume,
};
