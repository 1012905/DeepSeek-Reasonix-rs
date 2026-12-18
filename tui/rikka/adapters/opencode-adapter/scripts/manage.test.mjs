import assert from "node:assert/strict";
import path from "node:path";
import { test } from "node:test";

const {
  manageSupport,
  manageLocation,
  providersList,
} = await import("../dist/opencode/manage.js");
const {
  normalizePackage,
  packageForProtocol,
  protocolOfPackage,
} = await import("../dist/opencode/protocols.js");
const {
  applyConfigEdits,
  globalConfigFile,
  pickGlobalDirectory,
  readConfigText,
  restoreConfigText,
  writeConfigText,
} = await import("../dist/opencode/config-store.js");
const {
  buildProviderSnapshot,
  planProviderRemove,
  planProviderSave,
} = await import("../dist/opencode/provider-config.js");
const {
  parseProbeBody,
  probeEndpoint,
  probeRequest,
} = await import("../dist/opencode/probe.js");

const doc = (file, providers) => ({ type: "document", path: file, info: { providers } });
const emptyView = (documents, systemDirectory = "/etc/opencode") => ({
  entries: documents,
  documents,
  directories: [],
  globalDirectory: "/home/u/.config/opencode",
  systemDirectory,
});

const runtimeProvider = (id, overrides = {}) => ({
  id,
  name: id,
  package: "@opencode/ai/providers/openai-compatible",
  settings: { baseURL: `http://127.0.0.1/${id}/v1` },
  headers: {},
  activation: "enabled",
  ...overrides,
});

const runtimeModel = (providerID, id, overrides = {}) => ({
  id,
  modelID: id,
  providerID,
  name: id,
  capabilities: { tools: true, input: ["text"], output: ["text"] },
  variants: [],
  cost: [],
  status: "active",
  enabled: true,
  limit: { context: 0, output: 0 },
  time: { released: 0 },
  ...overrides,
});

test("support advertises provider CRUD and hides headers and efforts", () => {
  const support = manageSupport();
  assert.equal(support.provider.create, true);
  assert.equal(support.provider.update, true);
  assert.equal(support.provider.remove, true);
  assert.equal(support.provider.probe, true);
  assert.equal(support.provider.fields.api_key, true);
  assert.equal(support.provider.fields.headers, false);
  assert.equal(support.provider.models.remove, false);
  assert.equal(support.provider.models.fetch, true);
  assert.equal(support.provider.models.fields.efforts, false);
  assert.equal(support.provider.models.fields.input, true);
  assert.deepEqual(
    support.provider.protocols.map((item) => item.id),
    ["openai-compatible", "openai", "anthropic", "google"],
  );
  assert.equal(support.models.update, true);
});

test("protocols normalize legacy scopes and aisdk prefixes", () => {
  assert.equal(normalizePackage("@opencode-ai/ai/providers/anthropic"), "@opencode/ai/providers/anthropic");
  assert.equal(normalizePackage("aisdk:@ai-sdk/openai-compatible"), "@ai-sdk/openai-compatible");
  assert.equal(protocolOfPackage("@opencode/ai/providers/openai-compatible"), "openai-compatible");
  assert.equal(packageForProtocol("google"), "@opencode/ai/providers/google");
  assert.equal(protocolOfPackage("custom-provider-package"), "custom-provider-package");
});

test("global directory is the last directory named opencode", () => {
  const system = path.join(path.sep, "etc", "opencode");
  const global = path.join(path.sep, "home", "u", ".config", "opencode");
  assert.equal(pickGlobalDirectory([system, global]), global);
  assert.equal(pickGlobalDirectory([]), undefined);
});

test("jsonc edits preserve comments, schema and unknown fields", () => {
  const source = `{
  // keep me
  "$schema": "https://opencode.ai/config.json",
  "theme": "dark",
  "providers": {
    "old": { "name": "Old" }
  }
}
`;
  const added = applyConfigEdits(source, [
    { path: ["providers", "local"], value: { name: "Local", package: "pkg" } },
    { path: ["providers", "local", "settings"], value: { baseURL: "http://x/v1" } },
    { path: ["providers", "old"], value: undefined },
  ]);
  assert.match(added, /keep me/);
  assert.match(added, /https:\/\/opencode\.ai\/config\.json/);
  assert.match(added, /"theme": "dark"/);
  assert.match(added, /"baseURL": "http:\/\/x\/v1"/);
  assert.doesNotMatch(added, /"old"/);
  const removed = applyConfigEdits(added, [{ path: ["providers", "local", "name"], value: undefined }]);
  assert.doesNotMatch(removed, /"name": "Local"/);
});

