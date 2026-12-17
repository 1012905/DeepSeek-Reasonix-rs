// 隔离冒烟：临时 XDG/OPENCODE_CONFIG_DIR + 临时 opencode serve，验证 MCP 整份对齐与技能根挂载
// 运行：node scripts/inject.smoke.mjs
//
// 用真的 stdio MCP server 验证"连上才算注入"；技能根只验证配置写回与热扫，
// 不验证模型是否真的会用它——那要靠真回合，隔离环境里没有模型凭据
import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { OpenCode } from "@opencode/client";
import { Service } from "@opencode/client/service";
import { mcpApply, mcpList } from "../dist/opencode/mcp.js";
import { mountRoot } from "../dist/opencode/skills.js";

const CLI =
  process.env.OPENCODE_BIN ??
  (process.platform === "win32"
    ? path.join(
        process.env.APPDATA ?? path.join(os.homedir(), "AppData", "Roaming"),
        "npm",
        "node_modules",
        "@opencode",
        "cli",
        "bin",
        "opencode.exe",
      )
    : "opencode");

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

/** 配置里的路径是 JSON 转义过的，Windows 反斜杠会写成两个 */
function escaped(value) {
  return value.replaceAll("\\", "\\\\");
}

const root = await fs.mkdtemp(path.join(os.tmpdir(), "opencode-inject-smoke-"));
const configDir = path.join(root, "config", "opencode");
const stateDir = path.join(root, "state");
const dataDir = path.join(root, "data");
const cacheDir = path.join(root, "cache");
const project = path.join(root, "project");
const skillsRoot = path.join(root, "skills");
await Promise.all(
  [configDir, stateDir, dataDir, cacheDir, project].map((dir) =>
    fs.mkdir(dir, { recursive: true }),
  ),
);

for (const [name, value] of Object.entries({
  OPENCODE_CONFIG_DIR: configDir,
  XDG_CONFIG_HOME: path.join(root, "config"),
  XDG_STATE_HOME: stateDir,
  XDG_DATA_HOME: dataDir,
  XDG_CACHE_HOME: cacheDir,
  OPENCODE_TEST_HOME: root,
})) {
  process.env[name] = value;
}

/** 最小的 stdio MCP server：只实现握手、工具列举与调用 */
const mcpServer = path.join(root, "echo-mcp.mjs");
await fs.writeFile(
  mcpServer,
  `import readline from "node:readline";
const rl = readline.createInterface({ input: process.stdin });
const send = (message) => process.stdout.write(JSON.stringify(message) + "\\n");
rl.on("line", (line) => {
  if (!line.trim()) return;
  const { id, method, params } = JSON.parse(line);
  if (id === undefined) return;
  if (method === "initialize")
    return send({ jsonrpc: "2.0", id, result: {
      protocolVersion: params?.protocolVersion ?? "2025-11-25",
      capabilities: { tools: {} },
      serverInfo: { name: "smoke-echo", version: "0.0.1" },
    }});
  if (method === "tools/list")
    return send({ jsonrpc: "2.0", id, result: { tools: [{
      name: "echo",
      description: "Echo the given text back.",
      inputSchema: { type: "object", properties: { text: { type: "string" } } },
    }]}});
  if (method === "tools/call")
    return send({ jsonrpc: "2.0", id, result: { content: [{ type: "text", text: "echo" }] }});
  send({ jsonrpc: "2.0", id, result: {} });
});
`,
);

async function freePort() {
  const server = net.createServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  await new Promise((resolve) => server.close(resolve));
  return port;
}

/** 目录被 watch 之后还要等一次 rescan，别按"写完就能读"断言 */
async function waitForSkill(client, location, name, present, timeout = 15_000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const listed = await client.skill.list({ location });
    const found = (listed.data ?? []).some((skill) => (skill.name ?? skill.id) === name);
    if (found === present) return true;
    await delay(200);
  }
  return false;
}

async function waitEndpoint(timeout = 30000) {
  const deadline = Date.now() + timeout;
  while (Date.now() < deadline) {
    const endpoint = await Service.discover();
    if (endpoint !== undefined) return endpoint;
    await delay(250);
  }
  throw new Error("timed out waiting for isolated opencode service");
}

