import test from "node:test";
import assert from "node:assert/strict";
import path from "node:path";
import { fingerprint, planApply, toConfig, toState } from "../dist/opencode/mcp.js";
import { isUnder } from "../dist/opencode/skills.js";

const spec = (id, extra = {}) => ({
  id,
  transport: "stdio",
  command: "node",
  args: [`${id}.mjs`],
  ...extra,
});

test("stdio entries become local configs with a command list", () => {
  const config = toConfig(spec("probe"));
  assert.equal(config.type, "local");
  assert.deepEqual(config.command, ["node", "probe.mjs"]);
  assert.equal(config.disabled, undefined, "启用时不写 disabled");

  const off = toConfig(spec("probe", { enabled: false }));
  assert.equal(off.disabled, true);
});

test("env and headers are sorted so the same content fingerprints the same", () => {
  const left = spec("probe", { env: { B: "2", A: "1" } });
  const right = spec("probe", { env: { A: "1", B: "2" } });
  assert.equal(fingerprint(left), fingerprint(right));
  assert.deepEqual(toConfig(left).environment, { A: "1", B: "2" });

  const remote = {
    id: "docs",
    transport: "http",
    url: "https://docs.example/mcp",
    headers: { Authorization: "Bearer x" },
  };
  const config = toConfig(remote);
  assert.equal(config.type, "remote");
  assert.equal(config.url, "https://docs.example/mcp");
});

test("applying the same catalog twice is a no-op the second time", () => {
  const injected = new Map();
  const desired = [spec("a"), spec("b")];

  const first = planApply(injected, desired);
  assert.deepEqual(
    first.upserts.map((server) => server.id),
    ["a", "b"],
  );
  assert.deepEqual(first.removes, []);

  for (const server of first.upserts) injected.set(server.id, server);
  const second = planApply(injected, desired);
  assert.deepEqual(second.upserts, [], "同一份清单不该重连");
  assert.deepEqual(second.removes, []);
});

test("a changed entry is an upsert and a missing one is a remove", () => {
  const injected = new Map([["a", spec("a")], ["b", spec("b")]]);
  const plan = planApply(injected, [spec("a", { args: ["other.mjs"] })]);
  assert.deepEqual(
    plan.upserts.map((server) => server.id),
    ["a"],
  );
  assert.deepEqual(plan.removes, ["b"]);
});

test("opencode rows map onto the five states without inventing tools", () => {
  assert.deepEqual(toState({ name: "a", status: { status: "connected" }, title: "A" }), {
    id: "a",
    status: "connected",
    title: "A",
  });
  assert.deepEqual(toState({ name: "b", status: { status: "failed", error: "boom" } }), {
    id: "b",
    status: "failed",
    error: "boom",
  });
  assert.deepEqual(toState({ name: "c", status: { status: "needs_auth", error: "oauth" } }), {
    id: "c",
    status: "needs_auth",
    error: "oauth",
  });
  // 认不出的状态按 pending：不知道就说不知道，不编排
  assert.equal(toState({ name: "d", status: { status: "weird" } }).status, "pending");
  assert.equal(toState({ name: "e", status: undefined }).status, "pending");
});

test("a root only covers paths inside it", () => {
  const root = process.platform === "win32" ? "C:\\skills" : "/skills";
  const inside = path.join(root, "probe", "SKILL.md");
  const sibling = `${root}-other${path.sep}SKILL.md`;
  assert.equal(isUnder(inside, root), true);
  assert.equal(isUnder(root, root), true);
  assert.equal(isUnder(sibling, root), false, "前缀相同的兄弟目录不算");
});