test("config text keeps BOM and round-trips a missing file", async () => {
  const dir = await import("node:fs/promises").then((fs) => fs.mkdtemp(path.join(process.env.TEMP ?? "/tmp", "manage-")));
  const file = path.join(dir, "opencode.jsonc");
  const original = { text: "{\n  // x\n}\n", bom: true };
  await writeConfigText(file, original.text, original);
  const read = await readConfigText(file);
  assert.equal(read.bom, true);
  assert.equal(read.text, original.text);
  await restoreConfigText(file, undefined);
  assert.equal(await readConfigText(file), undefined);
});

test("provider snapshot merges layers and runtime metadata", () => {
  const globalFile = path.join(path.sep, "home", "u", ".config", "opencode", "opencode.json");
  const systemFile = path.join(path.sep, "etc", "opencode", "opencode.json");
  const documents = [
    doc(globalFile, {
      local: {
        name: "Local",
        package: "@opencode/ai/providers/openai-compatible",
        settings: { baseURL: "http://local/v1" },
        headers: { "X-Team": "platform" },
        models: {
          "m-1": { name: "M1", limit: { context: 128000, output: 8192 }, capabilities: { input: ["text"] } },
          "m-off": { disabled: true },
        },
      },
    }),
    doc(globalFile, {
      local: { name: "Local Override", models: { "m-1": { limit: { output: 4096 } } } },
    }),
    doc(systemFile, { managed: { name: "Managed" } }),
    doc(globalFile, {}),
  ];
  documents[3].info.model = { providerID: "local", model: "m-1" };
  const view = emptyView(documents);
  const snapshot = buildProviderSnapshot({
    view,
    providers: [runtimeProvider("local", { name: "Runtime Local" })],
    models: [runtimeModel("local", "m-1", { limit: { context: 200000, output: 10000 }, capabilities: { tools: true, input: ["text", "image"], output: ["text"] }, name: "Runtime M1" })],
    integrations: [{ id: "local", connections: [{ type: "credential" }] }],
  });
  const local = snapshot.byId.get("local");
  assert.equal(local.spec.label, "Local Override");
  assert.equal(local.spec.base_url, "http://127.0.0.1/local/v1");
  assert.equal(local.spec.protocol, "openai-compatible");
  assert.equal(local.spec.has_key, true);
  assert.equal(local.spec.editable, true);
  assert.equal(local.spec.removable, true);
  assert.equal(local.spec.models.length, 1);
  assert.equal(local.spec.models[0].label, "Runtime M1");
  assert.equal(local.spec.models[0].context_window, 200000);
  assert.equal(local.spec.models[0].max_output_tokens, 10000);
  assert.deepEqual(local.spec.models[0].input, ["text", "image"]);
  assert.equal(local.spec.models[0].is_default, true);
  const managed = snapshot.byId.get("managed");
  assert.equal(managed.spec.editable, false);
  assert.equal(managed.spec.removable, false);
});

test("new provider plan writes the complete object", () => {
  const snapshot = buildProviderSnapshot({
    view: emptyView([]),
    providers: [],
    models: [],
    integrations: [],
  });
  const plan = planProviderSave(
    snapshot,
    {
      id: "local",
      label: "Local",
      protocol: "openai-compatible",
      base_url: "http://127.0.0.1:8080/v1",
      headers: { "X-Team": "platform" },
      has_key: false,
      editable: true,
      removable: true,
      models: [{ id: "m-1", label: "M1", is_default: false, context_window: 128000, max_output_tokens: 8192, input: ["text"] }],
    },
    "/home/u/.config/opencode/opencode.jsonc",
  );
  assert.equal(plan.created, true);
  assert.equal(plan.edits.length, 1);
  assert.deepEqual(plan.edits[0].path, ["providers", "local"]);
  assert.equal(plan.edits[0].value.package, "@opencode/ai/providers/openai-compatible");
  assert.equal(plan.edits[0].value.models["m-1"].capabilities.input[0], "text");
});

