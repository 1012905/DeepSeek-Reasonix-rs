import { mkdir, readFile, unlink, writeFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import type { ConfigEntry, OpenCodeClient } from "@opencode/client";
import { applyEdits, modify, parse, type ParseError } from "jsonc-parser";

export interface Location {
  directory: string;
}

export type ConfigDocument = Extract<ConfigEntry, { type: "document" }>;

export interface ConfigView {
  entries: ConfigEntry[];
  documents: ConfigDocument[];
  directories: string[];
  /** OpenCode 的全局配置目录：`OPENCODE_CONFIG_DIR` 或 XDG 下的 opencode */
  globalDirectory: string;
  /** 平台系统配置目录；这一层只读 */
  systemDirectory: string;
}

export interface ConfigText {
  text: string;
  bom: boolean;
}

export interface ConfigEdit {
  path: (string | number)[];
  /** `undefined` 表示删除该键 */
  value: unknown;
}

const CONFIG_NAMES = ["opencode.json", "opencode.jsonc"];

export function systemDirectory(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
): string {
  if (platform === "darwin") return "/Library/Application Support/opencode";
  if (platform === "win32") return path.join(env.ProgramData || "C:\\ProgramData", "opencode");
  return "/etc/opencode";
}

export function fallbackGlobalDirectory(
  platform: NodeJS.Platform = process.platform,
  env: NodeJS.ProcessEnv = process.env,
): string {
  if (env.OPENCODE_CONFIG_DIR) return env.OPENCODE_CONFIG_DIR;
  const base = env.XDG_CONFIG_HOME || path.join(os.homedir(), ".config");
  return path.join(base, "opencode");
}

/** 取最后一个 basename 为 `opencode` 的目录条目：系统层在前，全局层在后 */
export function pickGlobalDirectory(directories: string[]): string | undefined {
  const candidates = directories.filter((item) => path.basename(item) === "opencode");
  return candidates.at(-1);
}

export async function readConfigView(client: OpenCodeClient, location: Location): Promise<ConfigView> {
  const entries = await client.config.get({ location });
  const documents = entries.filter((entry): entry is ConfigDocument => entry.type === "document");
  const directories = entries
    .filter((entry) => entry.type === "directory")
    .map((entry) => entry.path);
  return {
    entries,
    documents,
    directories,
    globalDirectory: pickGlobalDirectory(directories) ?? fallbackGlobalDirectory(),
    systemDirectory: systemDirectory(),
  };
}

function comparable(value: string): string {
  const resolved = path.resolve(value);
  return process.platform === "win32" ? resolved.toLowerCase() : resolved;
}

/** 两个路径是否指向同一个配置文件；Windows 下按不区分大小写比较 */
export function samePath(left: string | undefined, right: string): boolean {
  if (left === undefined) return false;
  return comparable(left) === comparable(right);
}

function isUnder(child: string, parent: string): boolean {
  const base = comparable(parent);
  const target = comparable(child);
  return target === base || target.startsWith(base.endsWith(path.sep) ? base : `${base}${path.sep}`);
}

/** 用户可写的配置文档：文件名是 opencode.json(c)，且不在系统层或 MDM 里 */
export function isWritableConfigPath(file: string, system: string = systemDirectory()): boolean {
  const name = path.basename(file).toLowerCase();
  if (!CONFIG_NAMES.includes(name)) return false;
  if (file.toLowerCase().endsWith(".plist")) return false;
  return !isUnder(file, system);
}

export function isWritableDocument(document: ConfigDocument, system: string): boolean {
  return document.path !== undefined && isWritableConfigPath(document.path, system);
}

export async function exists(file: string): Promise<boolean> {
  try {
    await readFile(file);
    return true;
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return false;
    throw error;
  }
}

/** 与 OpenCode `Config.update` 一致：优先已有 jsonc，其次 json，都没有就新建 jsonc */
export async function globalConfigFile(directory: string): Promise<string> {
  const files = CONFIG_NAMES.map((name) => path.join(directory, name));
  const present = await Promise.all(files.map(exists));
  const existing = files.filter((_file, index) => present[index]);
  return existing.at(-1) ?? path.join(directory, "opencode.jsonc");
}

export async function readConfigText(file: string): Promise<ConfigText | undefined> {
  let raw: string;
  try {
    raw = await readFile(file, "utf8");
  } catch (error) {
    if ((error as NodeJS.ErrnoException).code === "ENOENT") return undefined;
    throw error;
  }
  const bom = raw.charCodeAt(0) === 0xfeff;
  return { text: bom ? raw.slice(1) : raw, bom };
}

function formatErrors(errors: ParseError[]): string {
  return errors
    .slice(0, 3)
    .map((error) => `${error.error}@${error.offset}`)
    .join(", ");
}

/** 依次应用 JSONC 编辑并校验语法；返回带原始换行的文本 */
export function applyConfigEdits(text: string, edits: ConfigEdit[]): string {
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  const options = { formattingOptions: { insertSpaces: true, tabSize: 2, eol } };
  let current = text;
  for (const edit of edits) {
    current = applyEdits(current, modify(current, edit.path, edit.value, options));
  }
  const errors: ParseError[] = [];
  parse(current, errors, { allowTrailingComma: true });
  if (errors.length > 0) {
    throw new Error(`edited config is not valid JSONC: ${formatErrors(errors)}`);
  }
  if (!current.endsWith("\n")) current += eol;
  return current;
}

export async function writeConfigText(
  file: string,
  text: string,
  original: ConfigText | undefined,
): Promise<void> {
  await mkdir(path.dirname(file), { recursive: true });
  await writeFile(file, `${original?.bom ? "\uFEFF" : ""}${text}`, "utf8");
}

/** 写回原文本；原本不存在的文件直接删掉 */
export async function restoreConfigText(
  file: string,
  original: ConfigText | undefined,
): Promise<void> {
  if (original === undefined) {
    await unlink(file).catch(() => undefined);
    return;
  }
  await writeFile(file, `${original.bom ? "\uFEFF" : ""}${original.text}`, "utf8");
}

const sleep = (ms: number): Promise<void> => new Promise((resolve) => setTimeout(resolve, ms));

/** 轮询 `config.get`，直到服务把磁盘上的改动重新加载进内存 */
export async function waitForConfig(
  client: OpenCodeClient,
  location: Location,
  predicate: (view: ConfigView) => boolean,
  options: { timeoutMs?: number; intervalMs?: number } = {},
): Promise<ConfigView> {
  const timeoutMs = options.timeoutMs ?? 5_000;
  const intervalMs = options.intervalMs ?? 75;
  const deadline = Date.now() + timeoutMs;
  let lastError: unknown;
  while (Date.now() <= deadline) {
    try {
      const view = await readConfigView(client, location);
      if (predicate(view)) return view;
    } catch (error) {
      lastError = error;
    }
    await sleep(intervalMs);
  }
  const detail = lastError === undefined ? "" : `: ${lastError instanceof Error ? lastError.message : String(lastError)}`;
  throw new Error(`opencode did not reload the config within ${timeoutMs}ms${detail}`);
}

let writeChain: Promise<unknown> = Promise.resolve();

/** 同进程内的配置写入串行化，避免两次保存互相覆盖 */
export function serializeConfigWrites<T>(task: () => Promise<T>): Promise<T> {
  const run = writeChain.then(task, task);
  writeChain = run.then(
    () => undefined,
    () => undefined,
  );
  return run;
}
