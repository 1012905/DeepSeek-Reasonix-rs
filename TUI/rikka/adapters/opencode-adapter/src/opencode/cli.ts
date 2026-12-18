/** 本机 opencode CLI 的定位与启动命令：服务没在跑时由适配器拉起 */
import { accessSync, constants, statSync } from "node:fs";
import { join } from "node:path";

/** Windows 的可执行后缀，按 PATHEXT 的先后 */
const WINDOWS_SUFFIXES = [".com", ".exe", ".bat", ".cmd"];

export interface CommandOptions {
  env?: NodeJS.ProcessEnv;
  platform?: NodeJS.Platform;
}

/** `opencode serve --service`：拼成 spawn 能直接跑起来的 argv */
export function serviceCommand(options: CommandOptions = {}): string[] {
  const env = options.env ?? process.env;
  const platform = options.platform ?? process.platform;
  const binary = findExecutable("opencode", env, platform);
  if (binary === undefined) {
    throw new Error("opencode CLI is not on PATH: install it, or start `opencode serve` yourself");
  }
  if (platform === "win32" && /\.(?:bat|cmd)$/i.test(binary)) {
    // npm 在 Windows 上只装 .cmd 垫片，spawn 跑不了，只能交给 cmd.exe：
    // `call` 让带空格的路径仍是一个词（`/c "路径" args` 那种写法 cmd 会拆错）
    return [env.ComSpec ?? "cmd.exe", "/d", "/s", "/c", "call", binary, "serve", "--service"];
  }
  return [binary, "serve", "--service"];
}

function findExecutable(
  name: string,
  env: NodeJS.ProcessEnv,
  platform: NodeJS.Platform,
): string | undefined {
  // Windows 上环境变量名可能是 Path
  const path = env.PATH ?? env.Path ?? "";
  // 分隔符只看目标平台，别被跑测试的机器带偏
  const separator = platform === "win32" ? ";" : ":";
  const suffixes = platform === "win32" ? WINDOWS_SUFFIXES : [""];
  for (const directory of path.split(separator)) {
    if (directory === "") continue;
    for (const suffix of suffixes) {
      const candidate = join(directory, `${name}${suffix}`);
      if (runnable(candidate, platform)) return candidate;
    }
  }
  return undefined;
}

function runnable(file: string, platform: NodeJS.Platform): boolean {
  try {
    if (!statSync(file).isFile()) return false;
    // Windows 没有执行位，能读到就算能跑
    if (platform !== "win32") accessSync(file, constants.X_OK);
    return true;
  } catch {
    return false;
  }
}