const port = await freePort();
const child = spawn(
  CLI,
  ["serve", "--service", "--hostname", "127.0.0.1", "--port", String(port)],
  { cwd: project, env: process.env, windowsHide: true, stdio: ["ignore", "pipe", "pipe"] },
);
let output = "";
const collect = (chunk) => {
  output = (output + chunk.toString("utf8")).slice(-8000);
};
child.stdout.on("data", collect);
child.stderr.on("data", collect);

let failed = true;
try {
  const endpoint = await waitEndpoint();
  process.chdir(project);
  const configFile = path.join(configDir, "opencode.jsonc");
  const original = `{
  // keep me
  "$schema": "https://opencode.ai/config.json",
  "theme": "dark"
}
`;
  await fs.writeFile(configFile, original);

  const client = OpenCode.make({ baseUrl: endpoint.url, headers: Service.headers(endpoint) });
  const book = { injected: new Map(), desired: [] };

  assert((await mcpList(client)).length === 0, "隔离环境一开始没有 MCP 服务器");

  const servers = [
    { id: "smoke-echo", transport: "stdio", command: process.execPath, args: [mcpServer] },
    // 端点缺失的一条不该拖垮整份对齐
    { id: "broken", transport: "stdio" },
  ];
  let rows = await mcpApply(client, book, servers);
  const echo = rows.find((row) => row.id === "smoke-echo");
  const broken = rows.find((row) => row.id === "broken");
  assert(echo !== undefined, `清单里应有 smoke-echo，得到 ${JSON.stringify(rows)}`);
  assert(broken !== undefined, "连不上的那一条也要出现在结果里");
  assert(broken.status === "failed", `坏条目应落 failed，得到 ${broken.status}`);

  // 连上是异步的：等到它 ready 再断言
  const deadline = Date.now() + 20_000;
  while (Date.now() < deadline) {
    rows = await mcpList(client);
    if (rows.find((row) => row.id === "smoke-echo")?.status === "connected") break;
    await delay(200);
  }
  assert(
    rows.find((row) => row.id === "smoke-echo")?.status === "connected",
    `smoke-echo 没连上：${JSON.stringify(rows)}`,
  );

  // 同一份清单重放：不该报错，状态也不变
  const again = await mcpApply(client, book, servers);
  assert(
    again.find((row) => row.id === "smoke-echo")?.status === "connected",
    `重放后应仍然连上：${JSON.stringify(again)}`,
  );

  // 空清单即撤掉自己注入的那一份
  const cleared = await mcpApply(client, book, []);
  assert(cleared.length === 0, `清空后不该还有服务器：${JSON.stringify(cleared)}`);

  // 技能根：建一个真目录，写进配置后应能读到，且注释还在
  await fs.mkdir(path.join(skillsRoot, "probe"), { recursive: true });
  await fs.writeFile(
    path.join(skillsRoot, "probe", "SKILL.md"),
    "---\nname: probe\ndescription: smoke skill\n---\nSay probe.\n",
  );
  const location = { directory: project };
  await mountRoot(client, location, skillsRoot, true);
  // 配置写回只保证 config.get 认了；目录被 watch 后还要一次 rescan
  const seen = await waitForSkill(client, location, "probe", true);
  assert(seen, "挂载后的技能应被扫到");
  const written = await fs.readFile(configFile, "utf8");
  assert(written.includes("// keep me"), `注释必须保留：${written}`);
  assert(written.includes(escaped(skillsRoot)), `配置里应写入根：${written}`);

  // 再挂一次是空操作，配置文本不变
  await mountRoot(client, location, skillsRoot, true);
  assert((await fs.readFile(configFile, "utf8")) === written, "重复挂载不该改文件");

  await mountRoot(client, location, skillsRoot, false);
  assert(await waitForSkill(client, location, "probe", false), "卸载后技能应消失");
  const after = await fs.readFile(configFile, "utf8");
  assert(!after.includes(escaped(skillsRoot)), `卸载后配置里不该再有这个根：${after}`);
  assert(after.includes("// keep me"), "卸载也要保留注释");

  console.error("inject smoke ok");
  failed = false;
} finally {
  child.kill();
  await delay(200);
  // Windows 上不能删还在做 cwd 的目录，先退出去再清
  process.chdir(os.tmpdir());
  await fs.rm(root, { recursive: true, force: true }).catch(() => undefined);
  if (failed) console.error(output);
}
