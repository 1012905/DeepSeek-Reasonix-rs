/** 服务发现与拉起：现成的实例优先，没有才自己起一条 `opencode serve --service` */
import { spawn } from "node:child_process";
import { access } from "node:fs/promises";
import { Service, fallback } from "@opencode/client/service";
import type { Endpoint } from "@opencode/client/service";
import { serviceCommand } from "./cli.js";

/** 冷启动留足余量；超时就让连接层退避重试，别把适配器卡死 */
const START_TIMEOUT_MS = 30_000;
const POLL_INTERVAL_MS = 250;
const STDERR_LIMIT = 8 * 1024;

export type ServiceLog = (message: string) => void;

/**
 * 拿一个能用的服务端点：发现不到就拉起，端口被注册在案的旧实例占着就先清掉再起。
 *
 * 不走 `Service.ensure`：它固定用 `detached: true` 拉起服务，而 Windows 上 detached
 * 的子进程不继承父进程的 console，opencode 只能自己 AllocConsole，屏幕上就弹出
 * 一个控制台窗口；`windowsHide` 只作用在直接子进程（cmd 垫片）上，挡不住孙进程。
 * 所以 Windows 上不用 detached、挂在适配器 console 下；POSIX 保持 detached，
 * 服务不跟着适配器退出。
 */
export async function ensureService(log: ServiceLog): Promise<Endpoint> {
  const found = await Service.discover();
  if (found !== undefined) return found;

  // 命令等真要拉起时再解析：CLI 没装不该挡住"服务已经在跑"的情况
  const command = serviceCommand();
  log("opencode service starting (missing)");
  try {
    return await launch(command);
  } catch (error) {
    if (!(await registered())) throw error;
    // 端口被注册在案的实例占着（旧协议或僵死）：让库把它掐掉，再起一次
    log("opencode service replacing the registered instance");
    await Service.stop().catch(() => undefined);
    return launch(command);
  }
}

/** 拉起一条服务并等它注册；进程自己跑，适配器退出不受影响 */
async function launch(command: string[]): Promise<Endpoint> {
  const [program, ...args] = command;
  if (program === undefined) throw new Error("missing opencode service command");

  const child = spawn(program, args, {
    detached: process.platform !== "win32",
    windowsHide: true,
    stdio: ["ignore", "ignore", "pipe"],
  });
  let stderr = "";
  let ended: string | undefined;
  const onStderr = (chunk: Buffer): void => {
    stderr = (stderr + chunk.toString("utf8")).slice(-STDERR_LIMIT);
  };
  child.stderr?.on("data", onStderr);
  child.once("error", (error) => {
    ended = `failed to start: ${error.message}`;
  });
  child.once("exit", (code, signal) => {
    ended = signal === null ? `exited with code ${code}` : `was terminated by ${signal}`;
  });
  child.unref();

  try {
    const deadline = Date.now() + START_TIMEOUT_MS;
    for (;;) {
      const endpoint = await Service.discover();
      if (endpoint !== undefined) return endpoint;
      if (ended !== undefined) {
        const tail = stderr.trim();
        throw new Error(`opencode service ${ended}${tail === "" ? "" : `\n${tail}`}`);
      }
      if (Date.now() >= deadline) {
        // 还没注册也别杀：它可能只是慢，下一次重试还能认出来
        throw new Error("timed out waiting for the opencode service to start");
      }
      await delay(POLL_INTERVAL_MS);
    }
  } finally {
    // 之后不再要诊断输出：摘掉监听但继续读空管道，免得服务写 stderr 时堵住
    child.stderr?.off("data", onStderr);
    child.stderr?.resume();
  }
}

async function registered(): Promise<boolean> {
  return access(fallback()).then(
    () => true,
    () => false,
  );
}

function delay(milliseconds: number): Promise<void> {
  return new Promise((resolve) => setTimeout(resolve, milliseconds));
}