test("existing provider plan only diffs changed fields", () => {
  const file = path.join(path.sep, "home", "u", ".config", "opencode", "opencode.json");
  const view = emptyView([doc(file, { local: { name: "Local", settings: { baseURL: "http://old/v1" }, headers: { "X-Old": "1" }, models: { "m-1": { name: "M1", limit: { context: 1000, output: 100 } } } } })]);
  const snapshot = buildProviderSnapshot({
    view,
    providers: [runtimeProvider("local", { name: "Local", settings: { baseURL: "http://old/v1" }, headers: { "X-Old": "1" } })],
    models: [runtimeModel("local", "m-1", { name: "M1", limit: { context: 1000, output: 100 }, capabilities: { tools: true, input: ["text"], output: ["text"] } })],
    integrations: [],
  });
  const before = snapshot.byId.get("local").spec;
  const draft = {
    ...before,
    headers: { "X-New": "2" },
    models: [{ ...before.models[0], max_output_tokens: 200 }],
  };
  const plan = planProviderSave(snapshot, draft, "/tmp/unused.jsonc");
  assert.equal(plan.created, false);
  assert.deepEqual(
    plan.edits.map((edit) => edit.path.join(".")),
    [
      "providers.local.headers.X-New",
      "providers.local.headers.X-Old",
      "providers.local.models.m-1.limit.output",
    ],
  );
});

test("remove plan only touches writable layers", () => {
  const globalFile = path.join(path.sep, "home", "u", ".config", "opencode", "opencode.json");
  const systemFile = path.join(path.sep, "etc", "opencode", "opencode.json");
  const view = emptyView([
    doc(globalFile, { local: { name: "Local" } }),
    doc(systemFile, { local: { name: "Managed", settings: { baseURL: "http://managed/v1" } } }),
  ]);
  const snapshot = buildProviderSnapshot({ view, providers: [], models: [], integrations: [] });
  assert.equal(snapshot.byId.get("local").spec.editable, false);
  assert.throws(() => planProviderRemove(snapshot, "local"), /read-only/);

  const writable = buildProviderSnapshot({
    view: emptyView([doc(systemFile, { managed: { name: "Managed" } }), doc(globalFile, { local: { name: "Local" } })]),
    providers: [],
    models: [],
    integrations: [],
  });
  const plan = planProviderRemove(writable, "local");
  assert.deepEqual(plan.files.map((item) => item.file), [globalFile]);

  const shadow = buildProviderSnapshot({
    view: emptyView([
      doc(systemFile, { local: { name: "Managed", settings: { baseURL: "http://managed/v1" } } }),
      doc(globalFile, { local: { name: "Local Override" } }),
    ]),
    providers: [],
    models: [],
    integrations: [],
  });
  assert.equal(shadow.byId.get("local").spec.editable, true);
  assert.equal(shadow.byId.get("local").spec.removable, false);
  assert.throws(() => planProviderRemove(shadow, "local"), /read-only/);
});

test("providers.list calls the client with cwd and maps entries", async () => {
  const calls = [];
  const client = {
    config: {
      get: async ({ location }) => {
        calls.push(["config", location.directory]);
        return [doc(path.join(process.cwd(), "opencode.jsonc"), { local: { name: "Local" } })];
      },
    },
    provider: { list: async () => ({ data: [runtimeProvider("local")] }) },
    model: { list: async () => ({ data: [runtimeModel("local", "m-1")] }) },
    integration: { list: async () => ({ data: [] }) },
  };
  const result = await providersList({ client: async () => client, log: () => {} });
  assert.equal(calls[0][1], process.cwd());
  assert.equal(result.providers.length, 1);
  assert.equal(result.providers[0].id, "local");
  assert.equal(manageLocation().directory, process.cwd());
});

test("global config file prefers jsonc when both exist", async () => {
  const fs = await import("node:fs/promises");
  const api = await fs.mkdtemp(path.join(process.env.TEMP ?? "/tmp", "manage-global-"));
  await fs.writeFile(path.join(api, "opencode.json"), "{}\n");
  assert.equal(await globalConfigFile(api), path.join(api, "opencode.json"));
  await fs.writeFile(path.join(api, "opencode.jsonc"), "{}\n");
  assert.equal(await globalConfigFile(api), path.join(api, "opencode.jsonc"));
});

