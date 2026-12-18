import test from "node:test";
import assert from "node:assert/strict";
import { buildFormAnswer, mapForm, permissionDecision, permissionRequest } from "../dist/forms/index.js";

function form() {
  return {
    id: "frm_test",
    sessionID: "ses_test",
    title: "Test form",
    fields: [
      { key: "name", type: "string", title: "Name", required: true, maxLength: 10, description: "你的名字" },
      {
        key: "mode",
        type: "string",
        title: "Mode",
        required: true,
        options: [
          { value: "safe", label: "Safe" },
          { value: "fast", label: "Fast" },
        ],
      },
      {
        key: "flavor",
        type: "string",
        title: "Flavor",
        required: false,
        custom: true,
        description: "单选，允许自定义答案",
        options: [
          { value: "mild", label: "Mild" },
          { value: "spicy", label: "Spicy" },
        ],
      },
      { key: "count", type: "number", title: "Count", required: true, minimum: 0, maximum: 10, default: 1 },
      { key: "whole", type: "integer", title: "Whole", required: false },
      { key: "flag", type: "boolean", title: "Flag", required: true, default: false },
      {
        key: "tags",
        type: "multiselect",
        title: "Tags",
        required: true,
        options: [
          { value: "a", label: "A" },
          { value: "b", label: "B" },
        ],
        minItems: 1,
        maxItems: 4,
        custom: true,
        default: ["a"],
      },
      { key: "secret", type: "string", title: "Secret", hidden: true, default: "kept" },
      { key: "ext", type: "external", title: "External", url: "https://example.com", required: true },
      {
        key: "extra",
        type: "string",
        title: "Extra",
        required: false,
        when: [{ key: "mode", op: "eq", value: "fast" }],
      },
    ],
  };
}

test("maps every opencode field kind to an agent-tui field", () => {
  const mapped = mapForm(form());
  const fields = Object.fromEntries(mapped.request.fields.map((field) => [field.id, field]));
  assert.equal(fields.name.kind, "text");
  assert.equal(fields.name.description, "你的名字");
  assert.equal(fields.mode.kind, "select");
  assert.equal(fields.mode.custom, undefined, "不带 custom 的单选保持封闭");
  assert.equal(fields.flavor.kind, "select", "单选带 custom 仍是单选");
  assert.equal(fields.flavor.custom, true);
  assert.equal(fields.flavor.description, "单选，允许自定义答案");
  assert.equal(fields.count.kind, "text");
  assert.equal(fields.whole.kind, "text");
  assert.equal(fields.flag.kind, "bool");
  assert.equal(fields.tags.kind, "select", "多选是一个字段，不再拆成每项一个 bool");
  assert.equal(fields.tags.multiple, true);
  assert.equal(fields.tags.custom, true);
  assert.deepEqual(fields.tags.default, ["a"]);
  assert.equal(fields["ext::external"].kind, "bool");
  assert.equal(fields.extra.kind, "text");
  assert.equal(mapped.hidden.secret, "kept");
  assert.equal(mapped.request.custom, false);
});

test("builds typed answers for numbers, multiselect, external and hidden fields", () => {
  const mapped = mapForm(form());
  const answer = buildFormAnswer(mapped, {
    name: "hello",
    mode: "safe",
    flavor: "自创口味",
    count: "3.5",
    whole: "2",
    flag: true,
    tags: ["a", "自己写的"],
    "ext::external": true,
    extra: "not active",
  });
  assert.equal(answer.name, "hello");
  assert.equal(answer.mode, "safe");
  assert.equal(answer.flavor, "自创口味");
  assert.equal(answer.count, 3.5);
  assert.equal(answer.whole, 2);
  assert.equal(answer.flag, true);
  assert.deepEqual(answer.tags, ["a", "自己写的"]);
  assert.equal(answer.secret, "kept");
  assert.equal(answer.ext, true);
  assert.equal(answer.extra, undefined);
});

test("rejects invalid numbers without clearing the pending form", () => {
  const mapped = mapForm(form());
  assert.throws(
    () =>
      buildFormAnswer(mapped, {
        name: "hello",
        mode: "safe",
        count: "abc",
        flag: true,
        tags: ["a"],
        "ext::external": true,
      }),
    /需要数字/,
  );
  assert.throws(
    () =>
      buildFormAnswer(mapped, {
        name: "hello",
        mode: "safe",
        count: "3.5",
        whole: "2.5",
        flag: true,
        tags: ["a"],
        "ext::external": true,
      }),
    /需要整数/,
  );
});

test("enforces required, option membership, minItems and external steps", () => {
  const mapped = mapForm(form());
  assert.throws(
    () =>
      buildFormAnswer(mapped, {
        mode: "safe",
        count: "3",
        flag: true,
        tags: ["a"],
        "ext::external": true,
      }),
    /缺少字段 Name/,
  );
  assert.throws(
    () =>
      buildFormAnswer(mapped, {
        name: "hello",
        mode: "other",
        count: "3",
        flag: true,
        tags: ["a"],
        "ext::external": true,
      }),
    /不在可选范围内/,
  );
  assert.throws(
    () =>
      buildFormAnswer(mapped, {
        name: "hello",
        mode: "safe",
        count: "3",
        flag: true,
        tags: [],
        "ext::external": true,
      }),
    /至少选择 1 项/,
  );
  assert.throws(
    () =>
      buildFormAnswer(mapped, {
        name: "hello",
        mode: "safe",
        count: "3",
        flag: true,
        tags: ["a"],
      }),
    /外部步骤/,
  );
});

test("maps permission requests to approval options", () => {
  const request = permissionRequest({
    id: "per_1",
    sessionID: "ses_test",
    action: "edit",
    resources: ["src/main.rs"],
    message: "Allow editing?",
  });
  assert.equal(request.kind, "approval");
  assert.deepEqual(request.options.map((option) => option.id), ["once", "always", "reject"]);
  assert.equal(request.options[2].destructive, true);
  assert.match(request.body, /Allow editing/);
  assert.match(request.body, /src\/main\.rs/);
  assert.equal(permissionDecision("always"), "always");
  assert.throws(() => permissionDecision("nope"), /无效/);
});
