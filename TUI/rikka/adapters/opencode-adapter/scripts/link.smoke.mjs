// 连接抖动冒烟：起一个隔离的 opencode 服务，掐掉它，确认适配器先挂起、再自己连回来。
//
// 服务、注册文件、数据都在临时目录里（OPENCODE_TEST_HOME / OPENCODE_CONFIG_DIR /
// XDG_STATE_HOME / XDG_DATA_HOME），端口也另选，不碰本机正在用的实例。
//
// SMOKE_NODE 换跑适配器的 node；SMOKE_SPAWN=1 让适配器自己拉起服务（脚本先不起）；
// SMOKE_EXIT=1 再验一次一分钟后的退出请求，那一轮会藏掉 opencode，让服务真起不来。
import { spawn } from "node:child_process";
import { existsSync, mkdirSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { createInterface } from "node:readline";
import { fileURLToPath } from "node:url";

const root = join(dirname(fileURLToPath(import.meta.url)), "..");
const home = mkdtempSync(join(tmpdir(), "opencode-link-"));
const port = 20000 + Math.floor(Math.random() * 15000);
mkdirSync(join(home, "config"), { recursive: true });
writeFileSync(join(home, "config", "service.json"), `${JSON.stringify({ port })}\n`);

const serviceEnv = {
  ...process.env,
  OPENCODE_TEST_HOME: home,
  OPENCODE_CONFIG_DIR: join(home, "config"),
  XDG_STATE_HOME: join(home, "state"),
  XDG_DATA_HOME: join(home, "data"),
  XDG_CACHE_HOME: join(home, "cache"),
};

// 验退出那轮要模拟"服务再也起不来"：把适配器能看见的 opencode 从 PATH 里摘掉
const adapterEnv = { ...serviceEnv };
if (process.env.SMOKE_EXIT === "1") {
  const path = serviceEnv.PATH ?? serviceEnv.Path ?? "";
  delete adapterEnv.PATH;
  delete adapterEnv.Path;
  adapterEnv.PATH = withoutOpencode(path);
}
const registration = join(home, "state", "opencode", "service.json");

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

function withoutOpencode(value) {
  const separator = process.platform === "win32" ? ";" : ":";
  const names =
    process.platform === "win32"
      ? ["opencode.exe", "opencode.cmd", "opencode.bat"]
      : ["opencode"];
  return value
    .split(separator)
    .filter((directory) => directory !== "" && !names.some((name) => existsSync(join(directory, name))))
    .join(separator);
}

function startService() {
  // 服务自己跑在后台：适配器只负责发现已注册的实例
  const proc = spawn("opencode", ["serve", "--service"], {
    env: serviceEnv,
    shell: true,
    detached: true,
    stdio: "ignore",
  });
  proc.unref();
  return proc;
}

function alive(pid) {
  try {
    process.kill(pid, 0);
    return true;
  } catch {
    return false;
  }
}

async function waitForRegistration(timeoutMs = 40_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    try {
      const info = JSON.parse(readFileSync(registration, "utf8"));
      if (typeof info.pid === "number" && typeof info.url === "string" && alive(info.pid)) return info;
    } catch {
      // 还没写出来
    }
    await sleep(100);
  }
  throw new Error("opencode service did not register");
}

const started = Date.now();
// 自动拉起：脚本先不起服务，让适配器自己 spawn
const autoSpawn = process.env.SMOKE_SPAWN === "1";
let service = autoSpawn ? undefined : startService();
let first = autoSpawn ? undefined : await waitForRegistration();
if (first !== undefined) console.log("service", first.url, `pid ${first.pid}`, `port ${port}`);

const child = spawn(process.env.SMOKE_NODE ?? process.execPath, [join(root, "dist/main.js")], {
  cwd: root,
  stdio: ["pipe", "pipe", "pipe"],
  env: adapterEnv,
});

const lines = createInterface({ input: child.stdout, crlfDelay: Infinity });
const stderr = createInterface({ input: child.stderr, crlfDelay: Infinity });
const inbox = [];
const waiters = [];
const eventLog = [];

stderr.on("line", (line) => process.stderr.write(`[adapter] ${line}\n`));
lines.on("line", (line) => {
  const message = JSON.parse(line);
  if (message.method === "event") {
    eventLog.push(message.params.event);
    return;
  }
  const waiter = waiters.shift();
  if (waiter) waiter(message);
  else inbox.push(message);
});

let nextId = 1;
function send(method, params = {}) {
  const id = `link-${nextId++}`;
  child.stdin.write(`${JSON.stringify({ jsonrpc: "2.0", id, method, params })}\n`);
  return id;
}