test("probe request appends models and applies protocol auth", () => {
  const openai = probeRequest({
    protocol: "openai-compatible",
    baseUrl: "http://127.0.0.1:8080/v1/",
    headers: {},
    key: " sk-test ",
  });
  assert.equal(openai.url, "http://127.0.0.1:8080/v1/models");
  assert.equal(openai.headers.Authorization, "Bearer sk-test");

  const anthropic = probeRequest({
    protocol: "anthropic",
    baseUrl: "https://api.anthropic.com/v1",
    headers: {},
    key: "k",
  });
  assert.equal(anthropic.headers["x-api-key"], "k");
  assert.equal(anthropic.headers["anthropic-version"], "2023-06-01");
  assert.equal(anthropic.headers.Authorization, undefined);

  const google = probeRequest({
    protocol: "google",
    baseUrl: "https://generativelanguage.googleapis.com/v1beta",
    headers: {},
    key: "k",
  });
  assert.equal(google.headers["x-goog-api-key"], "k");

  const custom = probeRequest({
    protocol: "anthropic",
    baseUrl: "https://proxy/v1",
    headers: { authorization: "Bearer own", "X-Team": "platform" },
    key: "k",
  });
  assert.equal(custom.headers.authorization, "Bearer own");
  assert.equal(custom.headers.Authorization, undefined);
  assert.equal(custom.headers["x-api-key"], "k");
  assert.equal(custom.headers["X-Team"], "platform");
});

test("probe parses openai, anthropic and google model lists", () => {
  const openai = parseProbeBody("openai-compatible", {
    data: [
      { id: "m-1", display_name: "M1", context_length: 128000, max_completion_tokens: 8192 },
      { id: "m-1", display_name: "duplicate" },
      { id: "m-2", top_provider: { context_length: 32000, max_completion_tokens: 4096 } },
    ],
  });
  assert.deepEqual(openai, [
    { id: "m-1", label: "M1", context_window: 128000, max_output_tokens: 8192 },
    { id: "m-2", label: "m-2", context_window: 32000, max_output_tokens: 4096 },
  ]);

  const anthropic = parseProbeBody("anthropic", {
    data: [{ id: "claude-x", display_name: "Claude X" }],
  });
  assert.deepEqual(anthropic, [{ id: "claude-x", label: "Claude X" }]);

  const google = parseProbeBody("google", {
    models: [
      { name: "models/gemini-x", displayName: "Gemini X", inputTokenLimit: 1000000, outputTokenLimit: 8192 },
    ],
  });
  assert.deepEqual(google, [
    { id: "gemini-x", label: "Gemini X", context_window: 1000000, max_output_tokens: 8192 },
  ]);
});

test("probe reports http and payload failures", async () => {
  const response = (status, body) => new Response(body, { status });

  await assert.rejects(
    probeEndpoint(
      { protocol: "openai-compatible", baseUrl: "http://x/v1", headers: {} },
      async () => response(401, '{"error":"bad key"}'),
    ),
    /401.*bad key/,
  );
  await assert.rejects(
    probeEndpoint(
      { protocol: "openai-compatible", baseUrl: "http://x/v1", headers: {} },
      async () => response(200, "not json"),
    ),
    /not valid JSON/,
  );
  await assert.rejects(
    probeEndpoint(
      { protocol: "openai-compatible", baseUrl: "http://x/v1", headers: {} },
      async () => response(200, '{"data":[]}'),
    ),
    /did not contain any models/,
  );
  await assert.rejects(
    probeEndpoint(
      { protocol: "openai-compatible", baseUrl: "ftp://x", headers: {} },
      async () => response(200, "{}"),
    ),
    /must start with http/,
  );
  const ok = await probeEndpoint(
    { protocol: "openai-compatible", baseUrl: "http://x/v1", headers: {} },
    async () => response(200, '{"data":[{"id":"m"}]}'),
  );
  assert.deepEqual(ok, { protocol: "openai-compatible", models: [{ id: "m", label: "m" }] });
});
