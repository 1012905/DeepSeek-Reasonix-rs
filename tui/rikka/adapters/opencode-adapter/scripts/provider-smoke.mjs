// 隔离冒烟：临时 XDG/OPENCODE_CONFIG_DIR + 临时 opencode serve，验证 provider 增删改查与密钥
// 运行：node scripts/provider-smoke.mjs
import { spawn } from "node:child_process";
import fs from "node:fs/promises";
import http from "node:http";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { setTimeout as delay } from "node:timers/promises";
import { OpenCode } from "@opencode/client";
import { Service } from "@opencode/client/service";
import {
  providerProbe,
  providerRemove,
  providerSave,
  providersList,
} from "../dist/opencode/manage.js";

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

const root = await fs.mkdtemp(path.join(os.tmpdir(), "opencode-provider-smoke-"));
const configDir = path.join(root, "config", "opencode");
const stateDir = path.join(root, "state");
const dataDir = path.join(root, "data");
const cacheDir = path.join(root, "cache");
const project = path.join(root, "project");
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

async function freePort() {
  const server = net.createServer();
  await new Promise((resolve) => server.listen(0, "127.0.0.1", resolve));
  const port = server.address().port;
  await new Promise((resolve) => server.close(resolve));
  return port;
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

function startServer(port) {
  const child = spawn(
    CLI,
    ["serve", "--service", "--hostname", "127.0.0.1", "--port", String(port)],
    {
      cwd: project,
      env: process.env,
      windowsHide: true,
      stdio: ["ignore", "pipe", "pipe"],
    },
  );
  let output = "";
  const collect = (chunk) => {
    output = (output + chunk.toString("utf8")).slice(-8000);
  };
  child.stdout.on("data", collect);
  child.stderr.on("data", collect);
  return { child, output: () => output };
}

function assert(condition, message) {
  if (!condition) throw new Error(message);
}

const port = await freePort();
const server = startServer(port);
let endpoint;
try {
  endpoint = await waitEndpoint();
  assert(
    endpoint.url.includes(`:${port}`),
    `discovered unexpected service ${endpoint.url} (wanted port ${port})`,
  );
  process.chdir(project);
  await fs.writeFile(
    path.join(configDir, "opencode.jsonc"),
    `{
  // keep me
  "$schema": "https://opencode.ai/config.json",
  "theme": "dark"
}
`,
  );
  const client = OpenCode.make({
    baseUrl: endpoint.url,
    headers: Service.headers(endpoint),
  });
  const ctx = { client: async () => client, log: (line) => console.error(line) };

  const initial = await providersList(ctx);
  assert(initial.providers.length === 0, `isolated config should start empty, got ${initial.providers.length}`);

  const draft = {
    id: "smoke",
    label: "Smoke",
    protocol: "openai-compatible",
    base_url: "http://127.0.0.1:9/v1",
    headers: { "X-Team": "smoke" },
    has_key: false,
    editable: true,
    removable: true,
    models: [
      {
        id: "m-1",
        label: "M1",
        is_default: false,
        context_window: 128000,
        max_output_tokens: 8192,
        input: ["text"],
      },
    ],
  };
  const created = await providerSave(ctx, { provider: draft, api_key: "smoke-key" });
  assert(created.provider.id === "smoke", "created provider id mismatch");
  assert(created.provider.label === "Smoke", `created label was ${created.provider.label}`);
  assert(created.provider.has_key === true, "created provider should report has_key");
  assert(created.provider.editable === true, "created provider should be editable");

  const listed = await providersList(ctx);
  assert(listed.providers.length === 1, `list should contain one provider, got ${listed.providers.length}`);

  const configFile = path.join(configDir, "opencode.jsonc");
  const text = await fs.readFile(configFile, "utf8");
  assert(text.includes('"smoke"'), "config file should contain the provider");
  assert(!text.includes("smoke-key"), "config file must not contain the API key");
  assert(text.includes('"X-Team"'), "config file should contain headers");
  assert(text.includes("keep me"), "config comments should survive the save");
  assert(text.includes("https://opencode.ai/config.json"), "config $schema should survive the save");
  assert(text.includes('"theme": "dark"'), "unrelated config fields should survive the save");

  const editDraft = {
    ...created.provider,
    label: "Smoke Edited",
    headers: { "X-Team": "smoke", "X-Edited": "1" },
    models: [
      ...created.provider.models,
      {
        id: "m-2",
        label: "M2",
        is_default: false,
        context_window: 32000,
        max_output_tokens: 4096,
        input: ["text"],
      },
    ],
  };
  const edited = await providerSave(ctx, { provider: editDraft });
  assert(edited.provider.label === "Smoke Edited", "edited label was not applied");
  assert(edited.provider.models.length === 2, "edited model list was not applied");
  const editedText = await fs.readFile(configFile, "utf8");
  assert(editedText.includes('"X-Edited"'), "edited header was not written");
  assert(editedText.includes("keep me"), "config comments should survive the edit");

  const hits = [];
  const modelServer = http.createServer((request, response) => {
    hits.push(request.headers.authorization ?? "");
    response.setHeader("content-type", "application/json");
    response.end(
      JSON.stringify({
        data: [{ id: "probe-1", context_length: 32000, max_completion_tokens: 4096 }],
      }),
    );
  });
  await new Promise((resolve) => modelServer.listen(0, "127.0.0.1", resolve));
  const modelPort = modelServer.address().port;
  try {
    const probe = await providerProbe(ctx, {
      provider: "smoke",
      protocol: "openai-compatible",
      base_url: `http://127.0.0.1:${modelPort}/v1`,
      headers: {},
    });
    assert(probe.models.length === 1 && probe.models[0].id === "probe-1", "probe did not return models");
    assert(hits.at(-1) === "Bearer smoke-key", `probe used unexpected auth ${hits.at(-1)}`);
  } finally {
    await new Promise((resolve) => modelServer.close(resolve));
  }

  await providerRemove(ctx, { id: "smoke" });
  const afterRemove = await providersList(ctx);
  assert(afterRemove.providers.length === 0, "removed provider is still listed");
  const afterText = await fs.readFile(configFile, "utf8");
  assert(!afterText.includes('"smoke"'), "removed provider is still in config");
  assert(afterText.includes("keep me"), "config comments should survive the removal");
  const credentials = await client.credential.list();
  assert(
    credentials.every((credential) => credential.integrationID !== "smoke"),
    "removed provider still has credentials",
  );

  console.log("provider smoke passed");
} catch (error) {
  console.error(`provider smoke failed (${root})`);
  console.error(server.output());
  throw error;
} finally {
  server.child.kill();
  await delay(500);
  await fs.rm(root, { recursive: true, force: true }).catch(() => undefined);
}