function nextMessage(timeoutMs = 30_000) {
  if (inbox.length > 0) return Promise.resolve(inbox.shift());
  return new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error("timed out waiting for adapter message")), timeoutMs);
    waiters.push((message) => {
      clearTimeout(timer);
      resolve(message);
    });
  });
}

async function call(method, params = {}) {
  const id = send(method, params);
  for (;;) {
    const message = await nextMessage();
    if (message.id !== id) continue;
    if (message.error) throw new Error(`${method}: ${message.error.message}`);
    return message.result;
  }
}

async function sessionList(timeoutMs = 120_000) {
  // 自动拉起那轮要等服务起完、适配器连上，前面的 session.list 会一直是"未连接"
  const deadline = Date.now() + timeoutMs;
  let last;
  while (Date.now() < deadline) {
    try {
      return await call("session.list");
    } catch (error) {
      last = error;
      await sleep(200);
    }
  }
  throw last ?? new Error("session.list never succeeded");
}

async function waitForEvent(predicate, timeoutMs = 30_000) {
  const deadline = Date.now() + timeoutMs;
  while (Date.now() < deadline) {
    const index = eventLog.findIndex(predicate);
    if (index >= 0) return eventLog.splice(index, 1)[0];
    await sleep(25);
  }
  throw new Error(`timed out waiting for event; saw ${eventLog.map((event) => event.kind).join(",")}`);
}

try {
  const init = await call("initialize", {
    protocol: { major: 2, minor: 0 },
    client: { name: "link-smoke", version: "0.1.0" },
    limits: { max_inflight_events_per_session: 64, max_blob_bytes: 1024 * 1024 },
  });
  console.log("initialize", init.adapter.id, `+${Date.now() - started}ms`);

  // 适配器要等 initialize 才去找服务，注册文件也得到这之后才可能出现
  if (autoSpawn) {
    first = await waitForRegistration(120_000);
    console.log("adapter started service", first.url, `pid ${first.pid}`, `+${Date.now() - started}ms`);
  }

  const listed = await sessionList();
  console.log("session.list", listed.sessions.length, `+${Date.now() - started}ms`);

  // 起服务要一秒多，启动那一轮可能先进过挂起；等它平复、清掉这些帧，再掐才算数
  await sleep(1500);
  eventLog.length = 0;

  console.log("kill service pid", first.pid);
  process.kill(first.pid, "SIGKILL");
  const suspend = await waitForEvent((event) => event.kind === "suspend", 10_000);
  console.log("suspend", suspend.id, suspend.text, `+${Date.now() - started}ms`);

  service = startService();
  const second = await waitForRegistration();
  console.log("service back", second.url, `pid ${second.pid}`, `+${Date.now() - started}ms`);
  const resume = await waitForEvent((event) => event.kind === "resume", 60_000);
  console.log("resume", resume.id, `+${Date.now() - started}ms`);

  const again = await sessionList();
  console.log("session.list after reconnect", again.sessions.length, `+${Date.now() - started}ms`);

  if (process.env.SMOKE_EXIT === "1") {
    // 服务不再回来：一分钟之后要请前端退出
    const info = JSON.parse(readFileSync(registration, "utf8"));
    process.kill(info.pid, "SIGKILL");
    const offline = await waitForEvent((event) => event.kind === "suspend", 10_000);
    console.log("suspend again", offline.id, `+${Date.now() - started}ms`);
    const exit = await waitForEvent((event) => event.kind === "exit_request", 90_000);
    console.log("exit_request", exit.id, exit.text, `+${Date.now() - started}ms`);

    // 服务在对话框期间回来了：退出请求要撤回
    startService();
    await waitForRegistration();
    const withdrawn = await waitForEvent((event) => event.kind === "resume" && event.id === exit.id, 60_000);
    console.log("exit request withdrawn", withdrawn.id, `+${Date.now() - started}ms`);
  }

  await call("shutdown");
  console.log("ok");
} catch (error) {
  console.error("link smoke failed:", error);
  process.exitCode = 1;
} finally {
  child.kill();
  try {
    const info = JSON.parse(readFileSync(registration, "utf8"));
    if (typeof info.pid === "number" && alive(info.pid)) process.kill(info.pid, "SIGKILL");
  } catch {
    // 服务已经被掐掉了
  }
  try {
    // 服务二进制可能还被杀掉的进程占着，删不掉就算了
    rmSync(home, { recursive: true, force: true });
  } catch {
    // 临时目录交给系统回收
  }
}

