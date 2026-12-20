import assert from "node:assert/strict";
import { readFileSync, readdirSync } from "node:fs";
import { test } from "node:test";

// GitHub parses a workflow before it schedules one, and a file it cannot parse yields a run
// with zero jobs rather than a red step. No suite here read these files for that class, so
// the live-sidecar leg stayed dead across a release. These are its two causes, structural.

const workflowDir = new URL("../.github/workflows/", import.meta.url);
const workflowNames = () =>
  readdirSync(workflowDir)
    .filter((entry) => entry.endsWith(".yml"))
    .map((entry) => entry.replace(/\.yml$/, ""))
    .sort();
const readWorkflow = (name) => readFileSync(new URL(`../.github/workflows/${name}.yml`, import.meta.url), "utf8");

const indentOf = (line) => (line.match(/^ */) ?? [""])[0].length;
const isBlank = (line) => !line.trim();
const isRemark = (line) => /^\s*#/.test(line);
const KEY = /^([A-Za-z_][A-Za-z0-9_.-]*|"[^"]*"|'[^']*'):[ \t]*(.*)$/;
// A block-scalar header: `|` or `>`, an optional explicit indent, an optional chomp indicator.
const BLOCK = /^([|>])[0-9]*[-+]?[ \t]*(?:#.*)?$/;
const EXPR = /\$\{\{([\s\S]*?)\}\}/g;
const unquote = (raw) =>
  raw.length > 1 && /^["'].*["']$/.test(raw) ? raw.slice(1, -1) : raw;

// The structural read: every string value comes back with the mapping path it sits on,
// because identical text is legal on a step and illegal on a job. Remarks outside a scalar
// are skipped — the YAML parser strips them before any expression is evaluated. Remarks
// inside a block scalar stay in its value, which is exactly where the defect this guards
// lived: a `#` line in a `run:` body is shell text to the runner and prose to nobody.
const scalarBody = (lines, start, ownerIndent) => {
  const body = [];
  let i = start;
  for (; i < lines.length; i += 1) {
    if (isBlank(lines[i])) {
      body.push("");
      continue;
    }
    if (indentOf(lines[i]) <= ownerIndent) break;
    body.push(lines[i].slice(ownerIndent + 2));
  }
  while (body.length && body[body.length - 1] === "") body.pop();
  return [body.join("\n"), i];
};

const walk = (lines, i, indent, prefix, sink) => {
  const mapping = () => {
    while (i < lines.length) {
      const line = lines[i];
      if (isBlank(line) || isRemark(line)) {
        i += 1;
        continue;
      }
      if (indentOf(line) !== indent) return i;
      const m = line.trim().match(KEY);
      if (!m) return i;
      const key = unquote(m[1]);
      const rest = m[2].trim();
      const path = `${prefix}${key}`;
      sink.keys.add(path);
      i += 1;
      if (!rest) {
        let j = i;
        while (j < lines.length && (isBlank(lines[j]) || isRemark(lines[j]))) j += 1;
        if (j < lines.length && indentOf(lines[j]) > indent) {
          const child = indentOf(lines[j]);
          // A sequence member is `path[n]`, not `path.[n]`, so a step's node path is the
          // one shape STEP_PATH below can match.
          const asSeq = /^\s*-(\s|$)/.test(lines[j]) ? path : `${path}.`;
          i = walk(lines, j, child, asSeq, sink);
        }
        continue;
      }
      if (BLOCK.test(rest)) {
        const [body, after] = scalarBody(lines, i, indent);
        sink.values.push({ path, value: body });
        i = after;
        continue;
      }
      sink.values.push({ path, value: unquote(rest) });
    }
    return i;
  };

  const sequence = () => {
    let n = 0;
    while (i < lines.length) {
      const line = lines[i];
      if (isBlank(line) || isRemark(line)) {
        i += 1;
        continue;
      }
      if (indentOf(line) !== indent || !/^\s*-(\s|$)/.test(line)) return i;
      const itemPrefix = `${prefix}[${n}]`;
      const rest = line.slice(indent + 1).trim();
      n += 1;
      if (!rest) {
        let j = i;
        while (j < lines.length && (isBlank(lines[j]) || isRemark(lines[j]))) j += 1;
        if (j < lines.length && indentOf(lines[j]) > indent) i = walk(lines, j, indentOf(lines[j]), `${itemPrefix}.`, sink);
        continue;
      }
      if (KEY.test(rest)) {
        // A compact member: `- name: x` is one mapping whose indent is the dash's column + 2.
        lines[i] = " ".repeat(indent + 2) + rest;
        i = walk(lines, i, indent + 2, `${itemPrefix}.`, sink);
        continue;
      }
      if (BLOCK.test(rest)) {
        const [body, after] = scalarBody(lines, i, indent);
        sink.values.push({ path: itemPrefix, value: body });
        i = after;
        continue;
      }
      sink.values.push({ path: itemPrefix, value: unquote(rest) });
      i += 1;
    }
    return i;
  };

  const first = lines[i];
  if (first && indentOf(first) === indent && /^\s*-(\s|$)/.test(first)) return sequence();
  return mapping();
};

const parse = (text) => {
  const lines = text.split(/\r?\n/);
  const sink = { values: [], keys: new Set() };
  let start = 0;
  while (start < lines.length && (isBlank(lines[start]) || isRemark(lines[start]))) start += 1;
  if (start < lines.length) walk(lines, start, indentOf(lines[start]), "", sink);
  return sink;
};

// `runner` is a step context: GitHub's parser accepts it under a step and rejects it on a
// job, where it fails the whole file. A step's node path is the only position to test.
const STEP_PATH = /^jobs\.[^.[\]]+\.steps\[\d+\](\.|$)/;
const RUNNER_REF = /\brunner\.[A-Za-z_]/;

const scan = (file, text) => {
  const { values, keys } = parse(text);
  const found = [];
  for (const { path, value } of values) {
    for (const expression of value.match(EXPR) ?? []) {
      if (!expression.replace(/\$\{\{|\}\}/g, "").trim()) {
        found.push({ code: "empty-expression", file, path, construct: expression });
      }
      if (RUNNER_REF.test(expression) && !STEP_PATH.test(path)) {
        found.push({ code: "context-out-of-position", file, path, construct: expression });
      }
    }
  }
  // The least-privilege declaration lives either on the file or on the job; a job with
  // neither runs on the runner's default token, which no file here has ever asked for.
  const topDeclares = keys.has("permissions");
  for (const path of keys) {
    const job = path.match(/^jobs\.([^.[\]]+)\/?$/);
    if (!job) continue;
    if (!topDeclares && !keys.has(`jobs.${job[1]}.permissions`)) {
      found.push({ code: "undeclared-permissions", file, path, construct: "job with no permissions block" });
    }
  }
  return found;
};

const describe = (v) => `${v.code}: ${v.file} at ${v.path || "(root)"} -> ${v.construct}`;
const describe0 = (hits) => hits.map(describe).join(" | ") || "no violation";

test("every workflow file parses under the two constructs GitHub rejects", () => {
  const names = workflowNames();
  assert.ok(names.length > 20, `only ${names.length} workflows were read: the directory was wrong`);
  const found = names.flatMap((name) => scan(name, readWorkflow(name)));
  assert.deepEqual(found.map(describe), [], "workflow expressions GitHub's parser rejects");
});

test("a job-level runner.temp is the defect this guard was written for", () => {
  const broken = ["jobs:", "  live-leg:", "    runs-on: ubuntu-latest", "    permissions:", "      contents: read",
    "    env:", "      LIVE_DIR: ${{ runner.temp }}/live", "    steps:", "      - run: echo hi"].join("\n");
  const hits = scan("broken", broken);
  assert.deepEqual(hits.map((v) => v.code), ["context-out-of-position"], describe0(hits));
  assert.equal(hits[0].path, "jobs.live-leg.env.LIVE_DIR");
  assert.equal(hits[0].construct, "${{ runner.temp }}");
});

test("an empty expression inside a run block scalar is the second defect", () => {
  const broken = ["jobs:", "  live-leg:", "    permissions:", "      contents: read", "    steps:",
    "      - name: prove", "        run: |", "          set -euo pipefail",
    "          # a `${{ }}` expression cannot see the name", "          exit 0"].join("\n");
  const hits = scan("broken", broken);
  assert.deepEqual(hits.map((v) => v.code), ["empty-expression"], describe0(hits));
  assert.equal(hits[0].path, "jobs.live-leg.steps[0].run");
});

test("the same two constructs stay green in the positions GitHub allows", () => {
  const fine = ["jobs:", "  live-leg:", "    permissions:", "      contents: read", "    env:",
    "      TAG: ${{ inputs.tag || 'x' }}", "    steps:", "      - name: bind", "        env:",
    "          LIVE_DIR: ${{ runner.temp }}/live", "        run: |", "          echo $LIVE_DIR"].join("\n");
  assert.deepEqual(scan("fine", fine), [], "a step-level runner context must not redden");
});

test("a job with no permissions anywhere is reported, and inheritance is not", () => {
  const bare = ["jobs:", "  solo:", "    runs-on: ubuntu-latest", "    steps:", "      - run: true"].join("\n");
  assert.deepEqual(scan("bare", bare).map((v) => v.code), ["undeclared-permissions"]);
  const inheriting = ["permissions:", "  contents: read", "", "jobs:", "  solo:", "    steps:", "      - run: true"].join("\n");
  assert.deepEqual(scan("inheriting", inheriting), [], "the file declares the grant, so the job owes none");
});
